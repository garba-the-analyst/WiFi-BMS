//! Bachs (docs.bachs.io).
//!
//! Credentials (JSON, stored encrypted):
//! `{"p":"bachs","api_key":"sk_live_... or sk_sandbox_...","webhook_secret":"..."}`
//! * `api_key`        sent as `Authorization: Bearer`. The prefix picks the host:
//!   `sk_sandbox_` -> https://sandbox-api.bachs.io, anything else -> https://api.bachs.io.
//! * `webhook_secret` the signing secret shown when you create the webhook endpoint in the Bachs dashboard.
//!
//! Read from Bachs' documentation
//! * Amounts are DECIMAL STRINGS in the currency (`"500.00"`), never minor units.
//! * Open: `POST /v1/checkout-sessions`, exactly one pricing source. We use `pricing` (a raw amount,
//!   no catalogue product needed) plus our order reference in `reference`. The answer has `checkout_id`
//!   and `checkout_url`; the customer is sent to `checkout_url`, and returns to `success_url`.
//! * Notify: `collection.succeeded` is the event that means money was collected. Headers
//!   `X-Bachs-Timestamp`, `X-Bachs-Signature` and `X-Bachs-Signature-V2` (`t={ts},v1={hex}`); the signature is
//!   HMAC-SHA256 (hex) of `"{ts}.{raw body}"` keyed with the webhook secret; deliveries older than 5 minutes
//!   are refused. Retried up to 5 times, so the same event id can arrive again (fulfilment is idempotent).
//!   `data.status` is uppercase: `SUCCEEDED`, `ACCEPTED` (accepted on other terms) or `OVERPAID`.
//!   `data.reference` is the reference we supplied; `data.charge_id` identifies the charge.
//! * Refund: `POST /v1/refunds` with `charge_id`, `reference`, optional `amount` (decimal string). One refund per payment.
//! * Bank transfer: a checkout restricted with `payment_method_types: ["NGN_BANK_TRANSFER"]` shows the customer a
//!   one-off account number (valid 30 minutes) on the hosted page, fixed to our amount and carrying our
//!   `reference`. (The permanent virtual account is NOT used: one number for the whole business, no order tied
//!   to it, and deposits would have to be matched by guesswork.)
//!
//! Verify: `GET /v1/payments/{charge_id}` ("Retrieve a payment") returns the payment object:
//!   `payment_id`, `reference`, `checkout_id`, lowercase `status`, decimal-string `amount` /
//!   `amount_paid`, `currency`, and `fees: {amount, currency}`. Errors are `{detail, error_code}`.
//!   It fails CLOSED: any answer we cannot match to our order (reference or checkout id, status,
//!   currency, amount) is an error and nothing is fulfilled.
//!   `GET /v1/checkout-sessions?reference={order_reference}` is the fallback when no charge id exists.
//! * Webhooks: `collection.succeeded` is the money signal, and `checkout.completed` (`payment_status:
//!   "paid"`, with the charge nested in `data.charge`) means the same thing and may arrive first; we
//!   act on either. `data.reference` is only present "when available", so a notification that carries
//!   `checkout_id` but no reference is matched to the order by that checkout id instead.
//!   Fulfilment builds a `VerifiedTransaction` from the signed webhook data directly, so the verify
//!   call is only a safety net for `check_order` when a webhook was lost. Confirmed working against the live API.

use async_trait::async_trait;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

use super::{creds_fields, ct_eq, decimal_to_kobo, kobo_to_decimal, now_unix};
use crate::error::{AppError, Result};
use crate::paystack::{gw, Gateway, InitializeRequest, InitializedTransaction, OpenedPayment, RefundResult, VerifiedTransaction, VerifyHint, WebhookAction};

type HmacSha256 = Hmac<Sha256>;

/// Notifications older (or newer) than this are refused, per Bachs' replay guidance.
const TOLERANCE_SECS: i64 = 300;

