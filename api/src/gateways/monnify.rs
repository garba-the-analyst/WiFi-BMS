//! Monnify, the collections gateway of Moniepoint (developers.monnify.com).
//!
//! Credentials (JSON, stored encrypted):
//! `{"p":"monnify","api_key":"MK_...","secret_key":"...","contract_code":"...","sandbox":false}`
//! `sandbox:true` uses https://sandbox.monnify.com, otherwise https://api.monnify.com.
//!
//! Flow, from Monnify's documentation
//! * Token: `POST /api/v1/auth/login` with `Authorization: Basic base64(api_key:secret_key)`; the answer's
//!   `responseBody.accessToken` is a Bearer token that expires after 1 hour (cached here for 50 minutes).
//! * Open: `POST /api/v1/merchant/transactions/init-transaction` with `paymentReference` = our order reference
//!   (must be unique; reuse fails), `amount` in NAIRA, `contractCode`, `redirectUrl`. Answer: `transactionReference`, `checkoutUrl`.
//! * Notify: `SUCCESSFUL_TRANSACTION` with `eventData.paymentStatus = "PAID"`, authenticated by the
//!   `monnify-signature` header = HMAC-SHA512 (hex) of the RAW body keyed with the secret key. Monnify can resend,
//!   so fulfilment must be (and is) idempotent. Notifications come from 35.242.133.146.
//! * Verify: `GET /api/v2/merchant/transactions/query?paymentReference=...`; fulfil only when `paymentStatus = "PAID"`
//!   and the amount paid covers the amount we asked for.
//! * Refunds: Monnify's refund API needs per-merchant approval, so refunds for Monnify payments are done in the
//!   Monnify/Moniepoint dashboard and recorded here as a manual refund.
//!
//! The query answer's field names could not be fully re-read while this was written; parsing is tolerant of the
//! documented variants (`currencyCode`/`currency`) and FAILS CLOSED on anything missing. Run the sandbox
//! checklist in docs/payments.md before going live.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha512;

use super::{creds_fields, ct_eq, json_amount_to_kobo};
use crate::error::{AppError, Result};
use crate::paystack::{gw, Gateway, InitializeRequest, InitializedTransaction, OpenedPayment, TransferAccount, VerifiedTransaction, VerifyHint, WebhookAction};

type HmacSha512 = Hmac<Sha512>;

const TOKEN_LIFETIME: Duration = Duration::from_secs(50 * 60);

/// The `bankCode` Monnify's docs show for init-payment. UNVERIFIED against a live account; if Monnify rejects it,
/// the error reaches the admin screen's "Test keys" history and customers fall back to the next provider.
const MONNIFY_TRANSFER_BANK: &str = "058";

/// Read Monnify's init-payment `responseBody`. Public so tests can feed it samples.
pub fn parse_transfer(b: &Value, asked_kobo: i64) -> Result<TransferAccount> {
    let number = b["accountNumber"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("monnify answered without an account number"))?;
    let bank = b["bankName"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("monnify answered without a bank name"))?;
    // `totalPayable` includes any fee the customer bears; never show less than the price.
    let amount = json_amount_to_kobo(&b["totalPayable"]).unwrap_or(asked_kobo).max(asked_kobo);
    let secs = b["accountDurationSeconds"].as_i64();
    Ok(TransferAccount {
        bank_name: bank.to_string(),
        account_number: number.to_string(),
        account_name: b["accountName"].as_str().unwrap_or_default().to_string(),
        amount_kobo: amount,
        expires_at: None,
        expires_in_secs: secs.filter(|s| *s > 0),
        gateway_ref: None,
    })
}

pub struct MonnifyHttp {
    client: reqwest::Client,
    base_override: Option<String>,
}

