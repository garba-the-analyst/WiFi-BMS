//! Per-site traffic: who talked to what, when, and how many bytes. The site agent sends summaries of the
//! conversations the router saw (source, destination, port, protocol, bytes, packets); staff read them
//! per site. No page contents are ever stored.

use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::Value;

use crate::admin::{authenticate, site_clause, Perm};
use crate::db::tenant_tx;
use crate::error::{AppError, Result};
use crate::radius::authenticate_node;
use crate::AppState;

const MAX_FLOWS: usize = 2000;
pub const FLOW_DAYS: i32 = 14;

#[derive(Debug, Deserialize)]
pub struct FlowIn {
    pub src_ip: String,
    #[serde(default)]
    pub src_mac: Option<String>,
    pub dst_ip: String,
    #[serde(default)]
    pub dst_port: Option<i32>,
    #[serde(default)]
    pub proto: Option<String>,
    #[serde(default)]
    pub bytes: i64,
    #[serde(default)]
    pub packets: i64,
    /// Seconds since 1970; defaults to now. Not accepted from the future or older than the retention window.
    #[serde(default)]
    pub ts: Option<i64>,
}
#[derive(Debug, Deserialize)]
pub struct FlowsIn {
    pub flows: Vec<FlowIn>,
}

fn ip_ok(s: &str) -> bool {
    s.parse::<std::net::IpAddr>().is_ok()
}

/// Site agent → platform. Authenticated by the site's node token, so a report can only land on its own site.
pub async fn ingest(st: &AppState, headers: &HeaderMap, req: FlowsIn) -> Result<Value> {
    let n = authenticate_node(st, headers).await?;
    st.limiter.hit(&format!("node-flows:{}", n.token_id), 60, std::time::Duration::from_secs(60))?;
    if req.flows.len() > MAX_FLOWS {
        return Err(AppError::BadRequest(format!("at most {MAX_FLOWS} flows per report")));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut tx = tenant_tx(&st.pool, n.tenant).await?;
    let mut stored = 0u64;
    for f in req.flows {
        if !ip_ok(f.src_ip.trim()) || !ip_ok(f.dst_ip.trim()) || f.bytes < 0 || f.packets < 0 {
            continue;
        }
        let ts = f.ts.filter(|t| *t <= now + 60 && *t > now - FLOW_DAYS as i64 * 86_400).unwrap_or(now);
        let proto = f.proto.as_deref().map(str::to_ascii_lowercase).filter(|p| ["tcp", "udp", "icmp"].contains(&p.as_str())).unwrap_or_else(|| "other".into());
        let port = f.dst_port.filter(|p| (0..=65535).contains(p));
        let mac = f.src_mac.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(|m| m.chars().take(17).collect::<String>());
        sqlx::query(
            "INSERT INTO net_flows (ts, tenant_id, site_id, src_ip, src_mac, dst_ip, dst_port, proto, bytes, packets)
             VALUES (to_timestamp($1), $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(ts as f64)
        .bind(n.tenant)
        .bind(n.site_id)
        .bind(f.src_ip.trim())
        .bind(mac)
        .bind(f.dst_ip.trim())
        .bind(port)
        .bind(proto)
        .bind(f.bytes)
        .bind(f.packets)
        .execute(&mut *tx)
        .await?;
        stored += 1;
    }
    tx.commit().await?;
    Ok(serde_json::json!({ "stored": stored }))
}

/// Delete flows past the retention window. Called from the periodic sweep.
pub async fn prune(conn: &mut sqlx::PgConnection) -> Result<()> {
    sqlx::query("DELETE FROM net_flows WHERE ts < now() - make_interval(days => $1)").bind(FLOW_DAYS).execute(conn).await?;
    Ok(())
}

/// Totals, top talkers, top destinations, protocols, a time series and the latest conversations,
/// for one site or all of them.
pub async fn summary(st: &AppState, tenant: &str, h: &HeaderMap, site: Option<&str>, range: Option<&str>) -> Result<Value> {
    let a = authenticate(st, tenant, h, Perm::Dashboard).await?;
    let (interval, bucket) = match range.unwrap_or("24h") {
        "1h" => ("1 hour", "minute"),
        "24h" => ("24 hours", "hour"),
        "7d" => ("7 days", "day"),
        _ => return Err(AppError::BadRequest("range must be 1h, 24h or 7d".into())),
    };
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let so = site_clause(&mut tx, site, "f.site_id").await?;
    let w = format!("f.ts > now() - interval '{interval}'{so}");
    let sql = format!(
        "SELECT jsonb_build_object(
           'totals', (SELECT jsonb_build_object('flows', count(*), 'bytes', COALESCE(sum(bytes), 0)::bigint, 'packets', COALESCE(sum(packets), 0)::bigint,
                             'talkers', count(DISTINCT src_ip)) FROM net_flows f WHERE {w}),
           'top_talkers', (SELECT COALESCE(jsonb_agg(t), '[]'::jsonb) FROM (
               SELECT f.src_ip, max(f.src_mac) AS mac, (SELECT c.hostname FROM net_clients c WHERE c.ip = f.src_ip ORDER BY c.seen_at DESC LIMIT 1) AS hostname,
                      sum(f.bytes)::bigint AS bytes, sum(f.packets)::bigint AS packets, count(*) AS flows
                 FROM net_flows f WHERE {w} GROUP BY f.src_ip ORDER BY 4 DESC LIMIT 15) t),
           'top_destinations', (SELECT COALESCE(jsonb_agg(t), '[]'::jsonb) FROM (
               SELECT f.dst_ip, f.dst_port, f.proto, sum(f.bytes)::bigint AS bytes, count(DISTINCT f.src_ip) AS talkers
                 FROM net_flows f WHERE {w} GROUP BY f.dst_ip, f.dst_port, f.proto ORDER BY 4 DESC LIMIT 15) t),
           'protocols', (SELECT COALESCE(jsonb_agg(t), '[]'::jsonb) FROM (
               SELECT f.proto, sum(f.bytes)::bigint AS bytes, count(*) AS flows FROM net_flows f WHERE {w} GROUP BY f.proto ORDER BY 2 DESC) t),
           'series', (SELECT COALESCE(jsonb_agg(t ORDER BY t.ts), '[]'::jsonb) FROM (
               SELECT date_trunc('{bucket}', f.ts) AS ts, sum(f.bytes)::bigint AS bytes FROM net_flows f WHERE {w} GROUP BY 1) t),
           'recent', (SELECT COALESCE(jsonb_agg(t), '[]'::jsonb) FROM (
               SELECT f.ts, s.name AS site, f.src_ip, f.src_mac, f.dst_ip, f.dst_port, f.proto, f.bytes, f.packets
                 FROM net_flows f JOIN sites s ON s.id = f.site_id WHERE {w} ORDER BY f.ts DESC LIMIT 100) t),
           'retention_days', {FLOW_DAYS})"
    );
    let v: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(v)
}
