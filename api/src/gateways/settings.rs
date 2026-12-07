//! Back-office settings for payment gateways: which providers are on, in what order, and their keys.
//!
//! * Needs the `Secrets` permission (the same one that guards the Paystack key).
//! * Keys are validated, encrypted with the platform master key and never returned again.
//! * Every change is written to the audit log (WHICH fields changed, never their values).
//! * Paystack's key keeps its own endpoint (`/admin/secrets/paystack`); here Paystack only has
//!   its on/off switch and priority.

use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;

use super::{is_provider, label, PROVIDERS};
use crate::admin::{authenticate, Perm};
use crate::db::{audit, tenant_tx};
use crate::error::{AppError, Result};
use crate::AppState;

/// One credential field a provider needs. `secret` fields are masked on screen.
struct Field {
    key: &'static str,
    label: &'static str,
    secret: bool,
}

fn fields(provider: &str) -> &'static [Field] {
    match provider {
        "bachs" => &[
            Field { key: "api_key", label: "API key (sk_live_… or sk_sandbox_…)", secret: true },
            Field { key: "webhook_secret", label: "Webhook signing secret", secret: true },
        ],
        "flutterwave" => &[
            Field { key: "secret_key", label: "Secret key (FLWSECK-…)", secret: true },
            Field { key: "secret_hash", label: "Secret hash (you choose it; same value in Flutterwave's webhook settings)", secret: true },
        ],
        "monnify" => &[
            Field { key: "api_key", label: "API key", secret: false },
            Field { key: "secret_key", label: "Secret key", secret: true },
            Field { key: "contract_code", label: "Contract code", secret: false },
        ],
        "korapay" => &[Field { key: "secret_key", label: "Secret key (sk_live_… or sk_test_…)", secret: true }],
        _ => &[],
    }
}

/// Provider-specific notes shown on the settings screen.
fn note(provider: &str) -> &'static str {
    match provider {
        "paystack" => "Key is set in the Paystack box below. Supports refunds from this system.",
        "bachs" => "Refunds from this system are supported. Verify the sandbox flow before going live.",
        "flutterwave" => "Refunds from this system are supported. Verify the sandbox flow before going live.",
        "korapay" => "Shows a bank account on your own page. Refunds are done in the Korapay dashboard. Verify the sandbox flow before going live.",
        "monnify" => "Refunds are done in the Monnify dashboard (their refund API needs approval). Verify the sandbox flow before going live.",
        _ => "",
    }
}

fn plain_secret_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 300 && s.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// Check and normalise submitted credentials for `provider` into the JSON that gets encrypted.
pub fn build_credentials(provider: &str, submitted: &Value) -> Result<Value> {
    let bad = |m: &str| AppError::BadRequest(m.to_string());
    let get = |k: &str| submitted[k].as_str().map(str::trim).unwrap_or("");
    let mut out = Map::new();
    out.insert("p".into(), provider.into());
    for f in fields(provider) {
        let v = get(f.key);
        if !plain_secret_ok(v) {
            return Err(AppError::BadRequest(format!("{} is missing or has spaces or odd characters", f.key)));
        }
        out.insert(f.key.into(), v.into());
    }
    match provider {
        "bachs" => {
            let k = get("api_key");
            if !(k.starts_with("sk_live_") || k.starts_with("sk_sandbox_")) {
                return Err(bad("a Bachs API key starts with sk_live_ or sk_sandbox_"));
            }
            if get("webhook_secret").len() < 8 {
                return Err(bad("that webhook signing secret is too short"));
            }
        }
        "flutterwave" => {
            if !get("secret_key").starts_with("FLWSECK") {
                return Err(bad("a Flutterwave secret key starts with FLWSECK"));
            }
            if get("secret_hash").len() < 16 {
                return Err(bad("the secret hash must be at least 16 characters; choose a long random value"));
            }
        }
        "korapay" => {
            if !get("secret_key").starts_with("sk_") {
                return Err(bad("a Korapay secret key starts with sk_live_ or sk_test_"));
            }
        }
        "monnify" => {
            if !get("contract_code").bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad("a Monnify contract code is a number"));
            }
            out.insert("sandbox".into(), Value::Bool(submitted["sandbox"].as_bool().unwrap_or(false)));
        }
        _ => return Err(bad("this provider's key is set elsewhere")),
    }
    Ok(Value::Object(out))
}

