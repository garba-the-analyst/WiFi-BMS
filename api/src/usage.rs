//! What the customer sees right after the hotspot lets them online.
//!
//! The portal keeps the one-time ticket username it was given at sign-in. That
//! username is random, belongs to one device and one purchase, and is the only
//! thing this endpoint needs besides the MAC address. It never reveals an
//! access code, a password, a phone number or anything about other customers.

use std::time::Duration;

use axum::http::HeaderMap;
use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

use crate::auth::client_ip;
use crate::db::{tenant_id_by_slug, tenant_tx};
use crate::error::{AppError, Result};
use crate::radius::normalise_mac;
use crate::AppState;

#[derive(Debug, Serialize)]
pub struct UsageView {
    pub plan: String,
    pub kind: String,
    pub status: String,
    /// Present for a voucher purchase; `None` for a member account plan.
    pub access_code: Option<String>,
    /// A session was seen within the last five minutes.
    pub online: bool,
    pub device_class: Option<String>,
    pub os_family: Option<String>,
    pub hostname: Option<String>,
    pub ssid: Option<String>,
    pub ip: Option<String>,
    /// Unix seconds. `None` until the router reports the session start.
    pub started_at: Option<i64>,
    pub last_update_at: Option<i64>,
    /// What is left on the purchase, not on this one session.
    pub remaining_active_seconds: Option<i64>,
    pub remaining_bytes: Option<i64>,
    pub expires_at: Option<i64>,
    /// Totals for the latest session.
    pub session_active_seconds: i64,
    pub session_bytes_in: i64,
    pub session_bytes_out: i64,
    /// Totals across every session on this purchase.
    pub total_active_seconds: i64,
    pub total_bytes_in: i64,
    pub total_bytes_out: i64,
    pub down_kbps: u32,
    pub up_kbps: u32,
    pub device_limit: u8,
}

/// Look up one device's live purchase by the ticket the portal was issued.
pub async fn device_usage(
    state: &AppState,
    tenant_slug: &str,
    site_slug: &str,
    username: &str,
    mac: &str,
    headers: &HeaderMap,
) -> Result<UsageView> {
    // A ticket id is long and random, but a page that anyone can poll should
    // still be cheap to defend. One address gets a generous but finite budget.
    let who = client_ip(headers, state.config.trust_proxy).unwrap_or_else(|| "unknown".to_string());
    state.limiter.hit(&format!("usage-ip:{who}"), 120, Duration::from_secs(600))?;

    let mac = normalise_mac(mac)?;
    let username = username.trim();
    if username.len() < 6 || username.len() > 64 || !username.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(AppError::BadRequest("invalid session".into()));
    }

    let tenant = tenant_id_by_slug(&state.pool, tenant_slug).await?;
    let mut tx = tenant_tx(&state.pool, tenant).await?;
    let row = sqlx::query(
        "SELECT t.entitlement_id, p.name AS plan_name, e.plan_snapshot,
                e.status::text AS status, ac.code AS access_code,
                e.remaining_active_seconds, e.remaining_bytes,
                extract(epoch FROM e.expires_at)::bigint AS expires_at,
                d.os_family, d.device_class, d.hostname,
                extract(epoch FROM s.started_at)::bigint AS started_at,
                extract(epoch FROM s.last_update_at)::bigint AS last_update_at,
                COALESCE(s.ended_at IS NULL AND s.last_update_at > now() - interval '5 minutes', false) AS online,
                COALESCE(s.bytes_in, 0)::bigint AS bytes_in,
                COALESCE(s.bytes_out, 0)::bigint AS bytes_out,
                COALESCE(s.active_seconds, 0)::bigint AS active_seconds,
                s.ip::text AS ip, s.ssid
           FROM connect_tickets t
           JOIN entitlements e ON e.id = t.entitlement_id
           JOIN plans p ON p.id = e.plan_id
           LEFT JOIN access_codes ac ON ac.id = e.access_code_id
           JOIN devices d ON d.id = t.device_id
           LEFT JOIN LATERAL (
                SELECT x.* FROM sessions x
                 WHERE x.entitlement_id = t.entitlement_id AND x.device_id = t.device_id
                 ORDER BY x.started_at DESC LIMIT 1
           ) s ON true
          WHERE t.username = $1 AND t.mac = $2::macaddr
            AND t.site_id = (SELECT id FROM sites WHERE slug = $3)
            AND t.authorised_at IS NOT NULL
          LIMIT 1",
    )
    .bind(username)
    .bind(&mac)
    .bind(site_slug)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    let entitlement_id: Uuid = row.try_get("entitlement_id")?;
    let totals = sqlx::query(
        "SELECT COALESCE(sum(bytes_in), 0)::bigint  AS bytes_in,
                COALESCE(sum(bytes_out), 0)::bigint AS bytes_out,
                COALESCE(sum(active_seconds), 0)::bigint AS active_seconds
           FROM sessions WHERE entitlement_id = $1",
    )
    .bind(entitlement_id)
    .fetch_one(&mut *tx)
    .await?;

    let plan: entitlement::Plan = serde_json::from_value(row.try_get("plan_snapshot")?)
        .map_err(|e| AppError::Internal(format!("stored plan snapshot is unreadable: {e}")))?;
    tx.commit().await?;

    Ok(UsageView {
        plan: row.try_get("plan_name")?,
        kind: match plan.kind {
            entitlement::PlanKind::Time => "time",
            entitlement::PlanKind::Data => "data",
            entitlement::PlanKind::Hybrid => "hybrid",
        }
        .to_string(),
        status: row.try_get("status")?,
        access_code: row.try_get("access_code")?,
        online: row.try_get("online")?,
        device_class: row.try_get("device_class")?,
        os_family: row.try_get("os_family")?,
        hostname: row.try_get("hostname")?,
        ssid: row.try_get("ssid")?,
        ip: row.try_get("ip")?,
        started_at: row.try_get("started_at")?,
        last_update_at: row.try_get("last_update_at")?,
        remaining_active_seconds: row.try_get::<Option<i32>, _>("remaining_active_seconds")?.map(i64::from),
        remaining_bytes: row.try_get("remaining_bytes")?,
        expires_at: row.try_get("expires_at")?,
        session_active_seconds: row.try_get("active_seconds")?,
        session_bytes_in: row.try_get("bytes_in")?,
        session_bytes_out: row.try_get("bytes_out")?,
        total_active_seconds: totals.try_get("active_seconds")?,
        total_bytes_in: totals.try_get("bytes_in")?,
        total_bytes_out: totals.try_get("bytes_out")?,
        down_kbps: plan.speed.down_kbps,
        up_kbps: plan.speed.up_kbps,
        device_limit: plan.device_limit,
    })
}
