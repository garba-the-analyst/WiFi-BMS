//! Flutterwave (Standard / hosted checkout, API v3).
//!
//! Credentials (JSON, stored encrypted): `{"p":"flutterwave","secret_key":"FLWSECK-...","secret_hash":"..."}`
//! * `secret_key`  the API secret key (test keys start `FLWSECK_TEST`). Test and live use the same host; the key decides.
//! * `secret_hash` any long random value YOU choose; paste the same value into Flutterwave's dashboard
//!   (Settings, Webhooks, "Secret hash"). Flutterwave sends it back in the `verif-hash` header.
//!
//! Flow
//! * Open:    `POST /v3/payments` with `tx_ref` = our order reference. Answer carries `data.link`.
//! * Notify:  `charge.completed` with `data.status = "successful"`, authenticated by the `verif-hash` header.
//! * Verify:  `GET /v3/transactions/{id}/verify` (id taken from the notification), or when we have no id,
//!   `GET /v3/transactions/verify_by_reference?tx_ref=...`. We compare `tx_ref`, status, currency and
//!   `amount` (the price we asked for; `charged_amount` may include fees the customer bore) in `fulfil.rs`.
//! * Refund:  `POST /v3/transactions/{id}/refund` with `amount`.
//!
//! Written from Flutterwave's published documentation (developer.flutterwave.com). The verify-by-reference
//! and refund paths could not be re-read from the docs while this was written: they fail CLOSED (an
//! unexpected answer is an error, never a fulfilment). Run the sandbox checklist in docs/payments.md before going live.

use async_trait::async_trait;
use serde_json::{json, Value};

use super::{creds_fields, ct_eq, json_amount_to_kobo, kobo_to_decimal};
use crate::error::{AppError, Result};
use crate::paystack::{
    gw, Gateway, InitializeRequest, InitializedTransaction, OpenedPayment, RefundResult, TransferAccount, VerifiedTransaction, VerifyHint, WebhookAction,
};

pub struct FlutterwaveHttp {
    client: reqwest::Client,
    base: String,
}

impl FlutterwaveHttp {
    pub fn new() -> Self {
        Self::with_base("https://api.flutterwave.com/v3")
    }
    pub fn with_base(base: &str) -> Self {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().expect("HTTP client builds");
        FlutterwaveHttp { client, base: base.trim_end_matches('/').to_string() }
    }
}

impl Default for FlutterwaveHttp {
    fn default() -> Self {
        Self::new()
    }
}

fn keys(creds: &str) -> Result<(String, String)> {
    let v = creds_fields(creds, "flutterwave", &["secret_key", "secret_hash"])?;
    Ok((v["secret_key"].as_str().unwrap_or_default().trim().to_string(), v["secret_hash"].as_str().unwrap_or_default().trim().to_string()))
}

