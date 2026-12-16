//! Paystack: webhook signature check, event parsing, and the two API calls we
//! make (initialise a transaction, verify a transaction).
//!
//! Rules this module enforces, from Paystack's documentation:
//! * A webhook is genuine only if `x-paystack-signature` equals the
//!   HMAC-SHA512 of the **raw request body** keyed with the secret key.
//!   We compare in constant time and never parse before checking.
//! * A webhook alone never grants access. The caller must also call Verify
//!   Transaction and compare status, amount and currency with our own order.

use async_trait::async_trait;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha512;

use crate::error::{AppError, Result};

type HmacSha512 = Hmac<Sha512>;

/// True when `signature_hex` is the HMAC-SHA512 of `body` under `secret`.
pub fn signature_is_valid(secret: &str, body: &[u8], signature_hex: &str) -> bool {
    let Ok(sig) = hex::decode(signature_hex.trim()) else {
        return false;
    };
    let Ok(mut mac) = HmacSha512::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    // verify_slice compares in constant time
    mac.verify_slice(&sig).is_ok()
}

/// Compute the signature Paystack would send. Used by tests and by tooling
/// that replays events.
pub fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = HmacSha512::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// The part of a webhook body we use.
#[derive(Debug, Deserialize)]
pub struct WebhookEvent {
    pub event: String,
    pub data: WebhookData,
}

#[derive(Debug, Deserialize)]
pub struct WebhookData {
    #[serde(default)]
    pub reference: Option<String>,
}

impl WebhookEvent {
    pub fn parse(body: &[u8]) -> Result<Self> {
        serde_json::from_slice(body).map_err(|_| AppError::BadRequest("webhook body is not valid".into()))
    }
}

/// What Paystack's Verify Transaction call tells us. This, not the webhook, is
/// what we trust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTransaction {
    /// Paystack's transaction id, used as the idempotency key for payments.
    pub id: String,
    pub reference: String,
    /// `"success"`, `"failed"`, `"abandoned"` ...
    pub status: String,
    pub amount_kobo: i64,
    pub currency: String,
    pub channel: Option<String>,
    pub fees_kobo: i64,
    /// The full gateway answer, kept for audit.
    pub raw: serde_json::Value,
}

/// A transaction we asked Paystack to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitializedTransaction {
    pub authorization_url: String,
    pub reference: String,
}

#[derive(Debug, Clone)]
pub struct InitializeRequest<'a> {
    pub secret: &'a str,
    pub reference: &'a str,
    pub amount_kobo: i64,
    pub currency: &'a str,
    pub email: &'a str,
    pub callback_url: Option<&'a str>,
    /// Paystack subaccount code when the tenant is paid through a subaccount.
    pub subaccount: Option<&'a str>,
    pub metadata: serde_json::Value,
}

/// A payment the provider opened for us: where to send the customer, and the
/// provider's own id for it (when it has one) so we can verify it later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedPayment {
    pub authorization_url: String,
    /// Bachs `checkout_id`, Monnify `transactionReference`; `None` for Paystack and Flutterwave.
    pub gateway_ref: Option<String>,
}

/// A one-off bank account the customer pays into, shown on OUR page (no redirect to the provider).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferAccount {
    pub bank_name: String,
    pub account_number: String,
    /// May be empty when the provider does not return one; the screen then omits the line.
    pub account_name: String,
    /// What the customer must send, in kobo (the provider's figure; normally equals the price).
    pub amount_kobo: i64,
    /// When the account stops accepting money, as the provider states it (ISO text), if it says.
    pub expires_at: Option<String>,
    /// Seconds the account stays valid from now, when known (drives the countdown on the page).
    pub expires_in_secs: Option<i64>,
    /// The provider's own id for this payment (Monnify `transactionReference`, Korapay `payment_reference`).
    pub gateway_ref: Option<String>,
}