/// Every provider with its state. Never includes a key.
pub async fn list(st: &AppState, tenant_slug: &str, h: &HeaderMap) -> Result<Value> {
    let a = authenticate(st, tenant_slug, h, Perm::Secrets).await?;
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let rows =
        sqlx::query("SELECT provider, enabled, priority, creds_enc FROM tenant_gateways WHERE tenant_id = $1").bind(a.tenant).fetch_all(&mut *tx).await?;
    let paystack_set: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tenant_secrets WHERE tenant_id = $1)").bind(a.tenant).fetch_one(&mut *tx).await?;
    let routing = super::routing_mode(&mut tx, a.tenant).await;
    // How each provider behaved in the last 15 minutes, and what it took in the last 24 hours.
    let health = sqlx::query(
        "SELECT provider, count(*) FILTER (WHERE ok AND kind = 'open') AS ok, count(*) FILTER (WHERE NOT ok AND kind = 'open') AS bad,
                max(at) FILTER (WHERE ok) AS last_ok, (array_agg(detail ORDER BY at DESC) FILTER (WHERE NOT ok))[1] AS last_error
           FROM gateway_events WHERE tenant_id = $1 AND at > now() - interval '15 minutes' GROUP BY provider",
    )
    .bind(a.tenant)
    .fetch_all(&mut *tx)
    .await?;
    let sales = sqlx::query(
        "SELECT COALESCE(gateway, 'paystack') AS provider, count(*) AS orders,
                count(*) FILTER (WHERE status IN ('paid','provisioned','refunded')) AS paid,
                COALESCE(sum(amount_kobo) FILTER (WHERE status IN ('paid','provisioned')), 0)::bigint AS paid_kobo
           FROM orders WHERE tenant_id = $1 AND created_at > now() - interval '24 hours' AND paid_with IS DISTINCT FROM 'wallet'
            AND (gateway IS NOT NULL OR paid_with IN ('paystack','bachs','flutterwave','monnify','korapay'))
          GROUP BY 1",
    )
    .bind(a.tenant)
    .fetch_all(&mut *tx)
    .await?;
    let last_check = sqlx::query("SELECT DISTINCT ON (provider) provider, ok, detail, at::text AS at FROM gateway_events WHERE tenant_id = $1 AND kind = 'check' ORDER BY provider, at DESC")
        .bind(a.tenant)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;

    let mut out = Vec::new();
    for p in PROVIDERS {
        let row = rows.iter().find(|r| r.get::<String, _>("provider") == p);
        let (enabled, priority, has_creds) = match row {
            Some(r) => (r.get::<bool, _>("enabled"), r.get::<i32, _>("priority"), !r.get::<String, _>("creds_enc").is_empty()),
            None => (true, if p == "paystack" { 1 } else { 10 }, false),
        };
        let configured = if p == "paystack" { paystack_set } else { has_creds };
        let h = health.iter().find(|r| r.get::<String, _>("provider") == p);
        let (ok15, bad15) = h.map(|r| (r.get::<i64, _>("ok"), r.get::<i64, _>("bad"))).unwrap_or((0, 0));
        let status = if !configured {
            "not_set_up"
        } else if super::is_unhealthy(ok15, bad15) {
            "degraded"
        } else if ok15 + bad15 == 0 {
            "idle"
        } else {
            "healthy"
        };
        let sale = sales.iter().find(|r| r.get::<String, _>("provider") == p);
        let chk = last_check.iter().find(|r| r.get::<String, _>("provider") == p);
        out.push(json!({
            "provider": p,
            "health": {
                "status": status,
                "ok_15m": ok15, "failed_15m": bad15,
                "last_error": h.and_then(|r| r.get::<Option<String>, _>("last_error")),
            },
            "last_24h": {
                "orders": sale.map(|r| r.get::<i64, _>("orders")).unwrap_or(0),
                "paid": sale.map(|r| r.get::<i64, _>("paid")).unwrap_or(0),
                "paid_kobo": sale.map(|r| r.get::<i64, _>("paid_kobo")).unwrap_or(0),
            },
            "last_test": chk.map(|r| json!({ "ok": r.get::<bool, _>("ok"), "detail": r.get::<Option<String>, _>("detail"), "at": r.get::<String, _>("at") })),
            "label": label(p),
            "transfer": super::supports_transfer(p),
            "configured": configured,
            // A provider with no key can never be used, whatever its switch says.
            "enabled": enabled && configured,
            "priority": priority,
            "webhook_url": format!("{}/v1/t/{}/webhooks/{}", st.config.public_base_url, tenant_slug, p),
            "fields": fields(p).iter().map(|f| json!({ "key": f.key, "label": f.label, "secret": f.secret })).collect::<Vec<_>>(),
            "note": note(p),
        }));
    }
    Ok(json!({ "routing": routing, "gateways": out }))
}

