//! Several payment providers with fall-back, against a REAL PostgreSQL database and the real
//! HTTP router, with scripted provider doubles. Webhook signatures are checked by the REAL
//! Bachs code, so a forged or replayed notification is rejected exactly as in production.
//!
//! Needs `DATABASE_URL` and `ADMIN_DATABASE_URL` (see `run_integration.sh`); without them each
//! test prints a notice and passes.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use platform_api::error::{AppError, Result};
use platform_api::gateways::{bachs, now_unix, provider_of, MultiGateway};
use platform_api::http::router;
use platform_api::paystack::{
    sign, Gateway, InitializeRequest, InitializedTransaction, OpenedPayment, RefundResult, TransferAccount, VerifiedTransaction, VerifyHint, WebhookAction,
};
use platform_api::secrets::MasterKey;
use platform_api::{AppState, Config};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const MASTER: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const PAYSTACK_KEY: &str = "sk_test_multi";
const WH_SECRET: &str = "whsec_test_123";
const BACHS_CREDS: &str = r#"{"p":"bachs","api_key":"sk_sandbox_t","webhook_secret":"whsec_test_123"}"#;

/// Scripted providers. Signature checking is delegated to the real implementation.
#[derive(Default)]
struct Fake {
    down: Mutex<HashSet<String>>,
    answers: Mutex<HashMap<String, VerifiedTransaction>>,
    refunds: Mutex<Vec<(String, String, i64)>>,
    seen_hints: Mutex<Vec<VerifyHint>>,
    real: MultiGateway,
}

impl Fake {
    fn take_down(&self, provider: &str) {
        self.down.lock().unwrap().insert(provider.to_string());
    }
    fn will_confirm(&self, reference: &str, amount_kobo: i64) {
        self.answers.lock().unwrap().insert(
            reference.to_string(),
            VerifiedTransaction {
                id: format!("ch_{}", Uuid::new_v4().simple()),
                reference: reference.to_string(),
                status: "success".into(),
                amount_kobo,
                currency: "NGN".into(),
                channel: Some("bank_transfer".into()),
                fees_kobo: 0,
                raw: json!({ "fake": true }),
            },
        );
    }
}

#[async_trait]
impl Gateway for Fake {
    async fn initialize(&self, req: InitializeRequest<'_>) -> Result<InitializedTransaction> {
        let p = provider_of(req.secret);
        if self.down.lock().unwrap().contains(&p) {
            return Err(AppError::Gateway(format!("{p} is down")));
        }
        Ok(InitializedTransaction { authorization_url: format!("https://{p}.test/pay/{}", req.reference), reference: req.reference.to_string() })
    }
    async fn open_payment(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        let p = provider_of(req.secret);
        let reference = req.reference.to_string();
        let i = self.initialize(req).await?;
        Ok(OpenedPayment { authorization_url: i.authorization_url, gateway_ref: if p == "bachs" { Some(format!("chk_{reference}")) } else { None } })
    }
    async fn open_transfer_checkout(&self, req: InitializeRequest<'_>) -> Result<OpenedPayment> {
        let p = provider_of(req.secret);
        if self.down.lock().unwrap().contains(&p) {
            return Err(AppError::Gateway(format!("{p} is down")));
        }
        Ok(OpenedPayment { authorization_url: format!("https://{p}.test/transfer/{}", req.reference), gateway_ref: Some(format!("chk_{}", req.reference)) })
    }
    async fn open_transfer(&self, req: InitializeRequest<'_>) -> Result<TransferAccount> {
        let p = provider_of(req.secret);
        if self.down.lock().unwrap().contains(&p) {
            return Err(AppError::Gateway(format!("{p} is down")));
        }
        Ok(TransferAccount {
            bank_name: "Test Bank".into(),
            account_number: "0123456789".into(),
            account_name: "Wi-Fi Collections".into(),
            amount_kobo: req.amount_kobo,
            expires_at: None,
            expires_in_secs: Some(1800),
            gateway_ref: if p == "monnify" { Some(format!("MNFY|{}", req.reference)) } else { None },
        })
    }
    async fn verify(&self, _secret: &str, reference: &str) -> Result<VerifiedTransaction> {
        self.answers.lock().unwrap().get(reference).cloned().ok_or_else(|| AppError::Gateway("unknown transaction".into()))
    }
    async fn verify_with(&self, secret: &str, reference: &str, hint: &VerifyHint) -> Result<VerifiedTransaction> {
        self.seen_hints.lock().unwrap().push(hint.clone());
        self.verify(secret, reference).await
    }
    async fn refund(&self, secret: &str, target: &str, amount_kobo: i64, _note: &str) -> Result<RefundResult> {
        self.refunds.lock().unwrap().push((provider_of(secret), target.to_string(), amount_kobo));
        Ok(RefundResult { provider_ref: "rf_1".into(), status: "processing".into() })
    }
    fn parse_webhook(&self, secret: &str, headers: &HeaderMap, body: &[u8]) -> Result<WebhookAction> {
        self.real.parse_webhook(secret, headers, body)
    }
}

