//! Several payment gateways behind one door, with automatic fall-back.
//!
//! ## How it fits together
//!
//! * `paystack::Gateway` is the one trait every provider implements. This module adds:
//!   - [`MultiGateway`]: a `Gateway` that looks at the credentials it is handed and forwards the
//!     call to the right provider. `AppState::gateway` is one of these in production, so callers
//!     never need to know which provider they are talking to.
//!   - [`open_payment`]: tries the tenant's enabled providers in priority order until one opens a
//!     payment. A provider that just failed is tried last for the next minute (a tiny circuit
//!     breaker), so customers are not made to wait on a provider that is down.
//! * **Credentials travel as one string.** Paystack's is its bare secret key (as it has always
//!   been). Every other provider's is a JSON object that carries `"p":"<provider>"` plus its own
//!   fields. [`provider_of`] tells them apart. Stored encrypted in `tenant_gateways.creds_enc`.
//!
//! ## Rules every provider here obeys (the same ones Paystack always had)
//!
//! 1. A notification is believed only after its signature over the RAW body checks out
//!    (constant-time compare, replay window where the provider sends a timestamp).
//! 2. A notification alone never grants access. We call the provider's API and compare
//!    reference, status, currency and amount with OUR order (`fulfil.rs`). Any doubt fails closed.
//! 3. A confirmation is only accepted from the provider that opened the payment for that order
//!    (`orders.gateway`), so a payment can never be "moved" to a different provider.
//! 4. Money is exact: provider decimals are parsed into kobo without floating point
//!    ([`decimal_to_kobo`]).

pub mod bachs;
pub mod flutterwave;
pub mod korapay;
pub mod monnify;
pub mod settings;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::error::{AppError, Result};
use crate::paystack::{
    gw, Gateway, InitializeRequest, InitializedTransaction, OpenedPayment, PaystackHttp, RefundResult, TransferAccount, VerifiedTransaction, VerifyHint,
    WebhookAction,
};
use crate::AppState;

/// Every provider this build can talk to, in the order the admin screen lists them.
pub const PROVIDERS: [&str; 5] = ["paystack", "bachs", "flutterwave", "monnify", "korapay"];

/// Providers that can show a one-off bank account on OUR page (the customer never leaves it).
pub fn supports_transfer(provider: &str) -> bool {
    matches!(provider, "paystack" | "flutterwave" | "monnify" | "korapay")
}

/// Providers with a hosted checkout that can be restricted to bank transfer alone (the customer pays
/// into a one-off account number on the provider's page). Bachs only: its permanent virtual account is
/// one shared number with no order tied to it, so it is deliberately not used for customer payments.
pub fn supports_transfer_checkout(provider: &str) -> bool {
    provider == "bachs"
}

/// How long a provider that just failed is pushed to the back of the queue.
const BREAKER_WINDOW: Duration = Duration::from_secs(60);

/// Human name for screens and logs.
pub fn label(provider: &str) -> &'static str {
    match provider {
        "paystack" => "Paystack",
        "bachs" => "Bachs",
        "flutterwave" => "Flutterwave",
        "monnify" => "Moniepoint (Monnify)",
        "korapay" => "Korapay",
        _ => "Unknown",
    }
}

/// True for a provider id we know.
pub fn is_provider(p: &str) -> bool {
    PROVIDERS.contains(&p)
}

// ---------------------------------------------------------------------------
// Money: exact decimal <-> kobo
// ---------------------------------------------------------------------------

