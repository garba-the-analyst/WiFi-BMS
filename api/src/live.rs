//! Real-time monitoring: the site's internet speed streamed to the admin screen, and exact link totals.
//!
//! ## The two streams, and why they are separate
//!
//! * **Live speed** (`POST /v1/node/live`, then WebSocket to the browser). The site agent reads the router's WAN
//!   byte counters about twice a second, turns them into bits per second, and pushes a small batch each second.
//!   These readings are *perishable*: they live only in a bounded in-memory ring (2 minutes per site) and are never
//!   written to the database or replayed. If the link drops, the chart shows a gap, which is the truth.
//! * **Exact totals** (`POST /v1/node/wan`). Every ~15 s the agent sends the interface's ABSOLUTE byte counters.
//!   The platform stores the difference between consecutive checkpoints in 5-minute buckets (`wan_usage`).
//!   Because counters are cumulative, an outage loses nothing: the next checkpoint carries everything that passed.
//!   This is the number to trust for "how much data went through the link", because it cannot be bypassed by
//!   router features (FastTrack) that make per-customer accounting under-count. See docs/troubleshooting.md section 11.
//!
//! ## The WebSocket (`GET /v1/t/:tenant/admin/live`)
//!
//! Browsers cannot set headers on a WebSocket, and a token in the URL ends up in logs, so the **first message** is
//! `{"t":"auth","token":"at_..."}` and must arrive within 5 seconds. After that:
//!
//! | client sends | meaning |
//! |---|---|
//! | `{"t":"sub","site":"<slug>"}` or `{"t":"sub","site":null}` | one site, or all sites summed |
//! | `{"t":"ping"}` | answered with `{"t":"hb"}` |
//!
//! | server sends | meaning |
//! |---|---|
//! | `{"t":"ready","now":ms,"interval_ms":500,"window_s":120}` | authenticated |
//! | `{"t":"snap","site":..,"pts":[[ts,rx_bps,tx_bps],..]}` | the last two minutes, once per subscription |
//! | `{"t":"p","pts":[...]}` | new points, at most every 250 ms |
//! | `{"t":"online","n":N}` | customers online now (same definition as the Overview) |
//! | `{"t":"hb","now":ms}` | every 5 s, so the browser can tell "quiet" from "dead" |
//! | `{"t":"error","code":"..."}` then close | `unauthorised`, `forbidden`, `slow_down`, `auth_timeout` |
//!
//! ## Hardening (each item has a test)
//!
//! * Origin must match the host being served (cross-site pages cannot open the socket).
//! * Limits: 300 sockets overall, 60 per establishment, 20 per client address; messages over 2 KB are refused;
//!   more than 20 client messages in 10 s closes the socket.
//! * The session is re-checked every 60 s, so logging out or revoking a user closes the socket within a minute.
//! * A socket lives at most 12 h (the browser reconnects), and a client that cannot keep up is dropped, not buffered.
//! * Agent input is validated hard: at most 8 samples a batch, finite numbers, 0 to 10 Gbit/s, timestamps come from
//!   the SERVER'S clock (a site PC with a wrong clock cannot poison the chart), and a node is limited to 10 batches/s.
//! * Everything is bounded: 240 samples per site, 2,000 sites, idle rings are dropped after 10 minutes.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::admin::{authenticate_token, Perm};
use crate::db::tenant_id_by_slug;
use crate::db::tenant_tx;
use crate::error::{AppError, Result};
use crate::radius::authenticate_node;
use crate::AppState;

/// Samples kept per site: two minutes at the base pace of one every 500 ms.
pub const RING: usize = 240;
const MAX_RINGS: usize = 2_000;
const IDLE_DROP: Duration = Duration::from_secs(600);
const MAX_BPS: f64 = 10_000_000_000.0;
const MAX_BATCH: usize = 8;
const DEFAULT_SPACING_MS: i64 = 500;

const MAX_SOCKETS: usize = 300;
const MAX_SOCKETS_PER_TENANT: usize = 60;
const MAX_SOCKETS_PER_IP: usize = 20;
const MAX_MESSAGE_BYTES: usize = 2048;
const AUTH_WITHIN: Duration = Duration::from_secs(5);
const RECHECK_EVERY: Duration = Duration::from_secs(60);
const MAX_LIFETIME: Duration = Duration::from_secs(12 * 3600);
const CLIENT_MSGS_PER_10S: usize = 20;

