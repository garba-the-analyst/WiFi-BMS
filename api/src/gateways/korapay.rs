//! Korapay (Kora), developers.korapay.com.
//!
//! Credentials (JSON, stored encrypted): `{"p":"korapay","secret_key":"sk_live_..."}` (test keys start `sk_test_`).
//! Test and live use the same host; the key decides.
//!
//! Flow, from Kora's published documentation
//! * Transfer on our page: `POST /merchant/api/v1/charges/bank-transfer` with `reference`, `amount` (NAIRA, number),
//!   `currency`, `customer{email}`. Answer `data.bank_account{account_name, account_number, bank_name, expiry_date_in_utc}`
//!   and `data.amount_expected` (what the customer must send, which can include a fee they bear).
//! * Hosted page (card / fallback): `POST /merchant/api/v1/charges/initialize`, answer `data.checkout_url`.
//! * Notify: `charge.success` with `data.status = "success"`. The `x-korapay-signature` header is the hex
//!   HMAC-SHA256, keyed with the secret key, of ONLY the `data` object. We hash the exact bytes of `data` as
//!   received (not a re-serialisation), so formatting differences cannot break or fake a signature.
//! * Verify: `GET /merchant/api/v1/charges/{reference}`; fulfil only when `status = "success"` and the amount matches.
//!
//! The exact verify and initialize paths and the key test could not be re-read from Kora's reference while this
//! was written (their guides link to it without quoting URLs). Everything here FAILS CLOSED: an unexpected
//! answer is an error, never a fulfilment. Run the sandbox checklist in docs/payments.md before going live.

use async_trait::async_trait;
use hmac::{Hmac, Mac};
use serde_json::{json, value::RawValue, Value};
use sha2::Sha256;

use super::{creds_fields, ct_eq, json_amount_to_kobo};
use crate::error::{AppError, Result};
use crate::paystack::{gw, Gateway, InitializeRequest, InitializedTransaction, OpenedPayment, TransferAccount, VerifiedTransaction, VerifyHint, WebhookAction};

type HmacSha256 = Hmac<Sha256>;

pub struct KorapayHttp {
    client: reqwest::Client,
    base: String,
}

impl KorapayHttp {
    pub fn new() -> Self {
        Self::with_base("https://api.korapay.com")
    }
    pub fn with_base(base: &str) -> Self {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().expect("HTTP client builds");
        KorapayHttp { client, base: base.trim_end_matches('/').to_string() }
    }
}

impl Default for KorapayHttp {
    fn default() -> Self {
        Self::new()
    }
}

fn key(creds: &str) -> Result<String> {
    Ok(creds_fields(creds, "korapay", &["secret_key"])?["secret_key"].as_str().unwrap_or_default().trim().to_string())
}

/// Naira as a JSON number. f64 prints the shortest exact form (1500, 1500.5): no rounding creeps in.
fn naira(kobo: i64) -> f64 {
    kobo as f64 / 100.0
}

/// Hex HMAC-SHA256 of `data_bytes` with the secret key.
pub fn sign(secret: &str, data_bytes: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(data_bytes);
    hex::encode(mac.finalize().into_bytes())
}

/// Read Kora's bank-transfer answer. Public so tests can feed it samples.
pub fn parse_transfer(v: &Value, asked_kobo: i64) -> Result<TransferAccount> {
    let d = &v["data"];
    let b = &d["bank_account"];
    let number = b["account_number"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("korapay answered without an account number"))?;
    let bank = b["bank_name"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("korapay answered without a bank name"))?;
    let amount = json_amount_to_kobo(&d["amount_expected"]).unwrap_or(asked_kobo).max(asked_kobo);
    Ok(TransferAccount {
        bank_name: bank.to_string(),
        account_number: number.to_string(),
        account_name: b["account_name"].as_str().unwrap_or_default().to_string(),
        amount_kobo: amount,
        expires_at: b["expiry_date_in_utc"].as_str().map(str::to_string),
        expires_in_secs: None,
        gateway_ref: d["payment_reference"].as_str().map(str::to_string),
    })
}

/// Turn a charge-query answer into our type. Public so tests can feed it samples.
pub fn parse_verify(v: &Value) -> Result<VerifiedTransaction> {
    if v["status"] != true {
        return Err(gw(format!("korapay verify rejected: {}", v["message"])));
    }
    let d = &v["data"];
    let reference = d["reference"].as_str().ok_or_else(|| gw("verify answer has no reference"))?.to_string();
    Ok(VerifiedTransaction {
        id: d["payment_reference"].as_str().unwrap_or(&reference).to_string(),
        reference,
        status: d["status"].as_str().ok_or_else(|| gw("verify answer has no status"))?.to_string(),
        amount_kobo: json_amount_to_kobo(&d["amount"])?,
        currency: d["currency"].as_str().unwrap_or("NGN").to_string(),
        channel: d["payment_method"].as_str().map(str::to_string),
        fees_kobo: json_amount_to_kobo(&d["fee"]).unwrap_or(0),
        raw: v.clone(),
    })
}