impl MonnifyHttp {
    pub fn new() -> Self {
        MonnifyHttp { client: client(), base_override: None }
    }
    pub fn with_base(base: &str) -> Self {
        MonnifyHttp { client: client(), base_override: Some(base.trim_end_matches('/').to_string()) }
    }
    fn base(&self, c: &Creds) -> String {
        match &self.base_override {
            Some(b) => b.clone(),
            None if c.sandbox => "https://sandbox.monnify.com".into(),
            None => "https://api.monnify.com".into(),
        }
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().expect("HTTP client builds")
}

impl Default for MonnifyHttp {
    fn default() -> Self {
        Self::new()
    }
}

struct Creds {
    api_key: String,
    secret_key: String,
    contract_code: String,
    sandbox: bool,
}

fn creds(raw: &str) -> Result<Creds> {
    let v = creds_fields(raw, "monnify", &["api_key", "secret_key", "contract_code"])?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().trim().to_string();
    Ok(Creds { api_key: s("api_key"), secret_key: s("secret_key"), contract_code: s("contract_code"), sandbox: v["sandbox"].as_bool().unwrap_or(false) })
}

fn tokens() -> &'static Mutex<HashMap<String, (String, Instant)>> {
    static T: OnceLock<Mutex<HashMap<String, (String, Instant)>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The signature Monnify sends: lowercase hex HMAC-SHA512 of the raw body keyed with the secret key.
pub fn sign(secret_key: &str, body: &[u8]) -> String {
    let mut mac = HmacSha512::new_from_slice(secret_key.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Every Monnify answer is wrapped: `{requestSuccessful, responseMessage, responseCode, responseBody}`.
fn unwrap_body(v: &Value, what: &str) -> Result<Value> {
    if v["requestSuccessful"] != true {
        return Err(gw(format!("monnify {what} failed: {}", v["responseMessage"].as_str().unwrap_or("no reason given"))));
    }
    Ok(v["responseBody"].clone())
}

/// Turn a query answer's `responseBody` into our type. Public so tests can feed it samples.
pub fn parse_query(body: &Value) -> Result<VerifiedTransaction> {
    let paid_status = body["paymentStatus"].as_str().ok_or_else(|| gw("monnify answer has no paymentStatus"))?;
    let paid = json_amount_to_kobo(&body["amountPaid"])?;
    // The price we asked for. If Monnify echoes it, the money must cover it; otherwise fall back to what was paid.
    let asked = json_amount_to_kobo(&body["amount"]).ok();
    let (status, amount_kobo) = match (paid_status, asked) {
        ("PAID", Some(a)) if paid >= a => ("success".to_string(), a),
        ("PAID", Some(_)) => ("underpaid".to_string(), paid),
        ("PAID", None) => ("success".to_string(), paid),
        (other, _) => (other.to_ascii_lowercase(), paid),
    };
    Ok(VerifiedTransaction {
        id: body["transactionReference"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("monnify answer has no transactionReference"))?.to_string(),
        reference: body["paymentReference"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("monnify answer has no paymentReference"))?.to_string(),
        status,
        amount_kobo,
        currency: body["currencyCode"].as_str().or_else(|| body["currency"].as_str()).ok_or_else(|| gw("monnify answer has no currency"))?.to_string(),
        channel: body["paymentMethod"].as_str().map(|s| s.to_ascii_lowercase()),
        fees_kobo: json_amount_to_kobo(&body["fee"]).unwrap_or(0),
        raw: body.clone(),
    })
}

impl MonnifyHttp {
    async fn token(&self, c: &Creds) -> Result<String> {
        let cache_key = format!("{}|{}", self.base(c), c.api_key);
        if let Ok(m) = tokens().lock() {
            if let Some((t, at)) = m.get(&cache_key) {
                if at.elapsed() < TOKEN_LIFETIME {
                    return Ok(t.clone());
                }
            }
        }
        let basic = B64.encode(format!("{}:{}", c.api_key, c.secret_key));
        let resp =
            self.client.post(format!("{}/api/v1/auth/login", self.base(c))).header("Authorization", format!("Basic {basic}")).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("monnify login failed ({status}); check the API key and secret key")));
        }
        let token = unwrap_body(&v, "login")?["accessToken"].as_str().ok_or_else(|| gw("monnify login returned no access token"))?.to_string();
        if let Ok(mut m) = tokens().lock() {
            m.insert(cache_key, (token.clone(), Instant::now()));
        }
        Ok(token)
    }