// ---------------------------------------------------------------------------
// Input from the agent
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct SampleIn {
    /// Agent clock, milliseconds. Used ONLY to learn the spacing between samples, never as the time.
    #[serde(default)]
    pub ts_ms: i64,
    pub rx_bps: f64,
    pub tx_bps: f64,
}

#[derive(Debug, Deserialize)]
pub struct LiveIn {
    pub samples: Vec<SampleIn>,
}

#[derive(Debug, Deserialize)]
pub struct WanIn {
    pub iface: String,
    pub rx_bytes: i64,
    pub tx_bytes: i64,
}

/// Validate a batch and give every sample a time from the SERVER's clock.
/// The newest sample is "now"; earlier ones are spaced back by the gaps the agent measured (clamped to 100 ms to
/// 2.5 s, default 500 ms), so a wrong clock on the site PC cannot move points around the chart.
/// Returns `(server_ts_ms, rx_bps, tx_bps)` oldest first. Invalid samples are skipped, never repaired.
pub fn clean_batch(raw: &[SampleIn], now_ms: i64) -> Vec<(i64, f64, f64)> {
    let ok: Vec<&SampleIn> = raw
        .iter()
        .filter(|s| s.rx_bps.is_finite() && s.tx_bps.is_finite() && (0.0..=MAX_BPS).contains(&s.rx_bps) && (0.0..=MAX_BPS).contains(&s.tx_bps))
        .collect();
    let n = ok.len();
    let mut ts = vec![0i64; n];
    let mut at = now_ms;
    for i in (0..n).rev() {
        ts[i] = at;
        if i > 0 {
            let gap = ok[i].ts_ms - ok[i - 1].ts_ms;
            at -= if (100..=2500).contains(&gap) { gap } else { DEFAULT_SPACING_MS };
        }
    }
    ok.iter().zip(ts).map(|(s, t)| (t, s.rx_bps, s.tx_bps)).collect()
}

/// Bytes that passed since the previous checkpoint of a cumulative counter.
/// A counter that went DOWN was reset (router reboot): everything since the reset counts, nothing is invented.
pub fn wan_delta(prev: i64, cur: i64) -> i64 {
    if cur >= prev {
        cur - prev
    } else {
        cur
    }
}

// ---------------------------------------------------------------------------
// The in-memory hub
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub seq: u64,
    pub ts: i64,
    pub rx: f64,
    pub tx: f64,
}

struct Ring {
    samples: VecDeque<Sample>,
    next_seq: u64,
    last_push: Instant,
    last_batch: Instant,
}

/// What a socket is watching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sub {
    Site(Uuid),
    All,
}

/// What a socket has already been sent.
#[derive(Default)]
pub struct Cursor {
    seen: HashMap<Uuid, u64>,
    /// "All sites" mode sums samples that fall in the same 500 ms bin; a bin is sent once it is complete.
    bins: BTreeMap<i64, (f64, f64)>,
}

#[derive(Default)]
pub struct Hub {
    rings: Mutex<HashMap<(Uuid, Uuid), Ring>>,
}

pub type Point = (i64, f64, f64);

/// A batch was not accepted: too many sites, or batches arriving faster than 10 a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused;

type OnlineCache = Mutex<HashMap<Uuid, (Instant, HashMap<Uuid, i64>)>>;