struct World {
    admin: PgPool,
    state: AppState,
    fake: Arc<Fake>,
    slug: String,
    tenant: Uuid,
    plan_id: Uuid,
    key: MasterKey,
}

async fn world(with_bachs: bool) -> Option<World> {
    let (Ok(app_url), Ok(admin_url)) = (std::env::var("DATABASE_URL"), std::env::var("ADMIN_DATABASE_URL")) else {
        eprintln!("NOTICE: DATABASE_URL / ADMIN_DATABASE_URL not set; skipping integration test");
        return None;
    };
    let app = PgPoolOptions::new().max_connections(8).connect(&app_url).await.unwrap();
    let admin = PgPoolOptions::new().max_connections(2).connect(&admin_url).await.unwrap();
    let slug = format!("g-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let tenant: Uuid = sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $1) RETURNING id").bind(&slug).fetch_one(&admin).await.unwrap();
    sqlx::query("INSERT INTO sites (tenant_id, name, slug) VALUES ($1, 'Site 1', 'site-1')").bind(tenant).execute(&admin).await.unwrap();
    let plan_id: Uuid = sqlx::query_scalar(
        "INSERT INTO plans (tenant_id, name, kind, price_kobo, active_seconds, valid_seconds, device_limit, swap_cooldown_s)
         VALUES ($1, 'Daily', 'time', 50000, 86400, 86400, 1, 86400) RETURNING id",
    )
    .bind(tenant)
    .fetch_one(&admin)
    .await
    .unwrap();
    let key = MasterKey::from_hex(MASTER).unwrap();
    sqlx::query("INSERT INTO tenant_secrets (tenant_id, paystack_secret_enc) VALUES ($1, $2)")
        .bind(tenant)
        .bind(key.encrypt(PAYSTACK_KEY).unwrap())
        .execute(&admin)
        .await
        .unwrap();
    if with_bachs {
        sqlx::query("INSERT INTO tenant_gateways (tenant_id, provider, priority, creds_enc) VALUES ($1, 'bachs', 2, $2)")
            .bind(tenant)
            .bind(key.encrypt(BACHS_CREDS).unwrap())
            .execute(&admin)
            .await
            .unwrap();
    }
    let fake = Arc::new(Fake::default());
    let state = AppState {
        pool: app,
        gateway: fake.clone(),
        master_key: key.clone(),
        config: Config {
            hotspot_login_url: "http://10.10.0.1/login".into(),
            public_base_url: "https://wifi.test".into(),
            fallback_email_domain: "guest.test".into(),
            trust_proxy: false,
            require_2fa: false,
        },
        limiter: Arc::new(platform_api::auth::RateLimiter::new()),
        sms: Arc::new(platform_api::sms::LogSms),
        mailer: Arc::new(platform_api::mail::MemoryMailer::default()),
    };
    Some(World { admin, state, fake, slug, tenant, plan_id, key })
}