/// Parse a decimal amount such as `"1500"`, `"1500.5"` or `"1500.50"` into kobo.
/// More than two significant decimals, signs, exponents and junk are rejected:
/// we would rather fail a verification than guess an amount.
pub fn decimal_to_kobo(s: &str) -> Result<i64> {
    let bad = || gw(format!("amount {s:?} is not a plain naira amount"));
    let s = s.trim();
    if s.is_empty() {
        return Err(bad());
    }
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s, ""),
    };
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let frac = frac.trim_end_matches('0');
    if frac.len() > 2 {
        return Err(bad());
    }
    let mut kobo_part = frac.to_string();
    while kobo_part.len() < 2 {
        kobo_part.push('0');
    }
    let naira: i64 = whole.parse().map_err(|_| bad())?;
    let kobo: i64 = kobo_part.parse().map_err(|_| bad())?;
    naira.checked_mul(100).and_then(|n| n.checked_add(kobo)).ok_or_else(bad)
}

/// Kobo as a decimal string with exactly two places: `150050` becomes `"1500.50"`.
pub fn kobo_to_decimal(kobo: i64) -> String {
    format!("{}.{:02}", kobo / 100, kobo % 100)
}

/// A JSON number or string holding a naira amount, as kobo.
pub fn json_amount_to_kobo(v: &Value) -> Result<i64> {
    match v {
        Value::String(s) => decimal_to_kobo(s),
        Value::Number(n) => decimal_to_kobo(&n.to_string()),
        _ => Err(gw("amount is missing or not a number")),
    }
}

// ---------------------------------------------------------------------------
// Credentials envelope
// ---------------------------------------------------------------------------

/// Which provider a credential string belongs to. Bare strings are Paystack keys.
pub fn provider_of(creds: &str) -> String {
    if creds.trim_start().starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(creds) {
            if let Some(p) = v["p"].as_str() {
                return p.to_string();
            }
        }
    }
    "paystack".to_string()
}

/// Parse a JSON credential string and require the named string fields to be present and non-empty.
pub fn creds_fields(creds: &str, provider: &str, required: &[&str]) -> Result<Value> {
    let v: Value = serde_json::from_str(creds).map_err(|_| gw(format!("{provider} credentials are not valid")))?;
    for f in required {
        if v[*f].as_str().map(|s| s.trim().is_empty()).unwrap_or(true) {
            return Err(gw(format!("{provider} credentials are missing '{f}'")));
        }
    }
    Ok(v)
}

/// Constant-time equality for secrets and signatures.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && a.ct_eq(b).into()
}

/// A short, stable fingerprint of a webhook body (for audit lines; never a secret).
pub fn body_digest(body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(body)[..8])
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// The dispatcher
// ---------------------------------------------------------------------------

/// The production `Gateway`: forwards each call to the provider named in the credentials.
pub struct MultiGateway {
    paystack: PaystackHttp,
    bachs: bachs::BachsHttp,
    flutterwave: flutterwave::FlutterwaveHttp,
    monnify: monnify::MonnifyHttp,
    korapay: korapay::KorapayHttp,
}

impl MultiGateway {
    pub fn new() -> Self {
        MultiGateway {
            paystack: PaystackHttp::new(),
            bachs: bachs::BachsHttp::new(),
            flutterwave: flutterwave::FlutterwaveHttp::new(),
            monnify: monnify::MonnifyHttp::new(),
            korapay: korapay::KorapayHttp::new(),
        }
    }

    fn pick(&self, creds: &str) -> Result<&dyn Gateway> {
        Ok(match provider_of(creds).as_str() {
            "paystack" => &self.paystack,
            "bachs" => &self.bachs,
            "flutterwave" => &self.flutterwave,
            "monnify" => &self.monnify,
            "korapay" => &self.korapay,
            other => return Err(gw(format!("unknown payment provider {other:?}"))),
        })
    }
}