/// Flutterwave ids arrive as numbers; keep them as text.
fn id_text(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// Turn a verify answer into our type. Public so tests can feed it samples.
pub fn parse_verify(v: &Value) -> Result<VerifiedTransaction> {
    if v["status"] != "success" {
        return Err(gw(format!("flutterwave verify rejected: {}", v["message"])));
    }
    let d = &v["data"];
    let status = match d["status"].as_str().ok_or_else(|| gw("verify answer has no status"))? {
        "successful" => "success".to_string(),
        other => other.to_string(),
    };
    Ok(VerifiedTransaction {
        id: id_text(&d["id"]).ok_or_else(|| gw("verify answer has no transaction id"))?,
        reference: d["tx_ref"].as_str().ok_or_else(|| gw("verify answer has no tx_ref"))?.to_string(),
        status,
        amount_kobo: json_amount_to_kobo(&d["amount"])?,
        currency: d["currency"].as_str().ok_or_else(|| gw("verify answer has no currency"))?.to_string(),
        channel: d["payment_type"].as_str().map(str::to_string),
        fees_kobo: json_amount_to_kobo(&d["app_fee"]).unwrap_or(0),
        raw: v.clone(),
    })
}

/// Read Flutterwave's bank-transfer charge answer (`meta.authorization`). Public so tests can feed it samples.
pub fn parse_transfer(v: &Value, asked_kobo: i64) -> Result<TransferAccount> {
    let a = &v["meta"]["authorization"];
    let number = a["transfer_account"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("flutterwave answered without an account number"))?;
    let bank = a["transfer_bank"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| gw("flutterwave answered without a bank name"))?;
    // The amount to send is the provider's figure when it gives one, but never less than the price: an
    // account that expects a smaller amount would let a short payment look right on screen.
    let amount = json_amount_to_kobo(&a["transfer_amount"]).unwrap_or(asked_kobo);
    if amount < asked_kobo {
        return Err(gw("flutterwave asked for less than the price; refusing to show that account"));
    }
    let exp = a["account_expiration"].as_str().filter(|s| !s.is_empty() && *s != "N/A").map(str::to_string);
    Ok(TransferAccount {
        bank_name: bank.to_string(),
        account_number: number.to_string(),
        account_name: String::new(),
        amount_kobo: amount,
        expires_at: exp,
        expires_in_secs: Some(3600),
        gateway_ref: None,
    })
}

#[async_trait]
impl Gateway for FlutterwaveHttp {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction> {
        let o = self.open_payment(req.clone()).await?;
        Ok(InitializedTransaction { authorization_url: o.authorization_url, reference: req.reference.to_string() })
    }

    async fn open_payment(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        let (secret_key, _) = keys(req.secret)?;
        let mut body = json!({
            "tx_ref": req.reference,
            "amount": kobo_to_decimal(req.amount_kobo),
            "currency": req.currency,
            "customer": { "email": req.email },
            "meta": req.metadata,
        });
        if let Some(cb) = req.callback_url {
            body["redirect_url"] = cb.into();
        }
        let resp = self.client.post(format!("{}/payments", self.base)).bearer_auth(&secret_key).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != "success" {
            return Err(gw(format!("flutterwave rejected the payment ({status}): {}", v["message"])));
        }
        let link = v["data"]["link"].as_str().ok_or_else(|| gw("flutterwave answered without a payment link"))?;
        Ok(OpenedPayment { authorization_url: link.to_string(), gateway_ref: None })
    }

    async fn open_transfer(&self, req: InitializeRequest<'_>) -> Result<TransferAccount> {
        let (secret_key, _) = keys(req.secret)?;
        let body = json!({
            "tx_ref": req.reference,
            "amount": kobo_to_decimal(req.amount_kobo),
            "currency": req.currency,
            "email": req.email,
            "meta": req.metadata,
            "bank_transfer_options": { "expires": 3600 },
        });
        let resp = self.client.post(format!("{}/charges?type=bank_transfer", self.base)).bearer_auth(&secret_key).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != "success" {
            return Err(gw(format!("flutterwave transfer rejected ({status}): {}", v["message"])));
        }
        parse_transfer(&v, req.amount_kobo)
    }

    async fn check(&self, secret: &str) -> Result<String> {
        let (secret_key, _) = keys(secret)?;
        let resp = self.client.get(format!("{}/banks/NG", self.base)).bearer_auth(&secret_key).send().await.map_err(gw)?;
        match resp.status().as_u16() {
            200..=299 => Ok("Flutterwave accepted the key".into()),
            401 | 403 => Err(gw("Flutterwave rejected the secret key")),
            c => Err(gw(format!("Flutterwave answered {c}"))),
        }
    }

    async fn verify(&self, secret: &str, reference: &str) -> Result<VerifiedTransaction> {
        self.verify_with(secret, reference, &VerifyHint::default()).await
    }

    async fn verify_with(&self, secret: &str, reference: &str, hint: &VerifyHint) -> Result<VerifiedTransaction> {
        let (secret_key, _) = keys(secret)?;
        // The notification's id is the most direct way; without it, ask by our own reference.
        let req = match hint.charge_id.as_deref().filter(|c| c.bytes().all(|b| b.is_ascii_digit()) && !c.is_empty()) {
            Some(id) => self.client.get(format!("{}/transactions/{}/verify", self.base, id)),
            None => self.client.get(format!("{}/transactions/verify_by_reference", self.base)).query(&[("tx_ref", reference)]),
        };
        let resp = req.bearer_auth(&secret_key).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() {
            return Err(gw(format!("flutterwave verify failed ({status}): {}", v["message"])));
        }
        parse_verify(&v)
    }

    async fn refund(&self, secret: &str, transaction_id: &str, amount_kobo: i64, _note: &str) -> Result<RefundResult> {
        let (secret_key, _) = keys(secret)?;
        if transaction_id.is_empty() || !transaction_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(gw("flutterwave refunds need the numeric transaction id"));
        }
        let body = json!({ "amount": kobo_to_decimal(amount_kobo) });
        let resp =
            self.client.post(format!("{}/transactions/{}/refund", self.base, transaction_id)).bearer_auth(&secret_key).json(&body).send().await.map_err(gw)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(gw)?;
        if !status.is_success() || v["status"] != "success" {
            return Err(gw(format!("flutterwave refund rejected ({status}): {}", v["message"])));
        }
        Ok(RefundResult {
            provider_ref: id_text(&v["data"]["id"]).unwrap_or_else(|| transaction_id.to_string()),
            status: v["data"]["status"].as_str().unwrap_or("pending").to_string(),
        })
    }

    fn parse_webhook(&self, secret: &str, headers: &axum::http::HeaderMap, body: &[u8]) -> Result<WebhookAction> {
        let (_, secret_hash) = keys(secret)?;
        let sent = headers.get("verif-hash").and_then(|v| v.to_str().ok()).unwrap_or("").trim();
        if sent.is_empty() || !ct_eq(sent.as_bytes(), secret_hash.as_bytes()) {
            return Err(AppError::Unauthorised);
        }
        let v: Value = serde_json::from_slice(body).map_err(|_| AppError::BadRequest("webhook body is not valid".into()))?;
        let event = v["event"].as_str().unwrap_or("").to_string();
        let d = &v["data"];
        if event != "charge.completed" || d["status"] != "successful" {
            return Ok(WebhookAction::Ignore { event });
        }
        let reference = d["tx_ref"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| AppError::BadRequest("event has no tx_ref".into()))?;
        let amount = d["amount"].as_str().map(str::to_string).or_else(|| d["amount"].as_number().map(|n| n.to_string()));
        let currency = d["currency"].as_str().map(str::to_string);
        Ok(WebhookAction::Paid { reference: reference.to_string(), charge_id: id_text(&d["id"]), amount, currency, session_id: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    const CREDS: &str = r#"{"p":"flutterwave","secret_key":"FLWSECK_TEST-abc","secret_hash":"my-long-random-hash"}"#;

    fn headers(hash: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("verif-hash", hash.parse().unwrap());
        h
    }

    const PAID: &str = r#"{"event":"charge.completed","data":{"id":1163068,"tx_ref":"ord_A","status":"successful","amount":500,"currency":"NGN"}}"#;

    #[test]
    fn a_notification_with_the_right_hash_is_accepted() {
        let g = FlutterwaveHttp::new();
        let a = g.parse_webhook(CREDS, &headers("my-long-random-hash"), PAID.as_bytes()).unwrap();
        assert_eq!(
            a,
            WebhookAction::Paid {
                reference: "ord_A".into(),
                charge_id: Some("1163068".into()),
                amount: Some("500".into()),
                currency: Some("NGN".into()),
                session_id: None
            }
        );
    }

    #[test]
    fn wrong_missing_or_empty_hash_is_unauthorised() {
        let g = FlutterwaveHttp::new();
        for h in [headers("nope"), HeaderMap::new(), headers("")] {
            assert!(matches!(g.parse_webhook(CREDS, &h, PAID.as_bytes()), Err(AppError::Unauthorised)));
        }
    }

    #[test]
    fn failed_charges_and_other_events_are_ignored_not_fulfilled() {
        let g = FlutterwaveHttp::new();
        let failed = br#"{"event":"charge.completed","data":{"id":1,"tx_ref":"ord_A","status":"failed"}}"#;
        assert!(matches!(g.parse_webhook(CREDS, &headers("my-long-random-hash"), failed), Ok(WebhookAction::Ignore { .. })));
        let transfer = br#"{"event":"transfer.completed","data":{"status":"successful"}}"#;
        assert!(matches!(g.parse_webhook(CREDS, &headers("my-long-random-hash"), transfer), Ok(WebhookAction::Ignore { .. })));
    }

    #[test]
    fn verify_answer_maps_to_exact_kobo() {
        let v = json!({"status":"success","data":{"id":1163068,"tx_ref":"ord_A","status":"successful","amount":500.5,"currency":"NGN","payment_type":"card","app_fee":7.5}});
        let t = parse_verify(&v).unwrap();
        assert_eq!((t.id.as_str(), t.reference.as_str(), t.status.as_str()), ("1163068", "ord_A", "success"));
        assert_eq!((t.amount_kobo, t.fees_kobo, t.currency.as_str()), (50_050, 750, "NGN"));
        assert_eq!(t.channel.as_deref(), Some("card"));
    }

    #[test]
    fn a_failed_or_malformed_verify_answer_never_looks_like_success() {
        let failed = json!({"status":"success","data":{"id":1,"tx_ref":"r","status":"failed","amount":1,"currency":"NGN"}});
        assert_eq!(parse_verify(&failed).unwrap().status, "failed");
        assert!(parse_verify(&json!({"status":"error","message":"No transaction was found"})).is_err());
        assert!(parse_verify(&json!({"status":"success","data":{"status":"successful"}})).is_err());
    }

    #[test]
    fn credentials_need_both_fields() {
        assert!(keys(r#"{"p":"flutterwave","secret_key":"k"}"#).is_err());
        assert!(keys(CREDS).is_ok());
    }

    #[test]
    fn the_transfer_answer_becomes_an_account_and_never_shows_a_smaller_amount() {
        let v = json!({"status":"success","meta":{"authorization":{"transfer_account":"7824822527","transfer_bank":"Sterling bank","transfer_amount":500,"account_expiration":"N/A","mode":"banktransfer"}}});
        let t = parse_transfer(&v, 50_000).unwrap();
        assert_eq!((t.account_number.as_str(), t.bank_name.as_str(), t.amount_kobo, t.expires_at.clone()), ("7824822527", "Sterling bank", 50_000, None));
        let fee = json!({"status":"success","meta":{"authorization":{"transfer_account":"1","transfer_bank":"B","transfer_amount":507.5}}});
        assert_eq!(parse_transfer(&fee, 50_000).unwrap().amount_kobo, 50_750);
        let low = json!({"status":"success","meta":{"authorization":{"transfer_account":"1","transfer_bank":"B","transfer_amount":5}}});
        assert!(parse_transfer(&low, 50_000).is_err(), "an account that expects less than the price is refused");
        assert!(parse_transfer(&json!({"status":"success","meta":{}}), 1).is_err());
    }
}