#[async_trait]
impl Gateway for KorapayHttp {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction> {
        let o = self.open_payment(req.clone()).await?;
        Ok(InitializedTransaction { authorization_url: o.authorization_url, reference: req.reference.to_string() })
    }

    async fn open_payment(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        let secret = key(req.secret)?;
        let mut body = json!({
            "reference": req.reference,
            "amount": naira(req.amount_kobo),
            "currency": req.currency,
            "customer": { "email": req.email },
            "metadata": req.metadata,
        });
        if let Some(cb) = req.callback_url {
            body["redirect_url"] = cb.into();
        }
        let resp = self.client.post(format!("{}/merchant/api/v1/charges/initialize", self.base)).bearer_auth(&secret).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != true {
            return Err(gw(format!("korapay rejected the payment ({status}): {}", v["message"])));
        }
        let url = v["data"]["checkout_url"].as_str().ok_or_else(|| gw("korapay answered without a checkout_url"))?;
        Ok(OpenedPayment { authorization_url: url.to_string(), gateway_ref: None })
    }

    async fn open_transfer(&self, req: InitializeRequest<'_>) -> Result<TransferAccount> {
        let secret = key(req.secret)?;
        let body = json!({
            "reference": req.reference,
            "amount": naira(req.amount_kobo),
            "currency": req.currency,
            "customer": { "email": req.email },
            "narration": "Wi-Fi access",
            "merchant_bears_cost": false,
        });
        let resp =
            self.client.post(format!("{}/merchant/api/v1/charges/bank-transfer", self.base)).bearer_auth(&secret).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != true {
            return Err(gw(format!("korapay transfer rejected ({status}): {}", v["message"])));
        }
        parse_transfer(&v, req.amount_kobo)
    }

    async fn verify(&self, secret: &str, reference: &str) -> Result<VerifiedTransaction> {
        self.verify_with(secret, reference, &VerifyHint::default()).await
    }