/// What a signed provider notification told us, after its signature was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookAction {
    /// Not a successful collection (or not an event we act on). Acknowledge and drop.
    Ignore { event: String },
    /// The provider says our `reference` was paid. The notification is signed,
    /// so it is authentic; the caller still checks amount and currency against
    /// the order before granting anything. `session_id` is the provider's checkout
    /// id, for notifications that carry it but not our reference (Bachs can omit
    /// `data.reference`).
    Paid { reference: String, charge_id: Option<String>, amount: Option<String>, currency: Option<String>, session_id: Option<String> },
}

/// Extra identifiers that help a provider find the payment when verifying.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyHint {
    /// The provider's id for the charge, taken from the (signed) notification.
    pub charge_id: Option<String>,
    /// The provider's id for the checkout, stored on the order when we opened it.
    pub session_id: Option<String>,
}

/// Everything we need from a payment provider. A trait so tests run without
/// the network. The three methods after `refund` have defaults so a provider
/// (or a test double) only implements what it supports.
#[async_trait]
pub trait Gateway: Send + Sync {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction>;
    async fn verify(&self, secret: &str, reference: &str) -> Result<VerifiedTransaction>;
    /// Return money to the customer's original payment method.
    async fn refund(&self, _secret: &str, _reference: &str, _amount_kobo: i64, _note: &str) -> Result<RefundResult> {
        Err(gw("this gateway cannot refund"))
    }
    /// Like `initialize`, but also reports the provider's own checkout id.
    async fn open_payment(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        let i = self.initialize(req).await?;
        Ok(OpenedPayment { authorization_url: i.authorization_url, gateway_ref: None })
    }
    /// Like `verify`, with identifiers the notification and our order carry.
    async fn verify_with(&self, secret: &str, reference: &str, _hint: &VerifyHint) -> Result<VerifiedTransaction> {
        self.verify(secret, reference).await
    }
    /// Open a payment as a one-off transfer account to show on our own page. Providers that cannot do this
    /// say so here; callers only ask providers for which `gateways::supports_transfer` is true.
    async fn open_transfer(&self, _req: InitializeRequest<'_>) -> Result<TransferAccount> {
        Err(gw("this gateway cannot show a transfer account"))
    }
    /// Open a hosted checkout restricted to bank transfer. The customer leaves our page and pays into a
    /// one-off account number there (Bachs `NGN_BANK_TRANSFER` corridor), unlike `open_transfer` where the
    /// account is shown on our own page. Used only when no provider can show an account inline.
    async fn open_transfer_checkout(&self, _req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        Err(gw("this gateway has no bank-transfer checkout"))
    }
    /// A cheap authenticated call that proves the keys work. Returns a short note for the admin screen.
    async fn check(&self, _secret: &str) -> Result<String> {
        Err(gw("this gateway cannot be tested from here"))
    }
    /// Check a notification's signature over the RAW body and say what it means.
    /// `Err(AppError::Unauthorised)` means the signature was wrong.
    fn parse_webhook(&self, _secret: &str, _headers: &axum::http::HeaderMap, _body: &[u8]) -> Result<WebhookAction> {
        Err(gw("this gateway has no webhook handler"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundResult {
    pub provider_ref: String,
    /// Paystack's own word: usually `pending` or `processed`.
    pub status: String,
}

/// The real thing: talks to api.paystack.co.
pub struct PaystackHttp {
    client: reqwest::Client,
    base: String,
}

impl PaystackHttp {
    pub fn new() -> Self {
        Self::with_base("https://api.paystack.co")
    }

    pub fn with_base(base: &str) -> Self {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().expect("HTTP client builds");
        PaystackHttp { client, base: base.trim_end_matches('/').to_string() }
    }
}

impl Default for PaystackHttp {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn gw(e: impl std::fmt::Display) -> AppError {
    AppError::Gateway(e.to_string())
}

#[async_trait]
impl Gateway for PaystackHttp {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction> {
        let mut body = serde_json::json!({
            "email": req.email,
            "amount": req.amount_kobo,
            "currency": req.currency,
            "reference": req.reference,
            "metadata": req.metadata,
        });
        if let Some(cb) = req.callback_url {
            body["callback_url"] = cb.into();
        }
        if let Some(sub) = req.subaccount {
            body["subaccount"] = sub.into();
        }
        let resp = self.client.post(format!("{}/transaction/initialize", self.base)).bearer_auth(req.secret).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: serde_json::Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != true {
            return Err(gw(format!("initialize rejected ({status}): {}", v["message"])));
        }
        let url = v["data"]["authorization_url"].as_str().ok_or_else(|| gw("no authorization_url"))?;
        Ok(InitializedTransaction { authorization_url: url.to_string(), reference: req.reference.to_string() })
    }

    async fn open_transfer(&self, req: InitializeRequest<'_>) -> Result<TransferAccount> {
        // Charge API "Pay with Transfer": a temporary account number for exactly this amount. The same
        // `charge.success` webhook and Verify Transaction call confirm it as for any other Paystack payment.
        let mut body = serde_json::json!({
            "email": req.email,
            "amount": req.amount_kobo.to_string(),
            "reference": req.reference,
            "metadata": req.metadata,
            "bank_transfer": {},
        });
        if let Some(sub) = req.subaccount {
            body["subaccount"] = sub.into();
        }
        let resp = self.client.post(format!("{}/charge", self.base)).bearer_auth(req.secret).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: serde_json::Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != true {
            return Err(gw(format!("paystack transfer rejected ({status}): {}", v["message"])));
        }
        parse_transfer(&v, req.amount_kobo)
    }

    async fn refund(&self, secret: &str, reference: &str, amount_kobo: i64, note: &str) -> Result<RefundResult> {
        let body = serde_json::json!({ "transaction": reference, "amount": amount_kobo, "currency": "NGN", "merchant_note": note });
        let resp = self.client.post(format!("{}/refund", self.base)).bearer_auth(secret).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: serde_json::Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != true {
            return Err(gw(format!("refund rejected ({status}): {}", v["message"])));
        }
        let id = match &v["data"]["id"] {
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::String(s) => s.clone(),
            _ => reference.to_string(),
        };
        Ok(RefundResult { provider_ref: id, status: v["data"]["status"].as_str().unwrap_or("pending").to_string() })
    }

    async fn check(&self, secret: &str) -> Result<String> {
        let resp = self.client.get(format!("{}/bank", self.base)).query(&[("perPage", "1")]).bearer_auth(secret).send().await.map_err(gw)?;
        match resp.status().as_u16() {
            200..=299 => Ok("Paystack accepted the key".into()),
            401 | 403 => Err(gw("Paystack rejected the key")),
            c => Err(gw(format!("Paystack answered {c}"))),
        }
    }

    async fn verify(&self, secret: &str, reference: &str) -> Result<VerifiedTransaction> {
        let resp = self.client.get(format!("{}/transaction/verify/{}", self.base, reference)).bearer_auth(secret).send().await.map_err(gw)?;
        let status = resp.status();
        let v: serde_json::Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != true {
            return Err(gw(format!("verify rejected ({status}): {}", v["message"])));
        }
        parse_verify(&v)
    }
}

/// Read Paystack's bank-transfer charge answer. Public so tests can feed it samples.
pub fn parse_transfer(v: &serde_json::Value, amount_kobo: i64) -> Result<TransferAccount> {
    let d = &v["data"];
    let number = d["account_number"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("paystack answered without an account number"))?;
    let bank =
        d["bank"]["name"].as_str().or_else(|| d["bank"].as_str()).filter(|s| !s.is_empty()).ok_or_else(|| gw("paystack answered without a bank name"))?;
    Ok(TransferAccount {
        bank_name: bank.to_string(),
        account_number: number.to_string(),
        account_name: d["account_name"].as_str().unwrap_or_default().to_string(),
        amount_kobo,
        expires_at: d["account_expires_at"].as_str().map(str::to_string),
        expires_in_secs: None,
        gateway_ref: None,
    })
}

/// Turn Paystack's verify answer into our type. Public so tests can feed it samples.
pub fn parse_verify(v: &serde_json::Value) -> Result<VerifiedTransaction> {
    let d = &v["data"];
    // Paystack sends the id as a number; accept a string too.
    let id = match &d["id"] {
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        _ => return Err(gw("verify answer has no transaction id")),
    };
    Ok(VerifiedTransaction {
        id,
        reference: d["reference"].as_str().ok_or_else(|| gw("verify answer has no reference"))?.to_string(),
        status: d["status"].as_str().ok_or_else(|| gw("verify answer has no status"))?.to_string(),
        amount_kobo: d["amount"].as_i64().ok_or_else(|| gw("verify answer has no amount"))?,
        currency: d["currency"].as_str().unwrap_or("NGN").to_string(),
        channel: d["channel"].as_str().map(str::to_string),
        fees_kobo: d["fees"].as_i64().unwrap_or(0),
        raw: v.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_correct_signature_passes() {
        let body = br#"{"event":"charge.success","data":{"reference":"ord_X"}}"#;
        let sig = sign("sk_test_secret", body);
        assert!(signature_is_valid("sk_test_secret", body, &sig));
    }

    #[test]
    fn a_wrong_secret_body_or_signature_fails() {
        let body = br#"{"event":"charge.success"}"#;
        let sig = sign("sk_test_secret", body);
        assert!(!signature_is_valid("sk_test_other", body, &sig), "wrong secret");
        assert!(!signature_is_valid("sk_test_secret", br#"{"event":"charge.success "}"#, &sig), "changed body");
        assert!(!signature_is_valid("sk_test_secret", body, "deadbeef"), "short signature");
        assert!(!signature_is_valid("sk_test_secret", body, "not hex at all"), "not hex");
        assert!(!signature_is_valid("sk_test_secret", body, ""), "empty");
    }

    #[test]
    fn signature_check_ignores_hex_case_and_padding_whitespace() {
        let body = b"{}";
        let sig = sign("k", body).to_uppercase();
        assert!(signature_is_valid("k", body, &format!(" {sig} ")));
    }

    #[test]
    fn webhook_event_parses_reference() {
        let e = WebhookEvent::parse(br#"{"event":"charge.success","data":{"reference":"ord_A","amount":100}}"#).unwrap();
        assert_eq!(e.event, "charge.success");
        assert_eq!(e.data.reference.as_deref(), Some("ord_A"));
        assert!(WebhookEvent::parse(b"not json").is_err());
    }

    #[test]
    fn verify_answer_parses_numbers_and_missing_fees() {
        let v = serde_json::json!({"status": true, "data": {
            "id": 4099260516u64, "reference": "ord_A", "status": "success",
            "amount": 50000, "currency": "NGN", "channel": "bank_transfer", "fees": null }});
        let t = parse_verify(&v).unwrap();
        assert_eq!(t.id, "4099260516");
        assert_eq!(t.amount_kobo, 50000);
        assert_eq!(t.fees_kobo, 0);
        assert_eq!(t.channel.as_deref(), Some("bank_transfer"));
        assert!(parse_verify(&serde_json::json!({"data": {}})).is_err());
    }

    #[test]
    fn the_transfer_charge_answer_becomes_an_account() {
        let v = serde_json::json!({"status":true,"data":{"reference":"ord_X","status":"pending_bank_transfer","account_number":"9988776655","account_name":"Paystack-Titan","bank":{"name":"Wema Bank","slug":"wema-bank"},"account_expires_at":"2026-12-07T10:00:00Z"}});
        let t = parse_transfer(&v, 50_000).unwrap();
        assert_eq!((t.bank_name.as_str(), t.account_number.as_str(), t.amount_kobo), ("Wema Bank", "9988776655", 50_000));
        assert_eq!(t.expires_at.as_deref(), Some("2026-12-07T10:00:00Z"));
        assert!(parse_transfer(&serde_json::json!({"status":true,"data":{"account_number":"1"}}), 1).is_err(), "no bank name: refused");
    }
}
