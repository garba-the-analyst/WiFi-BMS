//! Live monitoring against a REAL PostgreSQL database and a REAL listening server (WebSocket needs a socket).
//! Covers: exact WAN totals from counter checkpoints, hardened agent input, and the browser socket
//! (auth message, snapshot + live points, tenant isolation, origin check, revoked sessions, limits).
//! Without `DATABASE_URL`/`ADMIN_DATABASE_URL` each test prints a notice and passes.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use platform_api::auth::sha256_hex;
use platform_api::http::router;
use platform_api::secrets::MasterKey;
use platform_api::{AppState, Config};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;
use uuid::Uuid;

const MASTER: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

struct World {
    admin: PgPool,
    state: AppState,
    slug: String,
    site: Uuid,
    node: String,
}

async fn world() -> Option<World> {
    let (Ok(app_url), Ok(admin_url)) = (std::env::var("DATABASE_URL"), std::env::var("ADMIN_DATABASE_URL")) else {
        eprintln!("NOTICE: DATABASE_URL / ADMIN_DATABASE_URL not set; skipping integration test");
        return None;
    };
    let app = PgPoolOptions::new().max_connections(8).connect(&app_url).await.unwrap();
    let admin = PgPoolOptions::new().max_connections(2).connect(&admin_url).await.unwrap();
    let slug = format!("l-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let tenant: Uuid = sqlx::query_scalar("INSERT INTO tenants (name, slug) VALUES ($1, $1) RETURNING id").bind(&slug).fetch_one(&admin).await.unwrap();
    let site: Uuid = sqlx::query_scalar("INSERT INTO sites (tenant_id, name, slug) VALUES ($1, 'Site 1', 'site-1') RETURNING id")
        .bind(tenant)
        .fetch_one(&admin)
        .await
        .unwrap();
    let node = format!("nt_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO node_tokens (tenant_id, site_id, name, token_hash) VALUES ($1, $2, 'test', $3)")
        .bind(tenant)
        .bind(site)
        .bind(sha256_hex(&node))
        .execute(&admin)
        .await
        .unwrap();
    let state = AppState {
        pool: app,
        gateway: Arc::new(platform_api::paystack::PaystackHttp::new()),
        master_key: MasterKey::from_hex(MASTER).unwrap(),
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
    Some(World { admin, state, slug, site, node })
}

impl World {
    async fn post(&self, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::post(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = router(self.state.clone()).oneshot(req).await.unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn get(&self, path: &str, token: &str) -> (StatusCode, Value) {
        let req = Request::get(format!("/v1/t/{}{}", self.slug, path)).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
        let resp = router(self.state.clone()).oneshot(req).await.unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn owner(&self) -> String {
        platform_api::admin::create_admin(&self.state, &self.slug, "o@x.test", "correct horse 42", "system_admin").await.unwrap();
        let req = Request::post(format!("/v1/t/{}/admin/login", self.slug))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "email": "o@x.test", "password": "correct horse 42" }).to_string()))
            .unwrap();
        let resp = router(self.state.clone()).oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&bytes).unwrap()["token"].as_str().unwrap().to_string()
    }
    /// Serve the real router on a local port; returns its address.
    async fn serve(&self) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(self.state.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn open(addr: std::net::SocketAddr, slug: &str, origin: Option<&str>) -> Result<Ws, Box<tokio_tungstenite::tungstenite::Error>> {
    let mut req = format!("ws://{addr}/v1/t/{slug}/admin/live").into_client_request().unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    tokio_tungstenite::connect_async(req).await.map(|(ws, _)| ws).map_err(Box::new)
}

/// Next JSON text message of type `t`, within `secs`.
async fn next_of(ws: &mut Ws, t: &str, secs: u64) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.checked_duration_since(tokio::time::Instant::now())?;
        match tokio::time::timeout(left, ws.next()).await {
            Ok(Some(Ok(Message::Text(s)))) => {
                if std::env::var("WS_DEBUG").is_ok() {
                    eprintln!("WS<- {s}");
                }
                let v: Value = serde_json::from_str(&s).unwrap();
                if v["t"] == t {
                    return Some(v);
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => return None,
        }
    }
}

#[tokio::test]
async fn counter_checkpoints_become_exact_totals_and_survive_resets() {
    let Some(w) = world().await else { return };
    let (s, v) = w.post("/v1/node/wan", &w.node, json!({ "iface": "ether1", "rx_bytes": 1_000, "tx_bytes": 500 })).await;
    assert_eq!((s, v["baseline"].clone()), (StatusCode::OK, json!(true)), "first checkpoint only sets the baseline: {v}");
    let (_, v) = w.post("/v1/node/wan", &w.node, json!({ "iface": "ether1", "rx_bytes": 301_000_000_i64, "tx_bytes": 2_500_500 })).await;
    assert_eq!((v["counted_rx"].clone(), v["counted_tx"].clone()), (json!(300_999_000_i64), json!(2_500_000)), "{v}");
    // router rebooted: counters restart from zero, only what passed since counts
    let (_, v) = w.post("/v1/node/wan", &w.node, json!({ "iface": "ether1", "rx_bytes": 7_000, "tx_bytes": 70 })).await;
    assert_eq!((v["counted_rx"].clone(), v["counted_tx"].clone()), (json!(7_000), json!(70)));
    let total: i64 =
        sqlx::query_scalar("SELECT COALESCE(sum(rx_bytes),0)::bigint FROM wan_usage WHERE site_id = $1").bind(w.site).fetch_one(&w.admin).await.unwrap();
    assert_eq!(total, 300_999_000 + 7_000, "300 MB of downloads are counted exactly, not 3 MB");

    // the Overview shows the exact figure beside the per-customer one
    let owner = w.owner().await;
    let (s, o) = w.get("/admin/overview?range=24h", &owner).await;
    assert_eq!(s, StatusCode::OK, "{o}");
    assert_eq!(o["wan_rx_bytes"], json!(300_999_000_i64 + 7_000));
    let (_, tr) = w.get("/admin/analytics/traffic?range=24h", &owner).await;
    assert_eq!(tr.as_array().unwrap().iter().map(|r| r["wan_rx"].as_i64().unwrap_or(0)).sum::<i64>(), 300_999_000 + 7_000);
}

#[tokio::test]
async fn agent_input_is_validated_and_needs_a_node_token() {
    let Some(w) = world().await else { return };
    assert_eq!(w.post("/v1/node/wan", "nt_nonsense", json!({ "iface": "ether1", "rx_bytes": 1, "tx_bytes": 1 })).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(w.post("/v1/node/live", "nt_nonsense", json!({ "samples": [] })).await.0, StatusCode::UNAUTHORIZED);
    for bad in [
        json!({ "iface": "", "rx_bytes": 1, "tx_bytes": 1 }),
        json!({ "iface": "a b;drop", "rx_bytes": 1, "tx_bytes": 1 }),
        json!({ "iface": "ether1", "rx_bytes": -5, "tx_bytes": 1 }),
    ] {
        assert_eq!(w.post("/v1/node/wan", &w.node, bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let nine: Vec<Value> = (0..9).map(|i| json!({ "ts_ms": i, "rx_bps": 1.0, "tx_bps": 1.0 })).collect();
    assert_eq!(w.post("/v1/node/live", &w.node, json!({ "samples": nine })).await.0, StatusCode::BAD_REQUEST, "more than 8 samples");
    let (s, v) = w.post("/v1/node/live", &w.node, json!({ "samples": [{ "ts_ms": 1, "rx_bps": 5e12, "tx_bps": 1.0 }] })).await;
    assert_eq!((s, v["stored"].clone()), (StatusCode::OK, json!(0)), "impossible speeds are dropped");
}

#[tokio::test]
async fn the_browser_socket_streams_only_its_own_establishments_points() {
    let Some(w) = world().await else { return };
    let owner = w.owner().await;
    let addr = w.serve().await;

    // another establishment's site is pushing too; this admin must never see it
    let other = world().await.unwrap();
    other.post("/v1/node/live", &other.node, json!({ "samples": [{ "ts_ms": 1, "rx_bps": 999999.0, "tx_bps": 1.0 }] })).await;

    assert_eq!(w.post("/v1/node/live", &w.node, json!({ "samples": [{ "ts_ms": 1, "rx_bps": 111000.0, "tx_bps": 2000.0 }] })).await.0, StatusCode::OK);

    let mut ws = open(addr, &w.slug, None).await.unwrap();
    ws.send(Message::Text(json!({ "t": "auth", "token": owner }).to_string())).await.unwrap();
    let ready = next_of(&mut ws, "ready", 5).await.expect("ready");
    assert_eq!(ready["interval_ms"], 500);
    ws.send(Message::Text(json!({ "t": "sub", "site": "site-1" }).to_string())).await.unwrap();
    // The server may send an "all sites" snapshot before it has read our subscription: wait for the one for site-1.
    let snap = loop {
        let m = next_of(&mut ws, "snap", 5).await.expect("snapshot");
        if m["site"] == "site-1" {
            break m;
        }
    };
    let pts = snap["pts"].as_array().unwrap();
    assert!(pts.iter().any(|p| p[1] == 111000.0), "own point is in the snapshot: {snap}");
    assert!(!snap.to_string().contains("999999"), "never another establishment's data");

    // a new reading arrives live, within a couple of seconds
    tokio::time::sleep(Duration::from_millis(150)).await;
    w.post("/v1/node/live", &w.node, json!({ "samples": [{ "ts_ms": 2, "rx_bps": 222000.0, "tx_bps": 3000.0 }] })).await;
    let live = next_of(&mut ws, "p", 3).await.expect("a live point");
    assert!(live["pts"].as_array().unwrap().iter().any(|p| p[1] == 222000.0), "{live}");
    assert!(next_of(&mut ws, "hb", 7).await.is_some(), "heartbeats flow so the browser can tell quiet from dead");

    // unknown site is refused politely, the socket stays open
    ws.send(Message::Text(json!({ "t": "sub", "site": "nope" }).to_string())).await.unwrap();
    assert_eq!(next_of(&mut ws, "error", 3).await.unwrap()["code"], "unknown_site");
}

#[tokio::test]
async fn the_socket_refuses_strangers() {
    let Some(w) = world().await else { return };
    let addr = w.serve().await;

    // cross-site pages cannot open it
    assert!(open(addr, &w.slug, Some("https://evil.example")).await.is_err(), "foreign Origin");

    // no auth message within 5 s
    let mut ws = open(addr, &w.slug, None).await.unwrap();
    let e = next_of(&mut ws, "error", 8).await.expect("auth_timeout");
    assert_eq!(e["code"], "auth_timeout");

    // wrong kinds of token
    for token in ["nt_whatever", "at_not_a_real_token", ""] {
        let mut ws = open(addr, &w.slug, None).await.unwrap();
        ws.send(Message::Text(json!({ "t": "auth", "token": token }).to_string())).await.unwrap();
        assert_eq!(next_of(&mut ws, "error", 3).await.unwrap()["code"], "unauthorised", "{token}");
    }
    // a valid token in the URL is NOT accepted: only the first message authenticates
    let owner = w.owner().await;
    let mut ws = open(addr, &format!("{}?token={owner}", w.slug), None).await;
    if let Ok(ws) = ws.as_mut() {
        assert!(next_of(ws, "ready", 2).await.is_none(), "URL tokens are ignored");
    }
}

#[tokio::test]
async fn a_logged_out_session_loses_its_socket_and_floods_are_cut() {
    let Some(w) = world().await else { return };
    let owner = w.owner().await;
    let addr = w.serve().await;

    // flood: more than 20 messages in 10 s
    let mut ws = open(addr, &w.slug, None).await.unwrap();
    ws.send(Message::Text(json!({ "t": "auth", "token": owner }).to_string())).await.unwrap();
    next_of(&mut ws, "ready", 5).await.unwrap();
    for _ in 0..30 {
        let _ = ws.send(Message::Text(json!({ "t": "ping" }).to_string())).await;
    }
    assert_eq!(next_of(&mut ws, "error", 5).await.map(|e| e["code"].clone()), Some(json!("slow_down")));

    // oversize message
    let mut ws = open(addr, &w.slug, None).await.unwrap();
    ws.send(Message::Text(json!({ "t": "auth", "token": owner }).to_string())).await.unwrap();
    next_of(&mut ws, "ready", 5).await.unwrap();
    let _ = ws.send(Message::Text("x".repeat(5000))).await;
    assert!(next_of(&mut ws, "hb", 3).await.is_none(), "an oversize frame ends the connection");

    // logging out closes the socket within the 60 s recheck window
    let mut ws = open(addr, &w.slug, None).await.unwrap();
    ws.send(Message::Text(json!({ "t": "auth", "token": owner }).to_string())).await.unwrap();
    next_of(&mut ws, "ready", 5).await.unwrap();
    sqlx::query("DELETE FROM admin_sessions WHERE tenant_id = (SELECT id FROM tenants WHERE slug = $1)").bind(&w.slug).execute(&w.admin).await.unwrap();
    let e = next_of(&mut ws, "error", 75).await.expect("closed after revoke");
    assert_eq!(e["code"], "unauthorised");
}