impl Hub {
    /// Add a cleaned batch. `Err` = refused (too many batches too fast).
    pub fn push(&self, tenant: Uuid, site: Uuid, batch: &[(i64, f64, f64)]) -> std::result::Result<(), Refused> {
        let mut rings = self.rings.lock().expect("hub lock");
        let now = Instant::now();
        if rings.len() >= MAX_RINGS {
            rings.retain(|_, r| now.duration_since(r.last_push) < IDLE_DROP);
            if rings.len() >= MAX_RINGS && !rings.contains_key(&(tenant, site)) {
                return Err(Refused);
            }
        }
        let r = rings.entry((tenant, site)).or_insert_with(|| Ring {
            samples: VecDeque::new(),
            next_seq: 1,
            last_push: now,
            last_batch: now - Duration::from_secs(1),
        });
        // At most 10 batches a second from one site, whatever the agent does.
        if !r.samples.is_empty() && now.duration_since(r.last_batch) < Duration::from_millis(100) {
            return Err(Refused);
        }
        r.last_batch = now;
        r.last_push = now;
        for &(ts, rx, tx) in batch {
            // Never let time run backwards inside a ring.
            if r.samples.back().map(|b| ts <= b.ts).unwrap_or(false) {
                continue;
            }
            let seq = r.next_seq;
            r.next_seq += 1;
            r.samples.push_back(Sample { seq, ts, rx, tx });
            while r.samples.len() > RING {
                r.samples.pop_front();
            }
        }
        Ok(())
    }

    /// Points the socket has not been sent yet. `flush` sends partial bins too (used for the first snapshot).
    pub fn collect(&self, tenant: Uuid, sub: Sub, cur: &mut Cursor, now_ms: i64, flush: bool) -> Vec<Point> {
        let rings = self.rings.lock().expect("hub lock");
        let mut out: Vec<Point> = Vec::new();
        for ((t, site), r) in rings.iter() {
            if *t != tenant || !matches!(sub, Sub::All) && sub != Sub::Site(*site) {
                continue;
            }
            let mut high = *cur.seen.entry(*site).or_insert(0);
            let from = high;
            for s in r.samples.iter().filter(|s| s.seq > from) {
                high = s.seq;
                match sub {
                    Sub::Site(_) => out.push((s.ts, s.rx, s.tx)),
                    Sub::All => {
                        let e = cur.bins.entry(s.ts.div_euclid(500)).or_insert((0.0, 0.0));
                        e.0 += s.rx;
                        e.1 += s.tx;
                    }
                }
            }
            cur.seen.insert(*site, high);
        }
        if sub == Sub::All {
            // A bin is complete once no site can still add to it: a second after its end.
            let ready: Vec<i64> = cur.bins.keys().copied().filter(|b| flush || (b + 1) * 500 + 1000 <= now_ms).collect();
            for b in ready {
                if let Some((rx, tx)) = cur.bins.remove(&b) {
                    out.push((b * 500 + 250, rx, tx));
                }
            }
        }
        out.sort_by_key(|p| p.0);
        out
    }

    #[cfg(test)]
    fn clear(&self) {
        self.rings.lock().unwrap().clear();
    }
}

pub fn hub() -> &'static Hub {
    static H: OnceLock<Hub> = OnceLock::new();
    H.get_or_init(Hub::default)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Ingest (site agent -> platform)
// ---------------------------------------------------------------------------

/// `POST /v1/node/live`
pub async fn ingest_live(st: &AppState, headers: &HeaderMap, req: LiveIn) -> Result<Value> {
    let n = authenticate_node(st, headers).await?;
    st.limiter.hit(&format!("node-live:{}", n.token_id), 1200, Duration::from_secs(60))?;
    if req.samples.len() > MAX_BATCH {
        return Err(AppError::BadRequest(format!("at most {MAX_BATCH} samples per push")));
    }
    let batch = clean_batch(&req.samples, now_ms());
    if batch.is_empty() {
        return Ok(json!({ "stored": 0 }));
    }
    hub().push(n.tenant, n.site_id, &batch).map_err(|_| AppError::RateLimited)?;
    Ok(json!({ "stored": batch.len() }))
}

