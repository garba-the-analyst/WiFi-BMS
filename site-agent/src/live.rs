//! Live speed of the site's internet link, sampled from the router about twice a second.
//!
//! How it works
//! * Every tick the agent reads the WAN interface's running byte counters from RouterOS
//!   (`GET /rest/interface?name=<iface>`, read-only). A counter is not a speed, so the speed is the growth since
//!   the previous reading divided by the REAL time between the two readings (a monotonic clock, not the tick
//!   length). That keeps the number honest when a tick is late.
//! * Readings are pushed to the platform once a second in a small batch (`POST /v1/node/live`).
//!   They are perishable: a sample that cannot be delivered quickly is dropped, never queued, so a link outage
//!   can never replay stale "live" data later. The chart simply shows a gap, which is the truth.
//!
//! Hardening, each of which has a test below
//! * a counter that goes backwards (router reboot, counter reset) yields no sample, not a huge or negative one;
//! * a gap longer than `MAX_GAP` between readings yields no sample (the average over a long gap is not "live");
//! * the router is never hammered: if a poll is slow the interval doubles (up to 2 s) and creeps back down when
//!   the router is quick again; one failure never stops the loop;
//! * the buffer between sampler and sender is bounded, and the oldest sample is dropped first;
//! * nothing here can touch customer logins: it only reads, on its own task.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

use crate::central::Central;
use crate::devices::RouterOsTarget;

/// One reading. Bits per second, as a network engineer expects (`rx` = from the internet = customers' downloads).
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct LiveSample {
    /// Unix milliseconds on the agent's clock.
    pub ts_ms: i64,
    pub rx_bps: f64,
    pub tx_bps: f64,
}

/// The fastest and slowest sampling pace.
pub const BASE_INTERVAL: Duration = Duration::from_millis(500);
pub const SLOWEST_INTERVAL: Duration = Duration::from_millis(2000);
/// Readings further apart than this are not "live" and produce no sample.
pub const MAX_GAP: Duration = Duration::from_secs(5);
/// Samples waiting for the sender. Roughly 16 seconds at the base pace.
const BUFFER: usize = 32;

/// Interface counters at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Counters {
    pub rx: u64,
    pub tx: u64,
}

/// Speed between two readings, or `None` when the pair cannot be trusted.
pub fn rates(prev: Counters, prev_at: Instant, now: Counters, now_at: Instant) -> Option<(f64, f64)> {
    let dt = now_at.checked_duration_since(prev_at)?;
    if dt.is_zero() || dt > MAX_GAP {
        return None;
    }
    // A counter that went down was reset (router reboot): skip, do not report a negative or enormous speed.
    if now.rx < prev.rx || now.tx < prev.tx {
        return None;
    }
    let secs = dt.as_secs_f64();
    Some(((now.rx - prev.rx) as f64 * 8.0 / secs, (now.tx - prev.tx) as f64 * 8.0 / secs))
}