impl Default for MultiGateway {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Gateway for MultiGateway {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction> {
        self.pick(req.secret)?.initialize(req).await
    }
    async fn verify(&self, secret: &str, reference: &str) -> Result<VerifiedTransaction> {
        self.pick(secret)?.verify(secret, reference).await
    }
    async fn refund(&self, secret: &str, reference: &str, amount_kobo: i64, note: &str) -> Result<RefundResult> {
        self.pick(secret)?.refund(secret, reference, amount_kobo, note).await
    }
    async fn open_payment(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        self.pick(req.secret)?.open_payment(req).await
    }
    async fn open_transfer(&self, req: InitializeRequest<'_>) -> Result<TransferAccount> {
        self.pick(req.secret)?.open_transfer(req).await
    }
    async fn open_transfer_checkout(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        self.pick(req.secret)?.open_transfer_checkout(req).await
    }
    async fn verify_with(&self, secret: &str, reference: &str, hint: &VerifyHint) -> Result<VerifiedTransaction> {
        self.pick(secret)?.verify_with(secret, reference, hint).await
    }
    async fn check(&self, secret: &str) -> Result<String> {
        self.pick(secret)?.check(secret).await
    }
    fn parse_webhook(&self, secret: &str, headers: &axum::http::HeaderMap, body: &[u8]) -> Result<WebhookAction> {
        self.pick(secret)?.parse_webhook(secret, headers, body)
    }
}

// ---------------------------------------------------------------------------
// Circuit breaker (process-wide, in memory; resets on restart, which is fine)
// ---------------------------------------------------------------------------

fn breaker() -> &'static Mutex<HashMap<(Uuid, String), Instant>> {
    static B: OnceLock<Mutex<HashMap<(Uuid, String), Instant>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(HashMap::new()))
}

fn tripped(tenant: Uuid, provider: &str) -> bool {
    breaker().lock().map(|m| m.get(&(tenant, provider.to_string())).map(|t| t.elapsed() < BREAKER_WINDOW).unwrap_or(false)).unwrap_or(false)
}

fn trip(tenant: Uuid, provider: &str) {
    if let Ok(mut m) = breaker().lock() {
        m.insert((tenant, provider.to_string()), Instant::now());
    }
}

fn clear(tenant: Uuid, provider: &str) {
    if let Ok(mut m) = breaker().lock() {
        m.remove(&(tenant, provider.to_string()));
    }
}

// ---------------------------------------------------------------------------
// Loading a tenant's providers, and trying them in order
// ---------------------------------------------------------------------------

/// One usable provider for a tenant.
#[derive(Debug, Clone)]
pub struct ActiveGateway {
    pub provider: String,
    pub priority: i32,
    /// Decrypted credentials, in the envelope described at the top of this file.
    pub creds: String,
}

impl AppState {
    /// The tenant's enabled providers with credentials, best priority first.
    /// Paystack (key in `tenant_secrets`) defaults to priority 1 so existing installs keep their behaviour.
    /// Must run inside the tenant's transaction.
    pub async fn load_active_gateways(&self, conn: &mut PgConnection, tenant: Uuid) -> Result<Vec<ActiveGateway>> {
        let rows =
            sqlx::query("SELECT provider, enabled, priority, creds_enc FROM tenant_gateways WHERE tenant_id = $1").bind(tenant).fetch_all(&mut *conn).await?;
        let mut out: Vec<ActiveGateway> = Vec::new();
        let mut paystack_row: Option<(bool, i32)> = None;
        for r in &rows {
            let provider: String = r.try_get("provider")?;
            let enabled: bool = r.try_get("enabled")?;
            let priority: i32 = r.try_get("priority")?;
            if provider == "paystack" {
                paystack_row = Some((enabled, priority));
                continue;
            }
            let enc: String = r.try_get("creds_enc")?;
            if enabled && !enc.is_empty() {
                out.push(ActiveGateway { provider, priority, creds: self.master_key.decrypt(&enc)? });
            }
        }
        let (ps_enabled, ps_priority) = paystack_row.unwrap_or((true, 1));
        if ps_enabled {
            if let Ok(key) = self.load_paystack_secret(&mut *conn, tenant).await {
                out.push(ActiveGateway { provider: "paystack".into(), priority: ps_priority, creds: key });
            }
        }
        out.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.provider.cmp(&b.provider)));
        if out.is_empty() {
            return Err(AppError::Internal("tenant has no payment gateway configured".into()));
        }
        Ok(out)
    }

    /// Credentials for ONE provider, whether or not it is currently enabled
    /// (payments already in flight must still be confirmed and refunded after an admin switches a provider off).
    pub async fn load_gateway_creds(&self, conn: &mut PgConnection, tenant: Uuid, provider: &str) -> Result<String> {
        if provider == "paystack" {
            return self.load_paystack_secret(conn, tenant).await;
        }
        if !is_provider(provider) {
            return Err(AppError::NotFound);
        }
        let enc: Option<String> = sqlx::query_scalar("SELECT creds_enc FROM tenant_gateways WHERE tenant_id = $1 AND provider = $2")
            .bind(tenant)
            .bind(provider)
            .fetch_optional(conn)
            .await?;
        match enc {
            Some(e) if !e.is_empty() => self.master_key.decrypt(&e),
            // Not configured: a stray notification or refund for a provider this establishment never set up.
            _ => Err(AppError::NotFound),
        }
    }
}