/// `smart` or `priority`.
pub async fn set_routing(st: &AppState, tenant_slug: &str, h: &HeaderMap, routing: &str) -> Result<Value> {
    let a = authenticate(st, tenant_slug, h, Perm::Secrets).await?;
    if !matches!(routing, "smart" | "priority") {
        return Err(AppError::BadRequest("routing is 'smart' or 'priority'".into()));
    }
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    sqlx::query(
        "INSERT INTO tenant_gateway_settings (tenant_id, routing) VALUES ($1, $2) ON CONFLICT (tenant_id) DO UPDATE SET routing = $2, updated_at = now()",
    )
    .bind(a.tenant)
    .bind(routing)
    .execute(&mut *tx)
    .await?;
    audit(&mut tx, a.tenant, "admin", Some(&a.actor()), "secrets.gateway_routing", None, json!({ "routing": routing })).await?;
    tx.commit().await?;
    Ok(json!({ "ok": true, "routing": routing }))
}

/// Prove a provider's keys work right now, and remember the answer.
pub async fn test(st: &AppState, tenant_slug: &str, h: &HeaderMap, provider: &str) -> Result<Value> {
    if !is_provider(provider) {
        return Err(AppError::NotFound);
    }
    let a = authenticate(st, tenant_slug, h, Perm::Secrets).await?;
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let creds = st.load_gateway_creds(&mut tx, a.tenant, provider).await.map_err(|e| match e {
        AppError::NotFound => AppError::BadRequest("add this provider's keys first".into()),
        e => e,
    })?;
    tx.commit().await?;
    let result = st.gateway.check(&creds).await;
    let (ok, detail) = match &result {
        Ok(note) => (true, note.clone()),
        Err(e) => (false, e.to_string()),
    };
    super::record_event(st, a.tenant, provider, ok, "check", Some(detail.clone()));
    Ok(json!({ "ok": ok, "detail": detail }))
}

#[derive(Debug, Deserialize)]
pub struct SetGateway {
    pub enabled: Option<bool>,
    pub priority: Option<i32>,
    /// New keys. Omit to keep the stored ones.
    pub credentials: Option<Value>,
}