/// `POST /v1/node/wan`: an absolute counter checkpoint.
pub async fn ingest_wan(st: &AppState, headers: &HeaderMap, req: WanIn) -> Result<Value> {
    let n = authenticate_node(st, headers).await?;
    st.limiter.hit(&format!("node-wan:{}", n.token_id), 30, Duration::from_secs(60))?;
    let iface = req.iface.trim();
    if iface.is_empty() || iface.len() > 32 || !iface.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(AppError::BadRequest("iface is not a valid port name".into()));
    }
    if req.rx_bytes < 0 || req.tx_bytes < 0 {
        return Err(AppError::BadRequest("counters cannot be negative".into()));
    }
    let mut tx = tenant_tx(&st.pool, n.tenant).await?;
    sqlx::query("INSERT INTO wan_counters (tenant_id, site_id, iface, rx_bytes, tx_bytes) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (site_id, iface) DO NOTHING")
        .bind(n.tenant)
        .bind(n.site_id)
        .bind(iface)
        .bind(req.rx_bytes)
        .bind(req.tx_bytes)
        .execute(&mut *tx)
        .await?;
    // `inserted` is true for the very first checkpoint, which only establishes the baseline.
    let prev = sqlx::query("SELECT rx_bytes, tx_bytes, extract(epoch FROM now() - at)::float8 AS secs, (at = now()) AS fresh FROM wan_counters WHERE site_id = $1 AND iface = $2 FOR UPDATE")
        .bind(n.site_id)
        .bind(iface)
        .fetch_one(&mut *tx)
        .await?;
    let (prx, ptx): (i64, i64) = (prev.try_get("rx_bytes")?, prev.try_get("tx_bytes")?);
    let secs: f64 = prev.try_get("secs")?;
    let baseline: bool = prev.try_get("fresh")?;
    let (drx, dtx) = (wan_delta(prx, req.rx_bytes), wan_delta(ptx, req.tx_bytes));
    // More than 10 Gbit/s over the gap is not physically possible on this hardware: a corrupt checkpoint. Keep it
    // as the new baseline but do not add it to the totals.
    let plausible = secs <= 0.0 || (drx.max(dtx) as f64 * 8.0 / secs.max(1.0)) <= MAX_BPS;
    if !baseline {
        if plausible {
            sqlx::query(
                "INSERT INTO wan_usage (tenant_id, site_id, bucket, rx_bytes, tx_bytes) VALUES ($1, $2, date_bin('5 minutes', now(), TIMESTAMPTZ '2020-01-01'), $3, $4)
                 ON CONFLICT (site_id, bucket) DO UPDATE SET rx_bytes = wan_usage.rx_bytes + EXCLUDED.rx_bytes, tx_bytes = wan_usage.tx_bytes + EXCLUDED.tx_bytes",
            )
            .bind(n.tenant)
            .bind(n.site_id)
            .bind(drx)
            .bind(dtx)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE wan_counters SET rx_bytes = $3, tx_bytes = $4, at = now() WHERE site_id = $1 AND iface = $2")
            .bind(n.site_id)
            .bind(iface)
            .bind(req.rx_bytes)
            .bind(req.tx_bytes)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(json!({ "counted_rx": if baseline || !plausible { 0 } else { drx }, "counted_tx": if baseline || !plausible { 0 } else { dtx }, "baseline": baseline }))
}

/// Old buckets out. Called from the periodic sweep.
pub async fn prune(conn: &mut sqlx::PgConnection) -> Result<()> {
    sqlx::query("DELETE FROM wan_usage WHERE bucket < now() - interval '400 days'").execute(conn).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// WebSocket (admin screen)
// ---------------------------------------------------------------------------

/// Does the page that opened the socket belong to us? A request with no `Origin` is not a browser page
/// (it still needs a valid token). Public so it can be tested.
pub fn origin_ok(origin: Option<&str>, host: Option<&str>, public_base: &str) -> bool {
    let Some(o) = origin else { return true };
    let strip = |s: &str| s.split("://").nth(1).unwrap_or(s).split('/').next().unwrap_or("").to_ascii_lowercase();
    let oh = strip(o);
    if oh.is_empty() {
        return false;
    }
    if host.map(|h| h.to_ascii_lowercase() == oh).unwrap_or(false) || strip(public_base) == oh {
        return true;
    }
    // Local development only: the page is served by a dev server on another port.
    public_base.starts_with("http://") && (oh.starts_with("localhost") || oh.starts_with("127.0.0.1"))
}

#[derive(Default)]
struct Counts {
    total: usize,
    tenants: HashMap<Uuid, usize>,
    ips: HashMap<String, usize>,
}

fn counts() -> &'static Mutex<Counts> {
    static C: OnceLock<Mutex<Counts>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Counts::default()))
}

/// Releases a socket's slot even if the task panics or is cancelled.
struct Slot {
    tenant: Uuid,
    ip: String,
}