/// A provider is "unhealthy" when, in the last 15 minutes, it failed at least 3 times and failed more than it worked.
/// (Three is deliberate: one bad request must not demote a provider.)
const UNHEALTHY_MIN_FAILS: i64 = 3;

/// How each provider has behaved lately: provider -> (ok, failed) over the last 15 minutes.
async fn recent_health(state: &AppState, tenant: Uuid) -> HashMap<String, (i64, i64)> {
    let Ok(mut tx) = crate::db::tenant_tx(&state.pool, tenant).await else { return HashMap::new() };
    let rows = sqlx::query("SELECT provider, count(*) FILTER (WHERE ok) AS ok, count(*) FILTER (WHERE NOT ok) AS bad FROM gateway_events WHERE tenant_id = $1 AND kind = 'open' AND at > now() - interval '15 minutes' GROUP BY provider")
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default();
    let _ = tx.commit().await;
    rows.iter().filter_map(|r| Some((r.try_get::<String, _>("provider").ok()?, (r.try_get::<i64, _>("ok").ok()?, r.try_get::<i64, _>("bad").ok()?)))).collect()
}

pub fn is_unhealthy(ok: i64, bad: i64) -> bool {
    bad >= UNHEALTHY_MIN_FAILS && bad > ok
}

/// The tenant's routing mode: `smart` (default) or `priority`.
pub async fn routing_mode(conn: &mut PgConnection, tenant: Uuid) -> String {
    sqlx::query_scalar("SELECT routing FROM tenant_gateway_settings WHERE tenant_id = $1")
        .bind(tenant)
        .fetch_optional(conn)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "smart".into())
}

/// Remember how an attempt went, off the payment's critical path.
pub(crate) fn record_event(state: &AppState, tenant: Uuid, provider: &str, ok: bool, kind: &'static str, detail: Option<String>) {
    let pool = state.pool.clone();
    let provider = provider.to_string();
    tokio::spawn(async move {
        if let Ok(mut tx) = crate::db::tenant_tx(&pool, tenant).await {
            let _ = sqlx::query("INSERT INTO gateway_events (tenant_id, provider, ok, kind, detail) VALUES ($1, $2, $3, $4, $5)")
                .bind(tenant)
                .bind(&provider)
                .bind(ok)
                .bind(kind)
                .bind(detail.map(|d| d.chars().take(300).collect::<String>()))
                .execute(&mut *tx)
                .await;
            let _ = tx.commit().await;
        }
    });
}