/// Change one provider's switch, priority and/or keys.
pub async fn set(st: &AppState, tenant_slug: &str, h: &HeaderMap, provider: &str, req: SetGateway) -> Result<Value> {
    if !is_provider(provider) {
        return Err(AppError::NotFound);
    }
    let a = authenticate(st, tenant_slug, h, Perm::Secrets).await?;
    if let Some(p) = req.priority {
        if !(1..=99).contains(&p) {
            return Err(AppError::BadRequest("priority is a number from 1 (tried first) to 99".into()));
        }
    }
    if provider == "paystack" && req.credentials.is_some() {
        return Err(AppError::BadRequest("set the Paystack key in the Paystack box".into()));
    }
    let enc = match &req.credentials {
        Some(c) => Some(st.master_key.encrypt(&build_credentials(provider, c)?.to_string())?),
        None => None,
    };

    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let existing: Option<String> = sqlx::query_scalar("SELECT creds_enc FROM tenant_gateways WHERE tenant_id = $1 AND provider = $2")
        .bind(a.tenant)
        .bind(provider)
        .fetch_optional(&mut *tx)
        .await?;
    let configured = if provider == "paystack" {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tenant_secrets WHERE tenant_id = $1)").bind(a.tenant).fetch_one(&mut *tx).await?
    } else {
        enc.is_some() || existing.as_deref().map(|e| !e.is_empty()).unwrap_or(false)
    };
    if req.enabled == Some(true) && !configured {
        return Err(AppError::BadRequest("add this provider's keys before switching it on".into()));
    }

    sqlx::query(
        "INSERT INTO tenant_gateways (tenant_id, provider, enabled, priority, creds_enc)
         VALUES ($1, $2, COALESCE($3, true), COALESCE($4, CASE WHEN $2 = 'paystack' THEN 1 ELSE 10 END), COALESCE($5, ''))
         ON CONFLICT (tenant_id, provider) DO UPDATE SET
            enabled   = COALESCE($3, tenant_gateways.enabled),
            priority  = COALESCE($4, tenant_gateways.priority),
            creds_enc = COALESCE($5, tenant_gateways.creds_enc),
            updated_at = now()",
    )
    .bind(a.tenant)
    .bind(provider)
    .bind(req.enabled)
    .bind(req.priority)
    .bind(enc)
    .execute(&mut *tx)
    .await?;

    audit(
        &mut tx,
        a.tenant,
        "admin",
        Some(&a.actor()),
        "secrets.gateway_changed",
        None,
        json!({ "provider": provider, "keys_replaced": req.credentials.is_some(), "enabled": req.enabled, "priority": req.priority }),
    )
    .await?;
    tx.commit().await?;
    Ok(json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_credentials_are_normalised() {
        let v = build_credentials("bachs", &json!({"api_key":" sk_sandbox_abc ","webhook_secret":"whsec_12345678"})).unwrap();
        assert_eq!(v, json!({"p":"bachs","api_key":"sk_sandbox_abc","webhook_secret":"whsec_12345678"}));
        let m = build_credentials("monnify", &json!({"api_key":"MK_TEST_1","secret_key":"s3cret","contract_code":"123456","sandbox":true})).unwrap();
        assert_eq!(m["sandbox"], true);
        assert!(build_credentials("flutterwave", &json!({"secret_key":"FLWSECK_TEST-x","secret_hash":"sixteen-chars-ok!"})).is_ok());
    }

    #[test]
    fn wrong_looking_credentials_are_refused_before_storage() {
        assert!(build_credentials("bachs", &json!({"api_key":"pk_live_x","webhook_secret":"whsec_12345678"})).is_err(), "wrong prefix");
        assert!(build_credentials("bachs", &json!({"api_key":"sk_live_x","webhook_secret":"short"})).is_err());
        assert!(build_credentials("bachs", &json!({"api_key":"sk_live_x"})).is_err(), "missing field");
        assert!(build_credentials("bachs", &json!({"api_key":"sk live x","webhook_secret":"whsec_12345678"})).is_err(), "spaces");
        assert!(build_credentials("flutterwave", &json!({"secret_key":"sk_x","secret_hash":"sixteen-chars-ok!"})).is_err());
        assert!(build_credentials("flutterwave", &json!({"secret_key":"FLWSECK-x","secret_hash":"tooshort"})).is_err());
        assert!(build_credentials("monnify", &json!({"api_key":"a","secret_key":"b","contract_code":"12ab"})).is_err());
        assert!(build_credentials("paystack", &json!({"key":"sk_test_x"})).is_err());
        assert!(build_credentials("bachs", &json!({"api_key":"sk_live_\u{0}x","webhook_secret":"whsec_12345678"})).is_err(), "control characters");
    }
}