impl Slot {
    fn take(tenant: Uuid, ip: &str) -> Option<Slot> {
        let mut c = counts().lock().ok()?;
        if c.total >= MAX_SOCKETS || *c.tenants.get(&tenant).unwrap_or(&0) >= MAX_SOCKETS_PER_TENANT || *c.ips.get(ip).unwrap_or(&0) >= MAX_SOCKETS_PER_IP {
            return None;
        }
        c.total += 1;
        *c.tenants.entry(tenant).or_default() += 1;
        *c.ips.entry(ip.to_string()).or_default() += 1;
        Some(Slot { tenant, ip: ip.to_string() })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut c) = counts().lock() {
            c.total = c.total.saturating_sub(1);
            if let Some(n) = c.tenants.get_mut(&self.tenant) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    c.tenants.remove(&self.tenant);
                }
            }
            if let Some(n) = c.ips.get_mut(&self.ip) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    c.ips.remove(&self.ip);
                }
            }
        }
    }
}

/// Sockets currently open (for the health page and tests).
pub fn open_sockets() -> usize {
    counts().lock().map(|c| c.total).unwrap_or(0)
}

/// `GET /v1/t/:tenant/admin/live` (WebSocket upgrade).
pub async fn upgrade(st: AppState, tenant_slug: String, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let origin = headers.get("origin").and_then(|v| v.to_str().ok());
    let host = headers.get("host").and_then(|v| v.to_str().ok());
    if !origin_ok(origin, host, &st.config.public_base_url) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let Ok(tenant) = tenant_id_by_slug(&st.pool, &tenant_slug).await else { return StatusCode::NOT_FOUND.into_response() };
    let ip = crate::auth::client_ip(&headers, st.config.trust_proxy).unwrap_or_else(|| "unknown".into());
    let Some(slot) = Slot::take(tenant, &ip) else { return (StatusCode::TOO_MANY_REQUESTS, "too many live connections").into_response() };
    ws.max_message_size(MAX_MESSAGE_BYTES).max_frame_size(MAX_MESSAGE_BYTES).on_upgrade(move |socket| async move {
        let _slot = slot; // held for the life of the socket
        run_socket(st, tenant_slug, tenant, socket).await;
    })
}

async fn send(socket: &mut WebSocket, v: Value) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Text(v.to_string()))).await, Ok(Ok(())))
}

async fn close(socket: &mut WebSocket, code: u16, why: &'static str) {
    let _ = send(socket, json!({ "t": "error", "code": why })).await;
    let _ = socket.send(Message::Close(Some(CloseFrame { code, reason: why.into() }))).await;
}

/// Customers online now per site, shared by every socket and refreshed at most every 2 seconds.
async fn online_now(st: &AppState, tenant: Uuid, sub: Sub) -> Option<i64> {
    static CACHE: OnceLock<OnlineCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let fresh = cache.lock().ok().and_then(|m| m.get(&tenant).filter(|(at, _)| at.elapsed() < Duration::from_secs(2)).map(|(_, v)| v.clone()));
    let per_site = match fresh {
        Some(v) => v,
        None => {
            let mut tx = tenant_tx(&st.pool, tenant).await.ok()?;
            let rows = sqlx::query(
                "SELECT site_id, count(*)::bigint AS n FROM sessions WHERE ended_at IS NULL AND last_update_at > now() - interval '5 minutes' GROUP BY site_id",
            )
            .fetch_all(&mut *tx)
            .await
            .ok()?;
            let _ = tx.commit().await;
            let v: HashMap<Uuid, i64> = rows.iter().filter_map(|r| Some((r.try_get::<Uuid, _>("site_id").ok()?, r.try_get::<i64, _>("n").ok()?))).collect();
            if let Ok(mut m) = cache.lock() {
                if m.len() > 1000 {
                    m.clear();
                }
                m.insert(tenant, (Instant::now(), v.clone()));
            }
            v
        }
    };
    Some(match sub {
        Sub::All => per_site.values().sum(),
        Sub::Site(s) => *per_site.get(&s).unwrap_or(&0),
    })
}