    async fn verify_with(&self, secret: &str, reference: &str, _hint: &VerifyHint) -> Result<VerifiedTransaction> {
        let secret = key(secret)?;
        if reference.is_empty() || !reference.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
            return Err(gw("reference has odd characters"));
        }
        let resp = self.client.get(format!("{}/merchant/api/v1/charges/{}", self.base, reference)).bearer_auth(&secret).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("korapay verify failed ({status}): {}", v["message"])));
        }
        parse_verify(&v)
    }

    async fn check(&self, secret: &str) -> Result<String> {
        let secret = key(secret)?;
        let resp = self.client.get(format!("{}/merchant/api/v1/balances", self.base)).bearer_auth(&secret).send().await.map_err(gw)?;
        match resp.status().as_u16() {
            200..=299 => Ok("Korapay accepted the key".into()),
            401 | 403 => Err(gw("Korapay rejected the secret key")),
            c => Err(gw(format!("Korapay answered {c}; the key could not be confirmed (try a small test payment)"))),
        }
    }

    fn parse_webhook(&self, secret: &str, headers: &axum::http::HeaderMap, body: &[u8]) -> Result<WebhookAction> {
        let secret = key(secret)?;
        let sent = headers.get("x-korapay-signature").and_then(|v| v.to_str().ok()).unwrap_or("").trim().to_ascii_lowercase();
        // Hash the `data` object exactly as it arrived.
        #[derive(serde::Deserialize)]
        struct Raw<'a> {
            event: Option<String>,
            #[serde(borrow)]
            data: Option<&'a RawValue>,
        }
        let raw: Raw = serde_json::from_slice(body).map_err(|_| AppError::Unauthorised)?;
        let data = raw.data.ok_or(AppError::Unauthorised)?;
        if sent.is_empty() || !ct_eq(sent.as_bytes(), sign(&secret, data.get().as_bytes()).as_bytes()) {
            return Err(AppError::Unauthorised);
        }
        let d: Value = serde_json::from_str(data.get()).map_err(|_| AppError::BadRequest("webhook data is not valid".into()))?;
        let event = raw.event.unwrap_or_default();
        if event != "charge.success" || d["status"] != "success" {
            return Ok(WebhookAction::Ignore { event });
        }
        let reference = d["reference"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| AppError::BadRequest("event has no reference".into()))?;
        let amount = d["amount"].as_str().map(str::to_string).or_else(|| d["amount"].as_number().map(|n| n.to_string()));
        let currency = d["currency"].as_str().map(str::to_string);
        Ok(WebhookAction::Paid {
            reference: reference.to_string(),
            charge_id: d["payment_reference"].as_str().map(str::to_string),
            amount,
            currency,
            session_id: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    const CREDS: &str = r#"{"p":"korapay","secret_key":"sk_test_abc123"}"#;

    fn signed(body: &str) -> HeaderMap {
        let data = &body[body.find("\"data\":").unwrap() + 7..body.rfind('}').unwrap()];
        let mut h = HeaderMap::new();
        h.insert("x-korapay-signature", sign("sk_test_abc123", data.trim().as_bytes()).parse().unwrap());
        h
    }

    const PAID: &str = r#"{"event":"charge.success","data":{"reference":"ord_ABCDEFGH","status":"success","amount":500,"payment_reference":"KPY-1"}}"#;

    #[test]
    fn a_signed_notification_is_accepted() {
        let a = KorapayHttp::new().parse_webhook(CREDS, &signed(PAID), PAID.as_bytes()).unwrap();
        assert_eq!(
            a,
            WebhookAction::Paid {
                reference: "ord_ABCDEFGH".into(),
                charge_id: Some("KPY-1".into()),
                amount: Some("500".into()),
                currency: None,
                session_id: None
            }
        );
    }

    #[test]
    fn spacing_inside_data_is_hashed_as_received() {
        let body = r#"{ "event": "charge.success", "data": { "reference": "ord_ABCDEFGH", "status": "success",  "amount": 500 } }"#;
        let data = r#"{ "reference": "ord_ABCDEFGH", "status": "success",  "amount": 500 }"#;
        let mut h = HeaderMap::new();
        h.insert("x-korapay-signature", sign("sk_test_abc123", data.as_bytes()).parse().unwrap());
        assert!(matches!(KorapayHttp::new().parse_webhook(CREDS, &h, body.as_bytes()).unwrap(), WebhookAction::Paid { .. }));
    }

    #[test]
    fn forged_missing_or_tampered_is_unauthorised() {
        let g = KorapayHttp::new();
        let mut bad = HeaderMap::new();
        bad.insert("x-korapay-signature", "00".parse().unwrap());
        assert!(matches!(g.parse_webhook(CREDS, &bad, PAID.as_bytes()), Err(AppError::Unauthorised)));
        assert!(matches!(g.parse_webhook(CREDS, &HeaderMap::new(), PAID.as_bytes()), Err(AppError::Unauthorised)));
        let tampered = PAID.replace("500", "5");
        assert!(matches!(g.parse_webhook(CREDS, &signed(PAID), tampered.as_bytes()), Err(AppError::Unauthorised)));
        assert!(matches!(g.parse_webhook(CREDS, &signed(PAID), b"not json"), Err(AppError::Unauthorised)));
        // signed with the wrong key
        let other = r#"{"p":"korapay","secret_key":"sk_test_other"}"#;
        assert!(matches!(g.parse_webhook(other, &signed(PAID), PAID.as_bytes()), Err(AppError::Unauthorised)));
    }

    #[test]
    fn failed_and_other_events_are_ignored() {
        let body = r#"{"event":"charge.failed","data":{"reference":"ord_ABCDEFGH","status":"failed"}}"#;
        let a = KorapayHttp::new().parse_webhook(CREDS, &signed(body), body.as_bytes()).unwrap();
        assert_eq!(a, WebhookAction::Ignore { event: "charge.failed".into() });
    }

    #[test]
    fn the_transfer_answer_becomes_an_account_and_never_asks_for_less() {
        let v = json!({"status":true,"data":{"amount_expected":505,"payment_reference":"KPY-9","bank_account":{"account_name":"Kora/Wi-Fi","account_number":"1234567890","bank_name":"Wema Bank","expiry_date_in_utc":"2026-12-07T10:00:00Z"}}});
        let t = parse_transfer(&v, 50_000).unwrap();
        assert_eq!((t.account_number.as_str(), t.bank_name.as_str(), t.amount_kobo), ("1234567890", "Wema Bank", 50_500));
        assert_eq!(t.gateway_ref.as_deref(), Some("KPY-9"));
        let low = json!({"status":true,"data":{"amount_expected":100,"bank_account":{"account_number":"1","bank_name":"B"}}});
        assert_eq!(parse_transfer(&low, 50_000).unwrap().amount_kobo, 50_000);
        assert!(parse_transfer(&json!({"status":true,"data":{}}), 1).is_err());
    }

    #[test]
    fn verify_answers_fail_closed() {
        let ok = json!({"status":true,"data":{"reference":"ord_X","status":"success","amount":500,"currency":"NGN","fee":7.5}});
        let t = parse_verify(&ok).unwrap();
        assert_eq!((t.status.as_str(), t.amount_kobo, t.fees_kobo), ("success", 50_000, 750));
        assert!(parse_verify(&json!({"status":false,"message":"no"})).is_err());
        assert!(parse_verify(&json!({"status":true,"data":{"reference":"r"}})).is_err());
    }
}