/// Order the providers for this payment.
/// * `priority`: exactly the admin's order.
/// * `smart`:    healthy providers by priority first; providers that just failed (this process, last minute)
///   or keep failing (the last 15 minutes) go to the back, and return on their own once they work again.
///   A demoted provider is still tried last, so a total outage never blocks a customer from trying.
fn plan_attempts<'a>(tenant: Uuid, active: &'a [ActiveGateway], mode: &str, health: &HashMap<String, (i64, i64)>) -> Vec<&'a ActiveGateway> {
    if mode == "priority" {
        return active.iter().collect();
    }
    let demoted = |g: &&ActiveGateway| tripped(tenant, &g.provider) || health.get(&g.provider).map(|(ok, bad)| is_unhealthy(*ok, *bad)).unwrap_or(false);
    let (bad, ok): (Vec<&ActiveGateway>, Vec<&ActiveGateway>) = active.iter().partition(demoted);
    ok.into_iter().chain(bad).collect()
}

/// What to charge. Provider-neutral; each provider maps it to its own request.
pub struct PaymentIntent<'a> {
    pub reference: &'a str,
    pub amount_kobo: i64,
    pub currency: &'a str,
    pub email: &'a str,
    pub callback_url: Option<&'a str>,
    /// Paystack subaccount (split payments). Ignored by every other provider.
    pub paystack_subaccount: Option<&'a str>,
    pub metadata: Value,
}

/// A payment that is open at `provider`.
#[derive(Debug, Clone)]
pub struct Opened {
    pub provider: String,
    pub authorization_url: String,
    pub gateway_ref: Option<String>,
}

/// A transfer account opened at `provider`, to show on our own page.
#[derive(Debug, Clone)]
pub struct OpenedTransfer {
    pub provider: String,
    pub account: TransferAccount,
}

/// How many providers to try, in what order (routing mode and recent health decide).
async fn ordered<'a>(state: &AppState, tenant: Uuid, active: &'a [ActiveGateway]) -> Vec<&'a ActiveGateway> {
    let (mode, health) = if active.len() > 1 {
        let mode = match crate::db::tenant_tx(&state.pool, tenant).await {
            Ok(mut tx) => {
                let m = routing_mode(&mut tx, tenant).await;
                let _ = tx.commit().await;
                m
            }
            Err(_) => "smart".into(),
        };
        let health = if mode == "smart" { recent_health(state, tenant).await } else { HashMap::new() };
        (mode, health)
    } else {
        ("priority".to_string(), HashMap::new())
    };
    plan_attempts(tenant, active, &mode, &health)
}

fn request<'a>(g: &'a ActiveGateway, intent: &'a PaymentIntent<'a>) -> InitializeRequest<'a> {
    InitializeRequest {
        secret: &g.creds,
        reference: intent.reference,
        amount_kobo: intent.amount_kobo,
        currency: intent.currency,
        email: intent.email,
        callback_url: intent.callback_url,
        subaccount: if g.provider == "paystack" { intent.paystack_subaccount } else { None },
        metadata: intent.metadata.clone(),
    }
}