pub struct BachsHttp {
    client: reqwest::Client,
    /// Overrides the host in tests. `None` picks sandbox or live from the key.
    base_override: Option<String>,
}

impl BachsHttp {
    pub fn new() -> Self {
        BachsHttp { client: client(), base_override: None }
    }
    pub fn with_base(base: &str) -> Self {
        BachsHttp { client: client(), base_override: Some(base.trim_end_matches('/').to_string()) }
    }
    fn base(&self, api_key: &str) -> String {
        match &self.base_override {
            Some(b) => b.clone(),
            None if api_key.starts_with("sk_sandbox_") => "https://sandbox-api.bachs.io".into(),
            None => "https://api.bachs.io".into(),
        }
    }

    async fn open_checkout(&self, req: InitializeRequest<'_>, bank_only: bool) -> Result<OpenedPayment> {
        let key = api_key(req.secret)?;
        let body = checkout_body(&req, bank_only);
        let resp = self.client.post(format!("{}/v1/checkout-sessions", self.base(&key))).bearer_auth(&key).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("bachs rejected the checkout ({status}): {}", err_detail(&v))));
        }
        let url = v["checkout_url"].as_str().ok_or_else(|| gw("bachs answered without a checkout_url"))?;
        Ok(OpenedPayment { authorization_url: url.to_string(), gateway_ref: v["checkout_id"].as_str().map(str::to_string) })
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().expect("HTTP client builds")
}

impl Default for BachsHttp {
    fn default() -> Self {
        Self::new()
    }
}

/// Bachs errors are `{detail, error_code}`; older shapes are tolerated for the message only.
fn err_detail(v: &Value) -> String {
    v["detail"]
        .as_str()
        .or_else(|| v["message"].as_str())
        .or_else(|| v["error"]["detail"].as_str())
        .or_else(|| v["error"]["message"].as_str())
        .unwrap_or("no reason given")
        .to_string()
}

fn api_key(creds: &str) -> Result<String> {
    Ok(creds_fields(creds, "bachs", &["api_key"])?["api_key"].as_str().unwrap_or_default().trim().to_string())
}

/// Bachs metadata is a flat map of strings (up to 20 pairs). Flatten ours.
fn flat_metadata(m: &Value) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(o) = m.as_object() {
        for (k, v) in o.iter().take(20) {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Null => continue,
                other => other.to_string(),
            };
            out.insert(k.clone(), Value::String(s));
        }
    }
    Value::Object(out)
}

/// The signature Bachs sends for `body` at unix time `ts`: lowercase hex HMAC-SHA256 of `"{ts}.{body}"`.
pub fn sign(secret: &str, ts: i64, body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(ts.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Check an `X-Bachs-Signature-V2` header (`t=...,v1=...`) against the raw body. `now` is injected for tests.
pub fn signature_is_valid(secret: &str, header: &str, body: &[u8], now: i64) -> bool {
    let mut ts: Option<i64> = None;
    let mut sigs: Vec<&str> = Vec::new();
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", v)) => ts = v.trim().parse().ok(),
            Some(("v1", v)) => sigs.push(v.trim()),
            _ => {}
        }
    }
    let Some(mut ts) = ts else { return false };
    let signed_ts = ts;
    if ts > 10_000_000_000 {
        ts /= 1000; // milliseconds
    }
    if (now - ts).abs() > TOLERANCE_SECS {
        return false;
    }
    // The signed string uses the timestamp exactly as sent.
    let expected = sign(secret, signed_ts, body);
    // Check every candidate (a rotated secret can send two) without short-circuiting on the first.
    sigs.iter().fold(false, |ok, s| ok | ct_eq(s.to_ascii_lowercase().as_bytes(), expected.as_bytes()))
}