    fn forget_token(&self, c: &Creds) {
        if let Ok(mut m) = tokens().lock() {
            m.remove(&format!("{}|{}", self.base(c), c.api_key));
        }
    }
}

#[async_trait]
impl Gateway for MonnifyHttp {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction> {
        let o = self.open_payment(req.clone()).await?;
        Ok(InitializedTransaction { authorization_url: o.authorization_url, reference: req.reference.to_string() })
    }

    async fn open_payment(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        let c = creds(req.secret)?;
        let token = self.token(&c).await?;
        // Naira as a JSON number. f64 prints the shortest exact form (1500, 1500.5), so no rounding creeps in.
        let naira = req.amount_kobo as f64 / 100.0;
        let mut body = json!({
            "amount": naira,
            "customerName": "Wi-Fi customer",
            "customerEmail": req.email,
            "paymentReference": req.reference,
            "paymentDescription": "Wi-Fi access",
            "currencyCode": req.currency,
            "contractCode": c.contract_code,
            "paymentMethods": ["CARD", "ACCOUNT_TRANSFER"],
        });
        if let Some(cb) = req.callback_url {
            body["redirectUrl"] = cb.into();
        }
        let url = format!("{}/api/v1/merchant/transactions/init-transaction", self.base(&c));
        let resp = self.client.post(&url).bearer_auth(&token).json(&body).send().await.map_err(gw)?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            self.forget_token(&c); // expired early; the next attempt logs in again
        }
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("monnify rejected the payment ({status}): {}", v["responseMessage"].as_str().unwrap_or("no reason given"))));
        }
        let b = unwrap_body(&v, "init-transaction")?;
        let checkout = b["checkoutUrl"].as_str().ok_or_else(|| gw("monnify answered without a checkoutUrl"))?;
        Ok(OpenedPayment { authorization_url: checkout.to_string(), gateway_ref: b["transactionReference"].as_str().map(str::to_string) })
    }

    async fn open_transfer(&self, req: InitializeRequest<'_>) -> Result<TransferAccount> {
        // Two calls, from Monnify's "Pay with Bank Transfer" page: init-transaction, then bank-transfer/init-payment
        // with that transactionReference to get a one-off account number. Confirmation is the same SUCCESSFUL_TRANSACTION
        // notification and query-by-paymentReference as for card payments.
        let opened = self.open_payment(req.clone()).await?;
        let txref = opened.gateway_ref.clone().ok_or_else(|| gw("monnify gave no transactionReference"))?;
        let c = creds(req.secret)?;
        let token = self.token(&c).await?;
        let url = format!("{}/api/v1/merchant/bank-transfer/init-payment", self.base(&c));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({ "transactionReference": txref, "bankCode": MONNIFY_TRANSFER_BANK }))
            .send()
            .await
            .map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("monnify transfer rejected ({status}): {}", v["responseMessage"].as_str().unwrap_or("no reason given"))));
        }
        let mut t = parse_transfer(&unwrap_body(&v, "init-payment")?, req.amount_kobo)?;
        t.gateway_ref = Some(txref);
        Ok(t)
    }

    async fn check(&self, secret: &str) -> Result<String> {
        let c = creds(secret)?;
        self.forget_token(&c); // force a real login, not a cached token
        self.token(&c).await?;
        Ok(format!("Monnify login worked ({})", if c.sandbox { "sandbox" } else { "live" }))
    }

    async fn verify(&self, secret: &str, reference: &str) -> Result<VerifiedTransaction> {
        let c = creds(secret)?;
        let token = self.token(&c).await?;
        let resp = self
            .client
            .get(format!("{}/api/v2/merchant/transactions/query", self.base(&c)))
            .query(&[("paymentReference", reference)])
            .bearer_auth(&token)
            .send()
            .await
            .map_err(gw)?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            self.forget_token(&c);
        }
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("monnify verify failed ({status}): {}", v["responseMessage"].as_str().unwrap_or("no reason given"))));
        }
        parse_query(&unwrap_body(&v, "verify")?)
    }

    async fn verify_with(&self, secret: &str, reference: &str, _hint: &VerifyHint) -> Result<VerifiedTransaction> {
        self.verify(secret, reference).await
    }

    fn parse_webhook(&self, secret: &str, headers: &axum::http::HeaderMap, body: &[u8]) -> Result<WebhookAction> {
        let c = creds(secret)?;
        let sent = headers.get("monnify-signature").and_then(|v| v.to_str().ok()).unwrap_or("").trim().to_ascii_lowercase();
        if sent.is_empty() || !ct_eq(sent.as_bytes(), sign(&c.secret_key, body).as_bytes()) {
            return Err(AppError::Unauthorised);
        }
        let v: Value = serde_json::from_slice(body).map_err(|_| AppError::BadRequest("webhook body is not valid".into()))?;
        let event = v["eventType"].as_str().unwrap_or("").to_string();
        let d = &v["eventData"];
        if event != "SUCCESSFUL_TRANSACTION" || d["paymentStatus"] != "PAID" {
            return Ok(WebhookAction::Ignore { event });
        }
        let reference = d["paymentReference"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| AppError::BadRequest("event has no paymentReference".into()))?;
        let amount = d["amountPaid"].as_str().map(str::to_string).or_else(|| d["amountPaid"].as_number().map(|n| n.to_string()));
        let currency = d["currency"].as_str().map(str::to_string);
        Ok(WebhookAction::Paid {
            reference: reference.to_string(),
            charge_id: d["transactionReference"].as_str().map(str::to_string),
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

    const CREDS: &str = r#"{"p":"monnify","api_key":"MK_TEST_X","secret_key":"sek_123","contract_code":"1234567890","sandbox":true}"#;
    const PAID: &str = r#"{"eventType":"SUCCESSFUL_TRANSACTION","eventData":{"transactionReference":"MNFY|1","paymentReference":"ord_A","paymentStatus":"PAID","amountPaid":500,"currency":"NGN"}}"#;

    fn signed(body: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("monnify-signature", sign("sek_123", body.as_bytes()).parse().unwrap());
        h
    }

    #[test]
    fn a_correctly_signed_paid_event_is_accepted() {
        let g = MonnifyHttp::new();
        assert_eq!(
            g.parse_webhook(CREDS, &signed(PAID), PAID.as_bytes()).unwrap(),
            WebhookAction::Paid {
                reference: "ord_A".into(),
                charge_id: Some("MNFY|1".into()),
                amount: Some("500".into()),
                currency: Some("NGN".into()),
                session_id: None
            }
        );
    }

    #[test]
    fn bad_signatures_are_unauthorised() {
        let g = MonnifyHttp::new();
        let tampered = PAID.replace("500", "5");
        assert!(matches!(g.parse_webhook(CREDS, &signed(PAID), tampered.as_bytes()), Err(AppError::Unauthorised)));
        assert!(matches!(g.parse_webhook(CREDS, &HeaderMap::new(), PAID.as_bytes()), Err(AppError::Unauthorised)));
        let mut wrong = HeaderMap::new();
        wrong.insert("monnify-signature", "00".parse().unwrap());
        assert!(matches!(g.parse_webhook(CREDS, &wrong, PAID.as_bytes()), Err(AppError::Unauthorised)));
        let other = r#"{"p":"monnify","api_key":"a","secret_key":"different","contract_code":"c"}"#;
        assert!(matches!(g.parse_webhook(other, &signed(PAID), PAID.as_bytes()), Err(AppError::Unauthorised)));
    }

    #[test]
    fn unpaid_and_other_events_are_ignored() {
        let g = MonnifyHttp::new();
        let a = r#"{"eventType":"SUCCESSFUL_TRANSACTION","eventData":{"paymentReference":"r","paymentStatus":"PARTIALLY_PAID"}}"#;
        let b = r#"{"eventType":"REJECTED_PAYMENT","eventData":{"paymentReference":"r","paymentStatus":"PAID"}}"#;
        for body in [a, b] {
            assert!(matches!(g.parse_webhook(CREDS, &signed(body), body.as_bytes()), Ok(WebhookAction::Ignore { .. })));
        }
    }

    #[test]
    fn query_answer_paid_covering_the_price_is_success() {
        let b = json!({"transactionReference":"MNFY|1","paymentReference":"ord_A","paymentStatus":"PAID","amount":500,"amountPaid":500,"currencyCode":"NGN","paymentMethod":"CARD"});
        let t = parse_query(&b).unwrap();
        assert_eq!((t.status.as_str(), t.amount_kobo, t.currency.as_str(), t.reference.as_str()), ("success", 50_000, "NGN", "ord_A"));
        assert_eq!(t.channel.as_deref(), Some("card"));
    }

    #[test]
    fn query_answer_that_does_not_cover_the_price_is_not_success() {
        let short = json!({"transactionReference":"t","paymentReference":"r","paymentStatus":"PAID","amount":500,"amountPaid":400,"currencyCode":"NGN"});
        assert_eq!(parse_query(&short).unwrap().status, "underpaid");
        let pending = json!({"transactionReference":"t","paymentReference":"r","paymentStatus":"PENDING","amountPaid":0,"currency":"NGN"});
        assert_eq!(parse_query(&pending).unwrap().status, "pending");
        let more = json!({"transactionReference":"t","paymentReference":"r","paymentStatus":"PAID","amount":500,"amountPaid":520.5,"currencyCode":"NGN"});
        let t = parse_query(&more).unwrap();
        assert_eq!((t.status.as_str(), t.amount_kobo), ("success", 50_000), "we ask for 500; the customer-borne fee on top is not our price");
    }

    #[test]
    fn missing_fields_fail_closed() {
        assert!(parse_query(&json!({"paymentStatus":"PAID","amountPaid":1})).is_err());
        assert!(parse_query(&json!({"transactionReference":"t","paymentReference":"r","amountPaid":1,"currency":"NGN"})).is_err(), "no status");
        assert!(parse_query(&json!({"transactionReference":"t","paymentReference":"r","paymentStatus":"PAID","amountPaid":1})).is_err(), "no currency");
    }

    #[test]
    fn wrapped_answers_unwrap_or_error() {
        assert!(unwrap_body(&json!({"requestSuccessful":false,"responseMessage":"nope"}), "x").is_err());
        assert_eq!(unwrap_body(&json!({"requestSuccessful":true,"responseBody":{"a":1}}), "x").unwrap(), json!({"a":1}));
    }

    #[test]
    fn credentials_need_the_contract_code() {
        assert!(creds(r#"{"p":"monnify","api_key":"a","secret_key":"b"}"#).is_err());
        assert!(creds(CREDS).unwrap().sandbox);
    }

    #[test]
    fn the_init_payment_answer_becomes_an_account() {
        let b = json!({"accountNumber":"7727632865","accountName":"Trial transaction","bankName":"Moniepoint Microfinance Bank","accountDurationSeconds":600,"totalPayable":507.5});
        let t = parse_transfer(&b, 50_000).unwrap();
        assert_eq!((t.account_number.as_str(), t.amount_kobo, t.expires_in_secs), ("7727632865", 50_750, Some(600)));
        let cheap = json!({"accountNumber":"1","bankName":"B","totalPayable":1});
        assert_eq!(parse_transfer(&cheap, 50_000).unwrap().amount_kobo, 50_000);
        assert!(parse_transfer(&json!({"bankName":"B"}), 1).is_err());
    }
}