/// Open a payment with the first provider that accepts it. Only provider-side failures
/// (`AppError::Gateway`) move on to the next provider; anything else is a bug and is returned at once.
/// If every provider fails, the last provider's error is returned (the customer sees "try again").
pub async fn open_payment(state: &AppState, tenant: Uuid, active: &[ActiveGateway], intent: &PaymentIntent<'_>) -> Result<Opened> {
    let mut last: Option<AppError> = None;
    for g in ordered(state, tenant, active).await {
        match state.gateway.open_payment(request(g, intent)).await {
            Ok(o) => {
                clear(tenant, &g.provider);
                record_event(state, tenant, &g.provider, true, "open", None);
                return Ok(Opened { provider: g.provider.clone(), authorization_url: o.authorization_url, gateway_ref: o.gateway_ref });
            }
            Err(e @ AppError::Gateway(_)) => {
                tracing::warn!(provider = %g.provider, error = %e, "payment provider failed to open a payment; trying the next one");
                trip(tenant, &g.provider);
                record_event(state, tenant, &g.provider, false, "open", Some(e.to_string()));
                last = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| gw("no payment provider is available")))
}

/// Like `open_payment`, but asks for a bank account to show on our page. Only providers that can do that are tried;
/// if none is set up the answer is a plain "not available" (the portal then offers the card / hosted option).
pub async fn open_transfer(state: &AppState, tenant: Uuid, active: &[ActiveGateway], intent: &PaymentIntent<'_>) -> Result<OpenedTransfer> {
    let capable: Vec<ActiveGateway> = active.iter().filter(|g| supports_transfer(&g.provider)).cloned().collect();
    if capable.is_empty() {
        return Err(AppError::BadRequest("bank transfer is not available right now; please pay by card".into()));
    }
    let mut last: Option<AppError> = None;
    for g in ordered(state, tenant, &capable).await {
        match state.gateway.open_transfer(request(g, intent)).await {
            Ok(account) => {
                clear(tenant, &g.provider);
                record_event(state, tenant, &g.provider, true, "open", None);
                return Ok(OpenedTransfer { provider: g.provider.clone(), account });
            }
            Err(e @ AppError::Gateway(_)) => {
                tracing::warn!(provider = %g.provider, error = %e, "provider could not give a transfer account; trying the next one");
                trip(tenant, &g.provider);
                record_event(state, tenant, &g.provider, false, "open", Some(e.to_string()));
                last = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| gw("no payment provider is available")))
}

/// Open a bank-transfer-only hosted checkout (Bachs): the customer pays into a one-off account number
/// on the provider's page, tied to our reference. The fallback for when no provider can show an account
/// on our own page, so "no transfer provider set up" no longer dead-ends the transfer button.
pub async fn open_transfer_checkout(state: &AppState, tenant: Uuid, active: &[ActiveGateway], intent: &PaymentIntent<'_>) -> Result<Opened> {
    let capable: Vec<ActiveGateway> = active.iter().filter(|g| supports_transfer_checkout(&g.provider)).cloned().collect();
    if capable.is_empty() {
        return Err(AppError::BadRequest("bank transfer is not available right now; please pay by card".into()));
    }
    let mut last: Option<AppError> = None;
    for g in ordered(state, tenant, &capable).await {
        match state.gateway.open_transfer_checkout(request(g, intent)).await {
            Ok(o) => {
                clear(tenant, &g.provider);
                record_event(state, tenant, &g.provider, true, "open", None);
                return Ok(Opened { provider: g.provider.clone(), authorization_url: o.authorization_url, gateway_ref: o.gateway_ref });
            }
            Err(e @ AppError::Gateway(_)) => {
                tracing::warn!(provider = %g.provider, error = %e, "provider could not open a bank-transfer checkout; trying the next one");
                trip(tenant, &g.provider);
                record_event(state, tenant, &g.provider, false, "open", Some(e.to_string()));
                last = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| gw("no payment provider is available")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_become_exact_kobo() {
        assert_eq!(decimal_to_kobo("1500").unwrap(), 150_000);
        assert_eq!(decimal_to_kobo("1500.5").unwrap(), 150_050);
        assert_eq!(decimal_to_kobo("1500.50").unwrap(), 150_050);
        assert_eq!(decimal_to_kobo("1500.500").unwrap(), 150_050, "trailing zeros are not extra precision");
        assert_eq!(decimal_to_kobo("0.07").unwrap(), 7);
        assert_eq!(decimal_to_kobo(" 19.00 ").unwrap(), 1900);
    }

    #[test]
    fn money_that_is_not_plain_naira_is_refused() {
        for bad in ["", ".", ".5", "-1", "+1", "1e3", "1,000", "12.345", "abc", "1.2.3", "99999999999999999999"] {
            assert!(decimal_to_kobo(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn kobo_round_trips_through_decimal() {
        for k in [0, 1, 99, 100, 150_050, 7_500_000] {
            assert_eq!(decimal_to_kobo(&kobo_to_decimal(k)).unwrap(), k);
        }
        assert_eq!(kobo_to_decimal(150_050), "1500.50");
    }

    #[test]
    fn json_numbers_and_strings_both_work() {
        assert_eq!(json_amount_to_kobo(&serde_json::json!(500)).unwrap(), 50_000);
        assert_eq!(json_amount_to_kobo(&serde_json::json!(500.5)).unwrap(), 50_050);
        assert_eq!(json_amount_to_kobo(&serde_json::json!("500.00")).unwrap(), 50_000);
        assert!(json_amount_to_kobo(&serde_json::json!(null)).is_err());
    }

    #[test]
    fn credentials_say_which_provider_they_belong_to() {
        assert_eq!(provider_of("sk_test_abc"), "paystack");
        assert_eq!(provider_of(r#"{"p":"bachs","api_key":"x"}"#), "bachs");
        assert_eq!(provider_of("{not json"), "paystack");
        assert!(creds_fields(r#"{"p":"bachs","api_key":"x"}"#, "bachs", &["api_key"]).is_ok());
        assert!(creds_fields(r#"{"p":"bachs","api_key":" "}"#, "bachs", &["api_key"]).is_err());
        assert!(creds_fields(r#"{"p":"bachs"}"#, "bachs", &["api_key"]).is_err());
    }

    #[test]
    fn constant_time_compare_checks_length_and_content() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
    }

    fn ag(p: &str, prio: i32) -> ActiveGateway {
        ActiveGateway { provider: p.into(), priority: prio, creds: String::new() }
    }

    #[test]
    fn a_failed_provider_goes_to_the_back_for_a_while() {
        let t = Uuid::new_v4();
        let active = vec![ag("paystack", 1), ag("bachs", 2), ag("flutterwave", 3)];
        let none = HashMap::new();
        let names = |v: Vec<&ActiveGateway>| v.iter().map(|g| g.provider.clone()).collect::<Vec<_>>();
        assert_eq!(names(plan_attempts(t, &active, "smart", &none)), ["paystack", "bachs", "flutterwave"]);
        trip(t, "paystack");
        assert_eq!(names(plan_attempts(t, &active, "smart", &none)), ["bachs", "flutterwave", "paystack"]);
        assert_eq!(names(plan_attempts(t, &active, "priority", &none)), ["paystack", "bachs", "flutterwave"], "strict mode ignores the breaker");
        // another establishment is unaffected
        assert_eq!(names(plan_attempts(Uuid::new_v4(), &active, "smart", &none)), ["paystack", "bachs", "flutterwave"]);
        clear(t, "paystack");
        assert_eq!(names(plan_attempts(t, &active, "smart", &none)), ["paystack", "bachs", "flutterwave"]);
    }

    #[test]
    fn a_provider_that_keeps_failing_is_demoted_until_it_recovers() {
        let t = Uuid::new_v4();
        let active = vec![ag("paystack", 1), ag("bachs", 2)];
        let names = |v: Vec<&ActiveGateway>| v.iter().map(|g| g.provider.clone()).collect::<Vec<_>>();
        let mut h = HashMap::new();
        h.insert("paystack".to_string(), (0, 2));
        assert_eq!(names(plan_attempts(t, &active, "smart", &h)), ["paystack", "bachs"], "two failures is not yet a pattern");
        h.insert("paystack".to_string(), (0, 3));
        assert_eq!(names(plan_attempts(t, &active, "smart", &h)), ["bachs", "paystack"], "three failures and no successes");
        h.insert("paystack".to_string(), (10, 3));
        assert_eq!(names(plan_attempts(t, &active, "smart", &h)), ["paystack", "bachs"], "mostly working is healthy");
        h.insert("paystack".to_string(), (0, 9));
        assert_eq!(names(plan_attempts(t, &active, "priority", &h)), ["paystack", "bachs"], "strict mode never demotes");
        assert!(is_unhealthy(1, 3) && !is_unhealthy(3, 3) && !is_unhealthy(0, 2));
    }
}