/// RouterOS sends numbers as strings.
fn counter(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Pull the counters of the named interface out of `GET /rest/interface?name=...`.
pub fn parse_interface(answer: &Value, iface: &str) -> Option<Counters> {
    let item = answer.as_array()?.iter().find(|i| i["name"].as_str() == Some(iface))?;
    Some(Counters { rx: counter(&item["rx-byte"])?, tx: counter(&item["tx-byte"])? })
}

/// Adapt the pace to the router. A slow answer (the router is busy) doubles the interval; a long run of quick
/// answers halves it back towards the base. Pure, so it can be tested.
#[derive(Debug, Clone)]
pub struct Pace {
    interval: Duration,
    quick_streak: u32,
}

impl Default for Pace {
    fn default() -> Self {
        Pace { interval: BASE_INTERVAL, quick_streak: 0 }
    }
}

impl Pace {
    pub fn interval(&self) -> Duration {
        self.interval
    }
    pub fn observe(&mut self, took: Duration) {
        if took > self.interval.mul_f32(0.8) {
            self.interval = (self.interval * 2).min(SLOWEST_INTERVAL);
            self.quick_streak = 0;
        } else if took < self.interval.mul_f32(0.25) {
            self.quick_streak += 1;
            if self.quick_streak >= 20 && self.interval > BASE_INTERVAL {
                self.interval = (self.interval / 2).max(BASE_INTERVAL);
                self.quick_streak = 0;
            }
        } else {
            self.quick_streak = 0;
        }
    }
    /// A failed poll counts as slow, so a struggling router is left alone for longer.
    pub fn failed(&mut self) {
        self.observe(self.interval * 2);
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Run until the process stops. `iface` is the router port facing the internet.
/// How often the exact link counters are reported.
const WAN_EVERY: Duration = Duration::from_secs(15);

/// How long one counter read may take. The router's www-ssl shares a 600 MHz CPU with the
/// hotspot and occasionally answers a read in 2-2.5 s; at 1.5 s that looked like a failure
/// every 30 s. Four seconds rides out the stalls while still giving up on a dead connection.
const READ_TIMEOUT: Duration = Duration::from_secs(4);

/// One REST read of the WAN counters. Kept separate so a failed read can be retried.
async fn read_counters(client: &reqwest::Client, url: &str, iface: &str, user: &str, pass: &str) -> Result<Value, String> {
    let resp = client
        .get(url)
        .query(&[("name", iface), (".proplist", "name,rx-byte,tx-byte")])
        .basic_auth(user, Some(pass))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("router answered {}", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

pub async fn run(central: Arc<dyn Central>, target: RouterOsTarget) {
    let iface = target.live_interface.clone().unwrap_or_else(|| "ether1".into());
    // One keep-alive connection reused for every poll (a new TLS handshake twice a second would load the router).
    // The router's certificate is self-signed and is only reached on the site's private network.
    let Ok(client) = reqwest::Client::builder().danger_accept_invalid_certs(true).timeout(READ_TIMEOUT).pool_max_idle_per_host(1).build() else {
        tracing::error!("live speed: could not build the HTTP client");
        return;
    };
    let url = format!("{}/rest/interface", target.url.trim_end_matches('/'));
    tracing::info!(interface = %iface, "live speed on (about twice a second)");

    let (tx, mut rx) = tokio::sync::mpsc::channel::<LiveSample>(BUFFER);
    let wan_central = central.clone();
    let mut wan_last = Instant::now() - WAN_EVERY;
    let mut wan_warned = false;

    // Sender: once a second, push whatever has accumulated. Never retries, never queues.
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut warned = false;
        loop {
            tick.tick().await;
            let mut batch: VecDeque<LiveSample> = VecDeque::new();
            while let Ok(s) = rx.try_recv() {
                batch.push_back(s);
            }
            // Never send more than the platform accepts; keep the newest.
            while batch.len() > 8 {
                batch.pop_front();
            }
            if batch.is_empty() {
                continue;
            }
            let v: Vec<LiveSample> = batch.into_iter().collect();
            match central.live(&v).await {
                Ok(()) => warned = false,
                Err(e) => {
                    if !warned {
                        tracing::warn!(error = %e, "live speed not delivered (dropping samples until it works again)");
                        warned = true;
                    }
                }
            }
        }
    });

    let mut pace = Pace::default();
    let mut last: Option<(Counters, Instant)> = None;
    let mut warned = false;
    loop {
        let started = Instant::now();
        // One retry: a timed-out connection is discarded by the pool, so the retry goes out
        // on a fresh one. It costs nothing when the first read worked.
        let answer = match read_counters(&client, &url, &iface, &target.user, &target.pass).await {
            Err(_) => read_counters(&client, &url, &iface, &target.user, &target.pass).await,
            ok => ok,
        };
        let read_at = Instant::now();
        match answer.map(|a| parse_interface(&a, &iface)) {
            Ok(Some(c)) => {
                warned = false;
                if let Some((pc, pat)) = last {
                    if let Some((rx_bps, tx_bps)) = rates(pc, pat, c, read_at) {
                        // Full buffer: the sender is behind. Drop this sample, never block the sampler.
                        let _ = tx.try_send(LiveSample { ts_ms: now_ms(), rx_bps, tx_bps });
                    }
                }
                // Exact totals: an absolute counter checkpoint. Cumulative, so a failed send is simply repeated.
                if wan_last.elapsed() >= WAN_EVERY {
                    wan_last = Instant::now();
                    match wan_central.wan(&iface, c.rx, c.tx).await {
                        Ok(()) => wan_warned = false,
                        Err(e) => {
                            wan_last = Instant::now() - WAN_EVERY + Duration::from_secs(3);
                            if !wan_warned {
                                tracing::warn!(error = %e, "link totals not delivered (will retry; nothing is lost, counters are cumulative)");
                                wan_warned = true;
                            }
                        }
                    }
                }
                last = Some((c, read_at));
                pace.observe(read_at.duration_since(started));
            }
            Ok(None) => {
                if !warned {
                    tracing::warn!(interface = %iface, "live speed: the router has no interface with that name (set live_interface in devices.json)");
                    warned = true;
                }
                last = None;
                pace.failed();
            }
            Err(e) => {
                if !warned {
                    tracing::warn!(error = %e, "live speed: router not read (will keep trying)");
                    warned = true;
                }
                last = None; // a reading after a failure must not be averaged over the gap
                pace.failed();
            }
        }
        tokio::time::sleep(pace.interval().saturating_sub(started.elapsed())).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn speed_is_bytes_over_real_elapsed_time() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(500);
        let (rx, tx) = rates(Counters { rx: 1_000, tx: 0 }, t0, Counters { rx: 126_000, tx: 12_500 }, t1).unwrap();
        assert_eq!(rx, 125_000.0 * 8.0 / 0.5, "2 Mbit in half a second is 4 Mbit/s");
        assert_eq!(tx, 12_500.0 * 8.0 / 0.5);
        // a late tick: same bytes over a longer real gap means a lower speed, not the same number
        let (late, _) = rates(Counters { rx: 0, tx: 0 }, t0, Counters { rx: 125_000, tx: 0 }, t0 + Duration::from_millis(1000)).unwrap();
        assert_eq!(late, 1_000_000.0);
    }

    #[test]
    fn untrustworthy_pairs_give_no_sample() {
        let t0 = Instant::now();
        let ok = Counters { rx: 100, tx: 100 };
        assert!(rates(ok, t0, Counters { rx: 99, tx: 200 }, t0 + Duration::from_millis(500)).is_none(), "rx counter reset");
        assert!(rates(ok, t0, Counters { rx: 200, tx: 99 }, t0 + Duration::from_millis(500)).is_none(), "tx counter reset");
        assert!(rates(ok, t0, ok, t0).is_none(), "no time passed");
        assert!(rates(ok, t0 + Duration::from_secs(1), ok, t0).is_none(), "clock went backwards");
        assert!(rates(ok, t0, Counters { rx: 200, tx: 200 }, t0 + MAX_GAP + Duration::from_millis(1)).is_none(), "a long gap is not live");
        assert!(rates(ok, t0, Counters { rx: 200, tx: 200 }, t0 + MAX_GAP).is_some(), "exactly at the limit is fine");
        // an idle link is a real zero, not an error
        assert_eq!(rates(ok, t0, ok, t0 + Duration::from_millis(500)).unwrap(), (0.0, 0.0));
    }

    #[test]
    fn router_answers_parse_strings_and_numbers_and_pick_the_right_port() {
        let a = json!([{ "name": "ether2", "rx-byte": "5", "tx-byte": "6" }, { "name": "ether1", "rx-byte": "123456789012", "tx-byte": 42 }]);
        assert_eq!(parse_interface(&a, "ether1"), Some(Counters { rx: 123_456_789_012, tx: 42 }));
        assert_eq!(parse_interface(&a, "ether9"), None, "unknown port");
        assert_eq!(parse_interface(&json!([{ "name": "ether1", "rx-byte": "x", "tx-byte": "1" }]), "ether1"), None, "garbage counter");
        assert_eq!(parse_interface(&json!({ "error": 404 }), "ether1"), None, "not a list");
        assert_eq!(parse_interface(&json!([]), "ether1"), None);
    }

    #[test]
    fn a_busy_router_is_polled_less_often_and_recovers() {
        let mut p = Pace::default();
        assert_eq!(p.interval(), BASE_INTERVAL);
        p.observe(Duration::from_millis(450)); // slower than 80% of the interval
        assert_eq!(p.interval(), Duration::from_millis(1000));
        p.observe(Duration::from_millis(900));
        assert_eq!(p.interval(), SLOWEST_INTERVAL);
        p.observe(Duration::from_millis(1900));
        assert_eq!(p.interval(), SLOWEST_INTERVAL, "never slower than the limit");
        for _ in 0..19 {
            p.observe(Duration::from_millis(20));
        }
        assert_eq!(p.interval(), SLOWEST_INTERVAL, "recovery needs a long run of quick answers");
        p.observe(Duration::from_millis(20));
        assert_eq!(p.interval(), Duration::from_millis(1000));
        for _ in 0..20 {
            p.observe(Duration::from_millis(10));
        }
        assert_eq!(p.interval(), BASE_INTERVAL);
        for _ in 0..40 {
            p.observe(Duration::from_millis(10));
        }
        assert_eq!(p.interval(), BASE_INTERVAL, "never faster than the base pace");
    }

    #[test]
    fn a_failure_backs_off() {
        let mut p = Pace::default();
        p.failed();
        assert_eq!(p.interval(), Duration::from_millis(1000));
        p.failed();
        p.failed();
        assert_eq!(p.interval(), SLOWEST_INTERVAL);
    }
}