impl World {
    async fn call(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(format!("/v1/t/{}{}", self.slug, path)).header("content-type", "application/json");
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        let resp = router(self.state.clone()).oneshot(b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn owner(&self) -> String {
        platform_api::admin::create_admin(&self.state, &self.slug, "o@x.test", "correct horse 42", "system_admin").await.unwrap();
        let (s, v) = self.call("POST", "/admin/login", None, Some(json!({ "email": "o@x.test", "password": "correct horse 42" }))).await;
        assert_eq!(s, StatusCode::OK);
        v["token"].as_str().unwrap().to_string()
    }

    async fn order(&self) -> (StatusCode, Value) {
        self.call("POST", "/orders", None, Some(json!({ "site": "site-1", "plan_id": self.plan_id, "phone": "08031112222" }))).await
    }

    /// POST a Bachs `collection.succeeded` for `reference`, signed with `secret` at `ts`.
    async fn bachs_event(&self, reference: &str, status: &str, secret: &str, ts: i64) -> (StatusCode, Value) {
        let body = json!({
            "id": format!("evt_{}", Uuid::new_v4().simple()), "type": "collection.succeeded",
            "data": { "charge_id": "ch_notified", "checkout_id": format!("chk_{reference}"), "reference": reference, "status": status, "amount": "500.00", "currency": "NGN" }
        })
        .to_string();
        let req = Request::post(format!("/v1/t/{}/webhooks/bachs", self.slug))
            .header("x-bachs-signature-v2", format!("t={ts},v1={}", bachs::sign(secret, ts, body.as_bytes())))
            .body(Body::from(body))
            .unwrap();
        let resp = router(self.state.clone()).oneshot(req).await.unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn scalar_text(&self, sql: &str, bind: &str) -> Option<String> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(bind).fetch_optional(&self.admin).await.unwrap().flatten()
    }
    async fn count(&self, sql: &str, bind: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(bind).fetch_one(&self.admin).await.unwrap()
    }
}

#[tokio::test]
async fn when_the_first_provider_is_down_the_next_one_takes_the_payment_and_confirms_it() {
    let Some(w) = world(true).await else { return };
    w.fake.take_down("paystack");

    let (s, v) = w.order().await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let reference = v["reference"].as_str().unwrap().to_string();
    assert!(v["authorization_url"].as_str().unwrap().starts_with("https://bachs.test/"), "customer was sent to the fallback: {v}");
    assert_eq!(w.scalar_text("SELECT gateway FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("bachs"));
    assert_eq!(w.scalar_text("SELECT gateway_ref FROM orders WHERE reference = $1", &reference).await, Some(format!("chk_{reference}")));

    w.fake.will_confirm(&reference, 50_000);
    let (s, v) = w.bachs_event(&reference, "SUCCEEDED", WH_SECRET, now_unix()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["result"], "provisioned");
    assert_eq!(v["access_code"].as_str().unwrap().len(), 8);

    // verification was asked with what the notification and our order knew
    let hints = w.fake.seen_hints.lock().unwrap().clone();
    assert_eq!(hints[0], VerifyHint { charge_id: Some("ch_notified".into()), session_id: Some(format!("chk_{reference}")) });

    assert_eq!(w.scalar_text("SELECT paid_with FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("bachs"));
    let provider: String = sqlx::query_scalar("SELECT provider FROM payments WHERE order_id = (SELECT id FROM orders WHERE reference = $1)")
        .bind(&reference)
        .fetch_one(&w.admin)
        .await
        .unwrap();
    assert_eq!(provider, "bachs");

    // Bachs retries; the repeat grants nothing more.
    let (s, v) = w.bachs_event(&reference, "SUCCEEDED", WH_SECRET, now_unix()).await;
    assert_eq!((s, v["result"].as_str()), (StatusCode::OK, Some("already_processed")));
    assert_eq!(w.count("SELECT count(*) FROM entitlements WHERE order_id = (SELECT id FROM orders WHERE reference = $1)", &reference).await, 1);
}

#[tokio::test]
async fn the_healthy_first_choice_is_used_and_a_confirmation_from_another_provider_is_refused() {
    let Some(w) = world(true).await else { return };
    let (s, v) = w.order().await;
    assert_eq!(s, StatusCode::CREATED);
    let reference = v["reference"].as_str().unwrap().to_string();
    assert!(v["authorization_url"].as_str().unwrap().starts_with("https://paystack.test/"), "paystack has priority 1");

    // Bachs "confirms" an order it never opened. Even with a valid signature and a payment answer, nothing is granted.
    w.fake.will_confirm(&reference, 50_000);
    for _ in 0..2 {
        let (s, v) = w.bachs_event(&reference, "SUCCEEDED", WH_SECRET, now_unix()).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["result"], "wrong_gateway");
        assert_eq!(v["expected"], "paystack");
    }
    assert_eq!(w.count("SELECT count(*) FROM entitlements WHERE order_id = (SELECT id FROM orders WHERE reference = $1)", &reference).await, 0);
    assert_eq!(
        w.count("SELECT count(*) FROM payments WHERE provider = 'bachs' AND order_id = (SELECT id FROM orders WHERE reference = $1)", &reference).await,
        1,
        "evidence kept once, not once per retry"
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM audit_log WHERE action = 'payment.wrong_gateway' AND entity_id = (SELECT id::text FROM orders WHERE reference = $1)",
            &reference
        )
        .await,
        1
    );
    assert_eq!(
        w.scalar_text("SELECT status::text FROM orders WHERE reference = $1", &reference).await.as_deref(),
        Some("pending"),
        "the real payment can still arrive through the right provider"
    );
}

#[tokio::test]
async fn forged_stale_and_unconfigured_notifications_grant_nothing() {
    let Some(w) = world(true).await else { return };
    w.fake.take_down("paystack");
    let reference = w.order().await.1["reference"].as_str().unwrap().to_string();
    w.fake.will_confirm(&reference, 50_000);

    let (s, _) = w.bachs_event(&reference, "SUCCEEDED", "someone-elses-secret", now_unix()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "forged");
    let (s, _) = w.bachs_event(&reference, "SUCCEEDED", WH_SECRET, now_unix() - 600).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "replayed ten minutes later");
    let rejected: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE tenant_id = $1 AND action = 'payment.webhook_rejected'")
        .bind(w.tenant)
        .fetch_one(&w.admin)
        .await
        .unwrap();
    assert_eq!(rejected, 2, "both rejections are on record");
    assert_eq!(w.count("SELECT count(*) FROM entitlements WHERE order_id = (SELECT id FROM orders WHERE reference = $1)", &reference).await, 0);

    // A provider this establishment never set up, and one that does not exist.
    let (s, _) = w.call("POST", "/webhooks/monnify", None, Some(json!({}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = w.call("POST", "/webhooks/nosuchbank", None, Some(json!({}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_wrong_amount_from_a_fallback_provider_is_held_for_refund_not_provisioned() {
    let Some(w) = world(true).await else { return };
    w.fake.take_down("paystack");
    let reference = w.order().await.1["reference"].as_str().unwrap().to_string();
    w.fake.will_confirm(&reference, 5_000); // paid 50, owed 500
    let (s, v) = w.bachs_event(&reference, "SUCCEEDED", WH_SECRET, now_unix()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["result"], "amount_mismatch");
    assert_eq!(w.scalar_text("SELECT status::text FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("refund_flagged"));
    assert_eq!(w.count("SELECT count(*) FROM entitlements WHERE order_id = (SELECT id FROM orders WHERE reference = $1)", &reference).await, 0);
}

#[tokio::test]
async fn when_every_provider_is_down_the_customer_is_told_to_retry_and_the_order_fails() {
    let Some(w) = world(true).await else { return };
    w.fake.take_down("paystack");
    w.fake.take_down("bachs");
    let (s, _) = w.order().await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    let failed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM orders WHERE tenant_id = $1 AND status = 'failed'").bind(w.tenant).fetch_one(&w.admin).await.unwrap();
    assert_eq!(failed, 1);
}

#[tokio::test]
async fn owners_set_keys_and_priority_without_ever_seeing_a_key_again() {
    let Some(w) = world(false).await else { return };
    let owner = w.owner().await;

    let (s, v) = w.call("GET", "/admin/gateways", Some(&owner), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let by = |v: &Value, p: &str| v["gateways"].as_array().unwrap().iter().find(|g| g["provider"] == p).unwrap().clone();
    assert_eq!(by(&v, "paystack")["configured"], true);
    assert_eq!(by(&v, "bachs")["configured"], false);
    assert_eq!(by(&v, "bachs")["webhook_url"], format!("https://wifi.test/v1/t/{}/webhooks/bachs", w.slug));

    // cannot switch on a provider with no keys; bad keys are refused
    assert_eq!(w.call("PUT", "/admin/gateways/bachs", Some(&owner), Some(json!({ "enabled": true }))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        w.call("PUT", "/admin/gateways/bachs", Some(&owner), Some(json!({ "credentials": { "api_key": "pk_x", "webhook_secret": "whsec_12345678" } }))).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(w.call("PUT", "/admin/gateways/nosuch", Some(&owner), Some(json!({}))).await.0, StatusCode::NOT_FOUND);

    let (s, v) = w
        .call(
            "PUT",
            "/admin/gateways/bachs",
            Some(&owner),
            Some(json!({ "priority": 1, "credentials": { "api_key": "sk_sandbox_abc", "webhook_secret": WH_SECRET } })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let (_, listed) = w.call("GET", "/admin/gateways", Some(&owner), None).await;
    let text = listed.to_string();
    assert!(!text.contains("sk_sandbox_abc") && !text.contains(WH_SECRET) && !text.contains(PAYSTACK_KEY), "keys are never returned");
    assert_eq!(
        (by(&listed, "bachs")["configured"].clone(), by(&listed, "bachs")["enabled"].clone(), by(&listed, "bachs")["priority"].clone()),
        (json!(true), json!(true), json!(1))
    );

    // stored encrypted
    let enc: String = sqlx::query_scalar("SELECT creds_enc FROM tenant_gateways WHERE tenant_id = $1 AND provider = 'bachs'")
        .bind(w.tenant)
        .fetch_one(&w.admin)
        .await
        .unwrap();
    assert!(!enc.contains("sk_sandbox_abc"));
    assert!(w.key.decrypt(&enc).unwrap().contains("sk_sandbox_abc"));

    // Bachs now has priority 1, so the customer goes there even though Paystack is healthy.
    let (s, v) = w.order().await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(v["authorization_url"].as_str().unwrap().starts_with("https://bachs.test/"), "{v}");

    // Switching Bachs off sends customers back to Paystack, and the change is audited without the key.
    assert_eq!(w.call("PUT", "/admin/gateways/bachs", Some(&owner), Some(json!({ "enabled": false }))).await.0, StatusCode::OK);
    assert!(w.order().await.1["authorization_url"].as_str().unwrap().starts_with("https://paystack.test/"));
    let audits: Vec<String> = sqlx::query_scalar("SELECT detail::text FROM audit_log WHERE tenant_id = $1 AND action = 'secrets.gateway_changed'")
        .bind(w.tenant)
        .fetch_all(&w.admin)
        .await
        .unwrap();
    assert!(audits.len() >= 2 && audits.iter().all(|d| !d.contains("sk_sandbox_abc") && !d.contains(WH_SECRET)));

    // Staff below owner cannot touch keys.
    platform_api::admin::create_admin(&w.state, &w.slug, "rep@x.test", "correct horse 42", "customer_rep").await.unwrap();
    let (_, l) = w.call("POST", "/admin/login", None, Some(json!({ "email": "rep@x.test", "password": "correct horse 42" }))).await;
    let rep = l["token"].as_str().unwrap().to_string();
    assert_eq!(w.call("GET", "/admin/gateways", Some(&rep), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.call("PUT", "/admin/gateways/bachs", Some(&rep), Some(json!({ "enabled": true }))).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_refund_goes_back_through_the_provider_that_took_the_money() {
    let Some(w) = world(true).await else { return };
    w.fake.take_down("paystack");
    let reference = w.order().await.1["reference"].as_str().unwrap().to_string();
    w.fake.will_confirm(&reference, 50_000);
    assert_eq!(w.bachs_event(&reference, "SUCCEEDED", WH_SECRET, now_unix()).await.1["result"], "provisioned");

    let owner = w.owner().await;
    let order: Uuid = sqlx::query_scalar("SELECT id FROM orders WHERE reference = $1").bind(&reference).fetch_one(&w.admin).await.unwrap();
    let charge: String = sqlx::query_scalar("SELECT provider_event_id FROM payments WHERE order_id = $1").bind(order).fetch_one(&w.admin).await.unwrap();

    let (s, v) = w.call("POST", &format!("/admin/orders/{order}/refund"), Some(&owner), Some(json!({ "note": "customer asked" }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["method"], "bachs");
    // Bachs refunds by ITS charge id, not our reference, and was asked for the full amount.
    assert_eq!(*w.fake.refunds.lock().unwrap(), vec![("bachs".to_string(), charge, 50_000)]);
    assert_eq!(w.scalar_text("SELECT status::text FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("refunded"));
}

#[tokio::test]
async fn paystack_alone_still_works_exactly_as_before() {
    let Some(w) = world(false).await else { return };
    let (s, v) = w.order().await;
    assert_eq!(s, StatusCode::CREATED);
    let reference = v["reference"].as_str().unwrap().to_string();
    assert_eq!(w.scalar_text("SELECT gateway FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("paystack"));
    w.fake.will_confirm(&reference, 50_000);
    let body = json!({ "event": "charge.success", "data": { "reference": reference } }).to_string();
    let req = Request::post(format!("/v1/t/{}/webhooks/paystack", w.slug))
        .header("x-paystack-signature", sign(PAYSTACK_KEY, body.as_bytes()))
        .body(Body::from(body))
        .unwrap();
    let resp = router(w.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(w.scalar_text("SELECT paid_with FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("paystack"));
}

#[tokio::test]
async fn smart_routing_demotes_a_failing_provider_and_the_owner_can_switch_modes() {
    let Some(w) = world(true).await else { return };
    let owner = w.owner().await;
    assert_eq!(w.call("GET", "/admin/gateways", Some(&owner), None).await.1["routing"], "smart", "smart is the default");

    // Paystack fails three times in a row; each customer still gets through via Bachs.
    // (Strict mode retries Paystack every time, so three failures are recorded; smart mode's in-process
    // breaker would already have stopped asking after the first.)
    w.fake.take_down("paystack");
    assert_eq!(w.call("PUT", "/admin/gateway-routing", Some(&owner), Some(json!({ "routing": "priority" }))).await.0, StatusCode::OK);
    for _ in 0..3 {
        assert!(w.order().await.1["authorization_url"].as_str().unwrap().starts_with("https://bachs.test/"));
    }
    assert_eq!(w.call("PUT", "/admin/gateway-routing", Some(&owner), Some(json!({ "routing": "smart" }))).await.0, StatusCode::OK);
    // Let the (off-path) health records land.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let (_, l) = w.call("GET", "/admin/gateways", Some(&owner), None).await;
    let ps = l["gateways"].as_array().unwrap().iter().find(|g| g["provider"] == "paystack").unwrap().clone();
    assert_eq!(ps["health"]["status"], "degraded", "{ps}");
    assert!(ps["health"]["failed_15m"].as_i64().unwrap() >= 3);
    assert!(ps["health"]["last_error"].as_str().unwrap().contains("paystack is down"));

    // Even after Paystack recovers, smart mode keeps it at the back while its record is bad...
    w.fake.down.lock().unwrap().clear();
    assert!(w.order().await.1["authorization_url"].as_str().unwrap().starts_with("https://bachs.test/"));
    // ...and strict mode goes straight back to the admin's order.
    assert_eq!(w.call("PUT", "/admin/gateway-routing", Some(&owner), Some(json!({ "routing": "priority" }))).await.0, StatusCode::OK);
    assert!(w.order().await.1["authorization_url"].as_str().unwrap().starts_with("https://paystack.test/"));
    assert_eq!(w.call("PUT", "/admin/gateway-routing", Some(&owner), Some(json!({ "routing": "chaos" }))).await.0, StatusCode::BAD_REQUEST);
}

const FLW_CREDS: &str = r#"{"p":"flutterwave","secret_key":"FLWSECK_TEST-abc","secret_hash":"a-long-random-hash-value"}"#;

impl World {
    async fn order_with(&self, method: &str) -> (StatusCode, Value) {
        self.call("POST", "/orders", None, Some(json!({ "site": "site-1", "plan_id": self.plan_id, "phone": "08031112222", "method": method }))).await
    }
    async fn add_flutterwave(&self) {
        sqlx::query("INSERT INTO tenant_gateways (tenant_id, provider, priority, creds_enc) VALUES ($1, 'flutterwave', 3, $2)")
            .bind(self.tenant)
            .bind(self.key.encrypt(FLW_CREDS).unwrap())
            .execute(&self.admin)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn paying_by_transfer_stays_on_our_page_and_confirms_by_checking_with_the_provider() {
    let Some(w) = world(false).await else { return };
    let (s, v) = w.order_with("transfer").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let reference = v["reference"].as_str().unwrap().to_string();
    assert_eq!(v["authorization_url"], "", "no redirect to anyone's payment page");
    assert_eq!(v["transfer"]["account_number"], "0123456789");
    assert_eq!(v["transfer"]["amount_kobo"], 50_000);
    assert_eq!(v["transfer"]["expires_in_secs"], 1800);
    let shown = v.to_string().to_lowercase();
    assert!(!shown.contains("paystack") && !shown.contains("flutterwave"), "the customer sees our business, never a provider name: {shown}");
    assert_eq!(w.scalar_text("SELECT pay_method FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("transfer"));

    // Not paid yet: "I have paid" says still waiting, and grants nothing.
    let (s, v) = w.call("POST", &format!("/orders/{reference}/check"), None, None).await;
    assert_eq!((s, v["status"].as_str()), (StatusCode::OK, Some("pending")), "{v}");
    assert!(v["access_code"].is_null());

    // The provider confirms. The very next check grants access; repeating it grants nothing more.
    w.fake.will_confirm(&reference, 50_000);
    let (s, v) = w.call("POST", &format!("/orders/{reference}/check"), None, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "provisioned");
    assert_eq!(v["access_code"].as_str().unwrap().len(), 8);
    let (_, again) = w.call("POST", &format!("/orders/{reference}/check"), None, None).await;
    assert_eq!(again["access_code"], v["access_code"]);
    assert_eq!(w.count("SELECT count(*) FROM entitlements WHERE order_id = (SELECT id FROM orders WHERE reference = $1)", &reference).await, 1);

    // an unknown reference is simply not found
    assert_eq!(w.call("POST", "/orders/ord_nothing/check", None, None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_wrong_amount_paid_by_transfer_is_flagged_not_granted() {
    let Some(w) = world(false).await else { return };
    let reference = w.order_with("transfer").await.1["reference"].as_str().unwrap().to_string();
    w.fake.will_confirm(&reference, 10_000); // customer sent N100 for a N500 plan
    let (s, v) = w.call("POST", &format!("/orders/{reference}/check"), None, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_ne!(v["status"], "provisioned");
    assert_eq!(w.count("SELECT count(*) FROM entitlements WHERE order_id = (SELECT id FROM orders WHERE reference = $1)", &reference).await, 0);
}

#[tokio::test]
async fn transfer_falls_back_only_to_providers_that_can_show_an_account() {
    let Some(w) = world(true).await else { return };
    w.fake.take_down("paystack");
    // Paystack is down and Bachs is hosted-checkout only: no account can be shown. The order fails cleanly...
    let (s, _) = w.order_with("transfer").await;
    assert_ne!(s, StatusCode::CREATED);
    assert_eq!(w.count("SELECT count(*) FROM orders WHERE tenant_id = $1::uuid AND status = 'failed'", &w.tenant.to_string()).await, 1);
    // ...while paying by card still falls back to Bachs as before.
    let (s, v) = w.order_with("card").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(v["authorization_url"].as_str().unwrap().starts_with("https://bachs.test/"));
    // With a transfer-capable second provider set up, the transfer account comes from it.
    w.add_flutterwave().await;
    let (s, v) = w.order_with("transfer").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let reference = v["reference"].as_str().unwrap().to_string();
    assert_eq!(w.scalar_text("SELECT gateway FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("flutterwave"));
}

#[tokio::test]
async fn only_the_system_admin_and_ceo_can_see_or_change_payment_gateways() {
    let Some(w) = world(true).await else { return };
    for role in ["admin", "customer_rep"] {
        let email = format!("{role}@x.test");
        platform_api::admin::create_admin(&w.state, &w.slug, &email, "correct horse 42", role).await.unwrap();
        let (s, v) = w.call("POST", "/admin/login", None, Some(json!({ "email": email, "password": "correct horse 42" }))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let t = v["token"].as_str().unwrap().to_string();
        assert_eq!(w.call("GET", "/admin/gateways", Some(&t), None).await.0, StatusCode::FORBIDDEN, "{role} must not see gateways");
        assert_eq!(
            w.call("PUT", "/admin/gateways/bachs", Some(&t), Some(json!({ "enabled": false }))).await.0,
            StatusCode::FORBIDDEN,
            "{role} must not change them"
        );
        assert_eq!(w.call("PUT", "/admin/gateway-routing", Some(&t), Some(json!({ "routing": "priority" }))).await.0, StatusCode::FORBIDDEN);
        assert_eq!(w.call("PUT", "/admin/secrets/paystack", Some(&t), Some(json!({ "secret": "sk_test_x" }))).await.0, StatusCode::FORBIDDEN);
    }
    platform_api::admin::create_admin(&w.state, &w.slug, "ceo@x.test", "correct horse 42", "ceo").await.unwrap();
    let (_, v) = w.call("POST", "/admin/login", None, Some(json!({ "email": "ceo@x.test", "password": "correct horse 42" }))).await;
    let t = v["token"].as_str().unwrap().to_string();
    assert_eq!(w.call("GET", "/admin/gateways", Some(&t), None).await.0, StatusCode::OK, "the CEO can");
}

#[tokio::test]
async fn with_only_bachs_the_transfer_button_uses_its_bank_transfer_checkout() {
    let Some(w) = world(true).await else { return };
    // Paystack off: no provider can show an account on our own page.
    sqlx::query("INSERT INTO tenant_gateways (tenant_id, provider, enabled, priority) VALUES ($1, 'paystack', false, 1)")
        .bind(w.tenant)
        .execute(&w.admin)
        .await
        .unwrap();

    let (s, v) = w.call("POST", "/orders", None, Some(json!({ "site": "site-1", "plan_id": w.plan_id, "phone": "08031112222", "method": "transfer" }))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let reference = v["reference"].as_str().unwrap().to_string();
    assert!(v["authorization_url"].as_str().unwrap().starts_with("https://bachs.test/transfer/"), "sent to Bachs bank-transfer checkout: {v}");
    assert!(v.get("transfer").is_none(), "no inline account from Bachs: {v}");
    assert_eq!(w.scalar_text("SELECT gateway FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("bachs"));
    assert_eq!(w.scalar_text("SELECT pay_method FROM orders WHERE reference = $1", &reference).await.as_deref(), Some("transfer"));
}