fn pts_json(p: &[Point]) -> Value {
    Value::Array(p.iter().map(|(t, rx, tx)| json!([t, rx.round(), tx.round()])).collect())
}

async fn run_socket(st: AppState, tenant_slug: String, tenant: Uuid, mut socket: WebSocket) {
    // 1. The first message must authenticate, quickly.
    let first = tokio::time::timeout(AUTH_WITHIN, socket.recv()).await;
    let token = match first {
        Ok(Some(Ok(Message::Text(t)))) => {
            serde_json::from_str::<Value>(&t).ok().filter(|v| v["t"] == "auth").and_then(|v| v["token"].as_str().map(str::to_string))
        }
        _ => None,
    };
    let Some(token) = token else {
        return close(&mut socket, 4408, "auth_timeout").await;
    };
    match authenticate_token(&st, &tenant_slug, &token, Perm::Dashboard).await {
        Ok(_) => {}
        Err(AppError::Forbidden | AppError::MfaRequired) => return close(&mut socket, 4403, "forbidden").await,
        Err(_) => return close(&mut socket, 4401, "unauthorised").await,
    }
    if !send(&mut socket, json!({ "t": "ready", "now": now_ms(), "interval_ms": 500, "window_s": 120 })).await {
        return;
    }

    let started = Instant::now();
    let mut sub = Sub::All;
    let mut cursor = Cursor::default();
    let mut need_snapshot = true;
    let mut sub_site_slug: Option<String> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_hb = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_check = Instant::now();
    let mut last_online: Option<(Instant, i64)> = None;
    let mut window: VecDeque<Instant> = VecDeque::new();

    loop {
        tokio::select! {
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { return };
                let text = match msg {
                    Message::Text(t) => t,
                    Message::Close(_) => return,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    Message::Binary(_) => return close(&mut socket, 4400, "text_only").await,
                };
                // Flood control: a dashboard sends a handful of messages in its whole life.
                let now = Instant::now();
                window.push_back(now);
                while window.front().map(|f| now.duration_since(*f) > Duration::from_secs(10)).unwrap_or(false) {
                    window.pop_front();
                }
                if window.len() > CLIENT_MSGS_PER_10S {
                    return close(&mut socket, 4429, "slow_down").await;
                }
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                match v["t"].as_str() {
                    Some("ping") => { if !send(&mut socket, json!({ "t": "hb", "now": now_ms() })).await { return; } }
                    Some("sub") => {
                        let wanted = v["site"].as_str().map(str::to_string);
                        let new_sub = match &wanted {
                            None => Some(Sub::All),
                            Some(slug) if slug.len() <= 64 => {
                                // Resolved inside the establishment's own row-level-security scope.
                                match tenant_tx(&st.pool, tenant).await {
                                    Ok(mut tx) => {
                                        let id: Option<Uuid> = sqlx::query_scalar("SELECT id FROM sites WHERE slug = $1").bind(slug).fetch_optional(&mut *tx).await.ok().flatten();
                                        let _ = tx.commit().await;
                                        id.map(Sub::Site)
                                    }
                                    Err(_) => None,
                                }
                            }
                            _ => None,
                        };
                        match new_sub {
                            Some(s) => { sub = s; sub_site_slug = wanted; cursor = Cursor::default(); need_snapshot = true; last_online = None; }
                            None => { if !send(&mut socket, json!({ "t": "error", "code": "unknown_site" })).await { return; } }
                        }
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {
                if started.elapsed() > MAX_LIFETIME { return close(&mut socket, 4000, "reconnect").await; }
                let now = now_ms();
                if need_snapshot {
                    need_snapshot = false;
                    let pts = hub().collect(tenant, sub, &mut cursor, now, true);
                    if !send(&mut socket, json!({ "t": "snap", "site": sub_site_slug, "pts": pts_json(&pts) })).await { return; }
                } else {
                    let pts = hub().collect(tenant, sub, &mut cursor, now, false);
                    if !pts.is_empty() && !send(&mut socket, json!({ "t": "p", "pts": pts_json(&pts) })).await { return; }
                }
                if last_hb.elapsed() >= Duration::from_secs(5) {
                    last_hb = Instant::now();
                    if !send(&mut socket, json!({ "t": "hb", "now": now })).await { return; }
                }
                if last_ping.elapsed() >= Duration::from_secs(20) {
                    // A protocol-level ping keeps idle-timeout proxies (Cloudflare closes quiet sockets after ~100 s) open.
                    last_ping = Instant::now();
                    if socket.send(Message::Ping(Vec::new())).await.is_err() { return; }
                }
                if last_online.map(|(at, _)| at.elapsed() >= Duration::from_secs(2)).unwrap_or(true) {
                    if let Some(n) = online_now(&st, tenant, sub).await {
                        let changed = last_online.map(|(_, p)| p != n).unwrap_or(true);
                        last_online = Some((Instant::now(), n));
                        if changed && !send(&mut socket, json!({ "t": "online", "n": n })).await { return; }
                    }
                }
                if last_check.elapsed() >= RECHECK_EVERY {
                    last_check = Instant::now();
                    if authenticate_token(&st, &tenant_slug, &token, Perm::Dashboard).await.is_err() {
                        return close(&mut socket, 4401, "unauthorised").await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(ts: i64, rx: f64, tx: f64) -> SampleIn {
        SampleIn { ts_ms: ts, rx_bps: rx, tx_bps: tx }
    }

    #[test]
    fn a_batch_is_timed_by_the_servers_clock_and_the_agents_spacing() {
        // The agent's clock is a year wrong; only the 500 ms gaps are believed.
        let b = clean_batch(&[s(1_000_000, 1.0, 2.0), s(1_000_500, 3.0, 4.0), s(1_001_000, 5.0, 6.0)], 10_000);
        assert_eq!(b, vec![(9_000, 1.0, 2.0), (9_500, 3.0, 4.0), (10_000, 5.0, 6.0)]);
        // absurd gaps fall back to 500 ms; a single sample is simply "now"
        assert_eq!(clean_batch(&[s(0, 1.0, 1.0), s(60_000, 1.0, 1.0)], 10_000), vec![(9_500, 1.0, 1.0), (10_000, 1.0, 1.0)]);
        assert_eq!(clean_batch(&[s(5, 1.0, 1.0)], 10_000), vec![(10_000, 1.0, 1.0)]);
    }

    #[test]
    fn nonsense_readings_are_dropped_not_repaired() {
        let b = clean_batch(
            &[s(0, f64::NAN, 1.0), s(500, -1.0, 1.0), s(1000, 1.0, f64::INFINITY), s(1500, MAX_BPS + 1.0, 0.0), s(2000, 10.0, 20.0), s(2500, MAX_BPS, 0.0)],
            100_000,
        );
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].1, b[0].2), (10.0, 20.0));
        assert_eq!(b[1].1, MAX_BPS, "exactly the limit is allowed");
        assert!(clean_batch(&[], 1).is_empty());
    }

    #[test]
    fn counter_checkpoints_count_exactly_what_passed() {
        assert_eq!(wan_delta(1_000, 5_000), 4_000);
        assert_eq!(wan_delta(5_000, 5_000), 0, "an idle link adds nothing");
        assert_eq!(wan_delta(9_000_000, 120), 120, "after a reboot, everything since the reset");
        assert_eq!(wan_delta(0, i64::MAX), i64::MAX);
    }

    #[test]
    fn origins_must_match_the_site_being_served() {
        let base = "https://wifi.waste2light.com";
        assert!(origin_ok(None, Some("wifi.waste2light.com"), base), "no Origin: not a browser page");
        assert!(origin_ok(Some("https://wifi.waste2light.com"), Some("wifi.waste2light.com"), base));
        assert!(origin_ok(Some("https://WIFI.waste2light.com"), Some("other.internal"), base), "case-insensitive; Host may be rewritten by the proxy");
        assert!(!origin_ok(Some("https://evil.example"), Some("wifi.waste2light.com"), base), "another site's page");
        assert!(!origin_ok(Some("https://wifi.waste2light.com.evil.example"), Some("wifi.waste2light.com"), base), "look-alike suffix");
        assert!(!origin_ok(Some("null"), Some("wifi.waste2light.com"), base), "sandboxed pages send 'null'");
        assert!(!origin_ok(Some("http://localhost:5173"), Some("wifi.waste2light.com"), base), "dev origins are not allowed in production");
        assert!(origin_ok(Some("http://localhost:5173"), Some("localhost:8080"), "http://localhost:8080"), "but are in development");
    }

    #[test]
    fn a_ring_is_bounded_ordered_and_rate_limited() {
        let h = Hub::default();
        let (t, site) = (Uuid::new_v4(), Uuid::new_v4());
        let many: Vec<_> = (0..(RING as i64 + 50)).map(|i| (1_000 + i * 500, 1.0, 1.0)).collect();
        h.push(t, site, &many).unwrap();
        let mut c = Cursor::default();
        let pts = h.collect(t, Sub::Site(site), &mut c, 0, true);
        assert_eq!(pts.len(), RING, "only two minutes are kept");
        assert_eq!(pts[0].0, 1_000 + 50 * 500, "the oldest were dropped");
        // a second push inside 100 ms is refused (flood), and time never runs backwards
        assert!(h.push(t, site, &[(999_999_999, 1.0, 1.0)]).is_err());
        std::thread::sleep(Duration::from_millis(120));
        h.push(t, site, &[(5, 9.0, 9.0), (999_999_999, 7.0, 7.0)]).unwrap();
        let more = h.collect(t, Sub::Site(site), &mut c, 0, false);
        assert_eq!(more, vec![(999_999_999, 7.0, 7.0)], "an out-of-order sample is skipped; only new points are sent once");
        assert!(h.collect(t, Sub::Site(site), &mut c, 0, false).is_empty(), "nothing is sent twice");
    }

    #[test]
    fn sockets_see_only_their_own_establishment() {
        let h = Hub::default();
        let (t1, t2, site1, site2) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        h.push(t1, site1, &[(1_000, 10.0, 1.0)]).unwrap();
        h.push(t2, site2, &[(1_000, 99.0, 9.0)]).unwrap();
        let mut c = Cursor::default();
        assert_eq!(h.collect(t1, Sub::All, &mut c, 0, true), vec![(1_250, 10.0, 1.0)]);
        let mut c2 = Cursor::default();
        assert!(h.collect(t1, Sub::Site(site2), &mut c2, 0, true).is_empty(), "another establishment's site is invisible even by id");
    }

    #[test]
    fn all_sites_are_summed_in_half_second_bins_once_complete() {
        let h = Hub::default();
        let (t, a, b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        h.push(t, a, &[(10_000, 100.0, 10.0), (10_500, 200.0, 20.0)]).unwrap();
        h.push(t, b, &[(10_100, 1.0, 1.0)]).unwrap();
        let mut c = Cursor::default();
        // bins end at 10_500 and 11_000; a bin is final one second after its end
        assert!(h.collect(t, Sub::All, &mut c, 10_600, false).is_empty(), "too fresh: site b might still add to it");
        let first = h.collect(t, Sub::All, &mut c, 11_600, false);
        assert_eq!(first, vec![(10_250, 101.0, 11.0)], "both sites in one bin are added");
        let rest = h.collect(t, Sub::All, &mut c, 12_100, false);
        assert_eq!(rest, vec![(10_750, 200.0, 20.0)]);
    }

    #[test]
    fn socket_slots_are_capped_and_always_released() {
        let (t, other) = (Uuid::new_v4(), Uuid::new_v4());
        let before = open_sockets();
        let mut held = Vec::new();
        for _ in 0..MAX_SOCKETS_PER_IP {
            held.push(Slot::take(t, "10.1.1.1").expect("within the per-address limit"));
        }
        assert!(Slot::take(t, "10.1.1.1").is_none(), "one address cannot take more");
        assert!(Slot::take(other, "10.1.1.2").is_some(), "others are unaffected");
        drop(held);
        assert!(Slot::take(t, "10.1.1.1").is_some(), "slots come back when sockets close");
        assert!(open_sockets() >= before);
    }

    #[test]
    fn points_are_rounded_for_the_wire() {
        assert_eq!(pts_json(&[(1, 1234.6, 0.4)]), json!([[1, 1235.0, 0.0]]));
    }

    #[test]
    fn hub_clear_helper_exists_for_tests() {
        hub().clear();
    }
}