/// The same check via the plain headers: `X-Bachs-Timestamp` + `X-Bachs-Signature`.
/// Both header styles carry the same digest and Bachs sends both; either may verify.
pub fn signature_v1_is_valid(secret: &str, timestamp: &str, signature: &str, body: &[u8], now: i64) -> bool {
    let Ok(mut ts) = timestamp.trim().parse::<i64>() else { return false };
    if ts > 10_000_000_000 {
        ts /= 1000; // milliseconds
    }
    if (now - ts).abs() > TOLERANCE_SECS {
        return false;
    }
    let expected = sign(secret, ts, body);
    ct_eq(signature.trim().to_ascii_lowercase().as_bytes(), expected.as_bytes())
}

/// Turn a retrieved payment into our type. `reference` and `session_id` are OUR values for the order;
/// the answer must be provably about this order. Public so tests can feed it samples.
pub fn parse_payment(v: &Value, reference: &str, session_id: Option<&str>) -> Result<VerifiedTransaction> {
    // The retrieve-payment object names it `payment_id`; webhook-shaped answers use `charge_id`;
    // a checkout-session answer has only `checkout_id`.
    let id = v["charge_id"]
        .as_str()
        .or_else(|| v["payment_id"].as_str())
        .or_else(|| v["id"].as_str())
        .or_else(|| v["checkout_id"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| gw("payment answer has no charge id"))?
        .to_string();
    let status = match v["status"].as_str().ok_or_else(|| gw("payment answer has no status"))?.to_ascii_lowercase().as_str() {
        // Bachs' own guidance: fulfil on succeeded, accepted or overpaid. A checkout session that has been
        // paid reads "completed" (or "paid"); fulfil.rs still compares the amount.
        "succeeded" | "accepted" | "overpaid" | "completed" | "paid" => "success".to_string(),
        other => other.to_string(),
    };
    // Prove the payment belongs to this order: either it names our reference, or it names the checkout we opened.
    let bound_ref = match (v["reference"].as_str().filter(|s| !s.is_empty()), v["checkout_id"].as_str().filter(|s| !s.is_empty()), session_id) {
        (Some(r), _, _) => r.to_string(),
        (None, Some(c), Some(s)) if c == s => reference.to_string(),
        _ => return Err(gw("payment answer cannot be tied to our order")),
    };
    let currency = v["currency"].as_str().ok_or_else(|| gw("payment answer has no currency"))?.to_string();
    // Money actually received wins over money requested ("started" is how an underpayment shows up).
    let amount = v["amount_paid"].as_str().filter(|s| !s.is_empty()).or_else(|| v["amount"].as_str()).ok_or_else(|| gw("payment answer has no amount"))?;
    // The fee arrives as fees:{amount,currency} on the payment object (processing_fee on webhooks).
    let fee = match (v["fees"]["amount"].as_str(), v["fees"]["currency"].as_str()) {
        (Some(f), Some(c)) if c == currency => decimal_to_kobo(f).unwrap_or(0),
        _ => v["processing_fee"].as_str().and_then(|f| decimal_to_kobo(f).ok()).unwrap_or(0),
    };
    let channel = v["payment_method_details"]["type"].as_str().or_else(|| v["payment_method"].as_str()).or_else(|| v["channel"].as_str()).map(str::to_string);
    Ok(VerifiedTransaction { id, reference: bound_ref, status, amount_kobo: decimal_to_kobo(amount)?, currency, channel, fees_kobo: fee, raw: v.clone() })
}

/// The checkout-session request body. `bank_only` restricts the hosted page to the NGN bank-transfer
/// corridor, so the customer is shown a one-off account number for exactly this order.
fn checkout_body(req: &InitializeRequest<'_>, bank_only: bool) -> Value {
    let mut body = json!({
        "pricing": { "currency": req.currency, "amount": kobo_to_decimal(req.amount_kobo) },
        "customer": { "email": req.email },
        "reference": req.reference,
        "metadata": flat_metadata(&req.metadata),
        "expires_in_minutes": 60,
    });
    if bank_only {
        body["payment_method_types"] = json!(["NGN_BANK_TRANSFER"]);
    }
    if let Some(cb) = req.callback_url {
        body["success_url"] = cb.into();
        body["cancel_url"] = cb.into();
    }
    body
}

#[async_trait]
impl Gateway for BachsHttp {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction> {
        let o = self.open_payment(req.clone()).await?;
        Ok(InitializedTransaction { authorization_url: o.authorization_url, reference: req.reference.to_string() })
    }

    async fn open_payment(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        self.open_checkout(req, false).await
    }

    async fn open_transfer_checkout(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        // Bank transfer only: the hosted page shows a one-off NGN account number for this order.
        self.open_checkout(req, true).await
    }

    async fn check(&self, secret: &str) -> Result<String> {
        let key = api_key(secret)?;
        // Only the key is tested (an unauthenticated call is refused with 401/403). The webhook secret can only be
        // proven by Bachs' "send test event" button, which must reach this server's webhook URL.
        let resp = self.client.get(format!("{}/v1/payments", self.base(&key))).query(&[("limit", "1")]).bearer_auth(&key).send().await.map_err(gw)?;
        match resp.status().as_u16() {
            401 | 403 => Err(gw("Bachs rejected the API key")),
            c if c >= 500 => Err(gw(format!("Bachs answered {c}"))),
            _ => Ok(format!("Bachs reachable, key accepted ({})", if key.starts_with("sk_sandbox_") { "sandbox" } else { "live" })),
        }
    }

    async fn verify(&self, _secret: &str, _reference: &str) -> Result<VerifiedTransaction> {
        // Bachs verifies by charge id, which only a notification (or our stored checkout) can supply.
        Err(gw("bachs payments are verified with verify_with (needs the charge id)"))
    }

    async fn verify_with(&self, secret: &str, reference: &str, hint: &VerifyHint) -> Result<VerifiedTransaction> {
        let key = api_key(secret)?;

        // Prefer the provider's charge id when we have one.
        let charge_ok = hint.charge_id.as_deref().filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')).is_some();
        if charge_ok {
            let charge = hint.charge_id.as_deref().unwrap();
            let resp = self.client.get(format!("{}/v1/payments/{}", self.base(&key), charge)).bearer_auth(&key).send().await.map_err(gw)?;
            let status = resp.status();
            let v: Value = resp.json().await.map_err(gw)?;
            if !status.is_success() {
                return Err(gw(format!("bachs verify failed ({status}): {}", err_detail(&v))));
            }
            return parse_payment(&v, reference, hint.session_id.as_deref());
        }

        // No charge id: look the checkout session up by our order reference.
        // Bachs returns checkout sessions with checkout_id, status, amount, currency, reference.
        let resp = self
            .client
            .get(format!("{}/v1/checkout-sessions", self.base(&key)))
            .query(&[("reference", reference), ("limit", "1")])
            .bearer_auth(&key)
            .send()
            .await
            .map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("bachs verify failed ({status}): {}", err_detail(&v))));
        }
        let items = v["items"].as_array().ok_or_else(|| gw("bachs checkout list has no items"))?;
        let session = items
            .iter()
            .find(|s| {
                s["reference"].as_str().filter(|r| !r.is_empty()) == Some(reference)
                    || s["checkout_id"].as_str().filter(|c| !c.is_empty()) == hint.session_id.as_deref()
            })
            .ok_or_else(|| gw("bachs checkout session not found for this order"))?;
        parse_payment(session, reference, hint.session_id.as_deref())
    }

    async fn refund(&self, secret: &str, charge_id: &str, amount_kobo: i64, note: &str) -> Result<RefundResult> {
        let key = api_key(secret)?;
        // One refund per payment, so a fixed reference per charge also makes a retry safe (a duplicate is refused, not repeated).
        let body = json!({
            "charge_id": charge_id,
            "reference": format!("rf_{charge_id}"),
            "idempotency_key": format!("rf_{charge_id}"),
            "amount": kobo_to_decimal(amount_kobo),
            "reason": note,
        });
        let resp = self.client.post(format!("{}/v1/refunds", self.base(&key))).bearer_auth(&key).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("bachs refund rejected ({status}): {}", err_detail(&v))));
        }
        Ok(RefundResult {
            provider_ref: v["refund_id"].as_str().unwrap_or(charge_id).to_string(),
            status: v["status"].as_str().unwrap_or("processing").to_string(),
        })
    }

    fn parse_webhook(&self, secret: &str, headers: &axum::http::HeaderMap, body: &[u8]) -> Result<WebhookAction> {
        let creds = creds_fields(secret, "bachs", &["webhook_secret"])?;
        let wh = creds["webhook_secret"].as_str().unwrap_or_default();
        let now = now_unix();
        let v2 = headers.get("x-bachs-signature-v2").and_then(|v| v.to_str().ok()).unwrap_or("");
        let ts = headers.get("x-bachs-timestamp").and_then(|v| v.to_str().ok()).unwrap_or("");
        let v1 = headers.get("x-bachs-signature").and_then(|v| v.to_str().ok()).unwrap_or("");
        if !signature_is_valid(wh, v2, body, now) && !signature_v1_is_valid(wh, ts, v1, body, now) {
            return Err(AppError::Unauthorised);
        }
        let v: Value = serde_json::from_slice(body).map_err(|_| AppError::BadRequest("webhook body is not valid".into()))?;
        let event = v["type"].as_str().unwrap_or("").to_string();
        let d = &v["data"];
        // `data.reference` is present only "when available"; `checkout_id` is the other way home.
        let reference = d["reference"].as_str().filter(|r| !r.is_empty()).unwrap_or("").to_string();
        let checkout_id = d["checkout_id"].as_str().filter(|c| !c.is_empty()).map(str::to_string);
        // A deposit with no reference and no checkout (e.g. a virtual account) is not ours.
        if reference.is_empty() && checkout_id.is_none() {
            return Ok(WebhookAction::Ignore { event: format!("{event} (no reference)") });
        }
        match event.as_str() {
            // The money signal.
            "collection.succeeded" if matches!(d["status"].as_str(), Some("SUCCEEDED" | "ACCEPTED" | "OVERPAID")) => Ok(WebhookAction::Paid {
                reference: reference.clone(),
                charge_id: d["charge_id"].as_str().map(str::to_string),
                amount: d["amount"].as_str().map(str::to_string),
                currency: d["currency"].as_str().map(str::to_string),
                session_id: checkout_id.clone(),
            }),
            // The same payment, announced from the checkout side; either may arrive first.
            "checkout.completed" if d["payment_status"].as_str() == Some("paid") && d["charge"]["id"].as_str().is_some() => Ok(WebhookAction::Paid {
                reference: reference.clone(),
                charge_id: d["charge"]["id"].as_str().map(str::to_string),
                amount: None,
                currency: None,
                session_id: checkout_id.clone(),
            }),
            _ => Ok(WebhookAction::Ignore { event }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    const WH: &str = "whsec_test_123";
    const CREDS: &str = r#"{"p":"bachs","api_key":"sk_sandbox_x","webhook_secret":"whsec_test_123"}"#;
    const PAID: &str = r#"{"id":"evt_1","type":"collection.succeeded","created_at":"2026-12-04T09:00:00Z","organization_id":"org_1","data":{"charge_id":"ch_1","checkout_id":"chk_1","reference":"ord_A","status":"SUCCEEDED","amount":"500.00","currency":"NGN"}}"#;

    fn signed(ts: i64, body: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-bachs-signature-v2", format!("t={ts},v1={}", sign(WH, ts, body.as_bytes())).parse().unwrap());
        h
    }

    #[test]
    fn a_fresh_correctly_signed_event_is_accepted() {
        let g = BachsHttp::new();
        let a = g.parse_webhook(CREDS, &signed(now_unix(), PAID), PAID.as_bytes()).unwrap();
        assert_eq!(
            a,
            WebhookAction::Paid {
                reference: "ord_A".into(),
                charge_id: Some("ch_1".into()),
                amount: Some("500.00".into()),
                currency: Some("NGN".into()),
                session_id: Some("chk_1".into())
            }
        );
    }

    #[test]
    fn tampered_body_wrong_secret_stale_and_missing_signatures_are_refused() {
        let g = BachsHttp::new();
        let now = now_unix();
        let tampered = PAID.replace("500.00", "5.00");
        assert!(matches!(g.parse_webhook(CREDS, &signed(now, PAID), tampered.as_bytes()), Err(AppError::Unauthorised)), "body changed");
        let other = r#"{"p":"bachs","api_key":"k","webhook_secret":"different"}"#;
        assert!(matches!(g.parse_webhook(other, &signed(now, PAID), PAID.as_bytes()), Err(AppError::Unauthorised)), "wrong secret");
        assert!(matches!(g.parse_webhook(CREDS, &signed(now - 301, PAID), PAID.as_bytes()), Err(AppError::Unauthorised)), "replayed after 5 minutes");
        assert!(matches!(g.parse_webhook(CREDS, &signed(now + 301, PAID), PAID.as_bytes()), Err(AppError::Unauthorised)), "from the future");
        assert!(matches!(g.parse_webhook(CREDS, &HeaderMap::new(), PAID.as_bytes()), Err(AppError::Unauthorised)), "no header");
        let mut junk = HeaderMap::new();
        junk.insert("x-bachs-signature-v2", "garbage".parse().unwrap());
        assert!(matches!(g.parse_webhook(CREDS, &junk, PAID.as_bytes()), Err(AppError::Unauthorised)), "unparseable header");
    }

    #[test]
    fn signature_edges() {
        let now = 1_800_000_000;
        let body = b"{}";
        let good = sign(WH, now, body);
        assert!(signature_is_valid(WH, &format!("t={now},v1={good}"), body, now));
        assert!(signature_is_valid(WH, &format!("t={now},v1=deadbeef,v1={good}"), body, now), "rotated secrets send two v1 values");
        assert!(signature_is_valid(WH, &format!("t={now}, v1={}", good.to_uppercase()), body, now), "hex case and spacing");
        assert!(!signature_is_valid(WH, &format!("v1={good}"), body, now), "no timestamp");
        assert!(!signature_is_valid(WH, &format!("t={now}"), body, now), "no signature");
        assert!(!signature_is_valid("", &format!("t={now},v1={good}"), body, now), "empty secret");
        assert!(signature_is_valid(WH, &format!("t={},v1={}", now * 1000, sign(WH, now * 1000, body)), body, now), "millisecond timestamps");
    }

    #[test]
    fn only_collected_money_with_our_reference_is_acted_on() {
        let g = BachsHttp::new();
        let now = now_unix();
        let ignore = |body: &str| matches!(g.parse_webhook(CREDS, &signed(now, body), body.as_bytes()), Ok(WebhookAction::Ignore { .. }));
        assert!(ignore(r#"{"id":"e","type":"checkout.completed","data":{"reference":"ord_A","status":"SUCCEEDED"}}"#));
        assert!(ignore(r#"{"id":"e","type":"collection.succeeded","data":{"reference":"ord_A","status":"UNDERPAID"}}"#));
        assert!(ignore(r#"{"id":"e","type":"collection.succeeded","data":{"reference":null,"status":"SUCCEEDED"}}"#), "a deposit that is not ours");
        // No reference but a checkout id: still our payment, matched by the checkout.
        let body = r#"{"id":"e","type":"collection.succeeded","data":{"checkout_id":"chk_9","charge_id":"ch_9","status":"SUCCEEDED"}}"#;
        assert_eq!(
            g.parse_webhook(CREDS, &signed(now, body), body.as_bytes()).unwrap(),
            WebhookAction::Paid { reference: "".into(), charge_id: Some("ch_9".into()), amount: None, currency: None, session_id: Some("chk_9".into()) }
        );
        // checkout.completed announces the same payment from the checkout side.
        let body = r#"{"id":"e","type":"checkout.completed","data":{"checkout_id":"chk_9","reference":"ord_A","payment_status":"paid","charge":{"id":"ch_9","status":"succeeded"}}}"#;
        assert!(matches!(g.parse_webhook(CREDS, &signed(now, body), body.as_bytes()).unwrap(), WebhookAction::Paid { .. }), "paid checkout");
        assert!(ignore(r#"{"id":"e","type":"checkout.completed","data":{"payment_status":"no_payment_required"}}"#), "nothing was collected");
        // The plain v1 headers verify too (Bachs sends both styles).
        let mut h = HeaderMap::new();
        h.insert("x-bachs-timestamp", now.to_string().parse().unwrap());
        h.insert("x-bachs-signature", sign(WH, now, PAID.as_bytes()).parse().unwrap());
        assert!(matches!(g.parse_webhook(CREDS, &h, PAID.as_bytes()).unwrap(), WebhookAction::Paid { .. }), "v1 headers");
        let mut stale = HeaderMap::new();
        stale.insert("x-bachs-timestamp", (now - 301).to_string().parse().unwrap());
        stale.insert("x-bachs-signature", sign(WH, now - 301, PAID.as_bytes()).parse().unwrap());
        assert!(matches!(g.parse_webhook(CREDS, &stale, PAID.as_bytes()), Err(AppError::Unauthorised)), "stale v1");
        assert!(ignore(r#"{"id":"e","type":"refund.paid","data":{}}"#));
        for s in ["ACCEPTED", "OVERPAID"] {
            let b = format!(r#"{{"id":"e","type":"collection.succeeded","data":{{"reference":"ord_A","charge_id":"ch_1","status":"{s}"}}}}"#);
            assert!(matches!(g.parse_webhook(CREDS, &signed(now, &b), b.as_bytes()), Ok(WebhookAction::Paid { .. })), "{s}");
        }
    }

    #[test]
    fn a_payment_must_be_tied_to_our_order() {
        let by_ref = json!({"charge_id":"ch_1","status":"succeeded","amount":"500.00","currency":"NGN","reference":"ord_A"});
        let t = parse_payment(&by_ref, "ord_A", None).unwrap();
        assert_eq!((t.id.as_str(), t.status.as_str(), t.amount_kobo, t.reference.as_str()), ("ch_1", "success", 50_000, "ord_A"));

        let by_checkout = json!({"charge_id":"ch_1","status":"succeeded","amount":"500.00","currency":"NGN","checkout_id":"chk_1"});
        assert_eq!(parse_payment(&by_checkout, "ord_A", Some("chk_1")).unwrap().reference, "ord_A");
        assert!(parse_payment(&by_checkout, "ord_A", Some("chk_OTHER")).is_err(), "a different checkout must not match");
        assert!(parse_payment(&by_checkout, "ord_A", None).is_err(), "no stored checkout id: cannot prove it is ours");

        // a payment that names someone else's reference is returned as such, so the caller's reference check fails it
        let other = json!({"charge_id":"ch_2","status":"succeeded","amount":"1.00","currency":"NGN","reference":"ord_B"});
        assert_eq!(parse_payment(&other, "ord_A", None).unwrap().reference, "ord_B");

        // The real retrieve-payment shape: payment_id, fees{}, amount_paid.
        let real = json!({
            "reference": "ord_A", "payment_id": "ch_1a2b", "checkout_id": "chk_1", "status": "succeeded",
            "amount": "75000.00", "amount_paid": "75000.00", "currency": "NGN",
            "fees": { "amount": "1125.00", "currency": "NGN" }, "payment_method": "NGN_BANK_TRANSFER",
        });
        let t = parse_payment(&real, "ord_A", Some("chk_1")).unwrap();
        assert_eq!((t.id.as_str(), t.amount_kobo, t.fees_kobo, t.channel.as_deref()), ("ch_1a2b", 7_500_000, 112_500, Some("NGN_BANK_TRANSFER")));
        // Underpaid-then-accepted: what arrived is what counts, so fulfilment can refuse a short payment.
        let short = json!({ "payment_id": "ch_s", "status": "accepted", "amount": "500.00", "amount_paid": "450.00", "currency": "NGN", "reference": "ord_A" });
        assert_eq!(parse_payment(&short, "ord_A", None).unwrap().amount_kobo, 45_000);

        // The checkout-session shape (what check_order polls by reference): only checkout_id, status "completed".
        let session = json!({
            "checkout_id": "chk_9", "status": "completed", "amount": "400.00", "currency": "NGN",
            "reference": "ord_A", "completed_at": "2026-12-19T15:39:54Z",
        });
        let t = parse_payment(&session, "ord_A", Some("chk_9")).unwrap();
        assert_eq!((t.id.as_str(), t.status.as_str(), t.amount_kobo), ("chk_9", "success", 40_000));
        // An unpaid session must not read as paid.
        let open = json!({
            "checkout_id": "chk_9", "status": "open", "amount": "400.00", "currency": "NGN", "reference": "ord_A",
        });
        assert_ne!(parse_payment(&open, "ord_A", Some("chk_9")).unwrap().status, "success");
    }

    #[test]
    fn unpaid_or_odd_payments_never_read_as_success() {
        for (status, want) in [
            ("open", "open"),
            ("failed", "failed"),
            ("incomplete", "incomplete"),
            ("underpaid", "underpaid"),
            ("refunded", "refunded"),
            ("accepted", "success"),
            ("overpaid", "success"),
        ] {
            let v = json!({"charge_id":"c","status":status,"amount":"500.00","currency":"NGN","reference":"r"});
            assert_eq!(parse_payment(&v, "r", None).unwrap().status, want, "{status}");
        }
        assert!(parse_payment(&json!({"status":"succeeded","amount":"1.00","currency":"NGN","reference":"r"}), "r", None).is_err(), "no id");
        assert!(
            parse_payment(&json!({"charge_id":"c","status":"succeeded","amount":"1.005","currency":"NGN","reference":"r"}), "r", None).is_err(),
            "sub-kobo amount"
        );
        assert!(
            parse_payment(&json!({"charge_id":"c","status":"succeeded","amount":500,"currency":"NGN","reference":"r"}), "r", None).is_err(),
            "amount must be a decimal string"
        );
    }

    #[test]
    fn metadata_is_flattened_to_strings() {
        let m = flat_metadata(&json!({"order_id":"abc","n":5,"skip":null,"site":"main"}));
        assert_eq!(m, json!({"order_id":"abc","n":"5","site":"main"}));
    }

    #[test]
    fn host_follows_the_key() {
        let g = BachsHttp::new();
        assert_eq!(g.base("sk_sandbox_abc"), "https://sandbox-api.bachs.io");
        assert_eq!(g.base("sk_live_abc"), "https://api.bachs.io");
    }

    #[test]
    fn a_bank_transfer_checkout_is_restricted_to_bank_transfer() {
        let req = InitializeRequest {
            secret: "sk_live_x",
            reference: "ord_A",
            amount_kobo: 50_000,
            currency: "NGN",
            email: "a@b.com",
            callback_url: Some("https://shop.example.com/order/ord_A"),
            subaccount: None,
            metadata: json!({ "order_id": "abc" }),
        };
        let card = checkout_body(&req, false);
        assert!(card.get("payment_method_types").is_none(), "card checkout offers every method: {card}");
        let transfer = checkout_body(&req, true);
        assert_eq!(transfer["payment_method_types"], json!(["NGN_BANK_TRANSFER"]));
        assert_eq!(transfer["pricing"]["amount"], "500.00");
        assert_eq!(transfer["reference"], "ord_A", "the one-off account is tied to our order");
    }
}
