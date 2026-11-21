//! "Who talked to what, when, how many bytes", read from the MikroTik router's connection table.
//!
//! Every 30 seconds the agent asks the router (REST, read-only) for its tracked connections. Each carries
//! running byte and packet totals, so the agent remembers the last totals it saw and reports only the
//! growth since then, grouped by source device, destination and port. Only these summaries leave the site:
//! no page contents, no domain names, no payload. Reading is passive and cannot affect customer logins.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::devices::RouterOsTarget;

/// What is sent to the platform (matches `api/src/traffic.rs`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FlowReport {
    pub src_ip: String,
    pub dst_ip: String,
    pub dst_port: Option<i32>,
    pub proto: String,
    pub bytes: i64,
    pub packets: i64,
}

type FlowKey = (String, String, Option<i32>, String);

/// Remembers each connection's last totals between rounds.
#[derive(Default)]
pub struct FlowTracker {
    last: HashMap<String, (i64, i64)>,
}

fn num(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0).max(0)
}

/// `"192.168.88.254:51234"` → (`192.168.88.254`, 51234). An address with no port (ICMP) gives `None`.
pub fn split_addr(a: &str) -> Option<(String, Option<i32>)> {
    let (ip, port) = match a.rsplit_once(':') {
        Some((ip, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => (ip, port.parse().ok()),
        _ => (a, None),
    };
    ip.parse::<std::net::IpAddr>().ok().map(|i| (i.to_string(), port))
}

impl FlowTracker {
    /// Turn one answer of `/ip/firewall/connection` into the traffic since the last call.
    /// The first call only learns the totals (reporting a connection's whole history would be wrong).
    pub fn delta(&mut self, conns: &Value, first_round: bool) -> Vec<FlowReport> {
        let mut seen = HashSet::new();
        let mut out: HashMap<FlowKey, (i64, i64)> = HashMap::new();
        for c in conns.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let (Some(id), Some(src), Some(dst)) = (c[".id"].as_str(), c["src-address"].as_str(), c["dst-address"].as_str()) else { continue };
            let (Some((src_ip, _)), Some((dst_ip, dst_port))) = (split_addr(src), split_addr(dst)) else { continue };
            let bytes = num(&c["orig-bytes"]) + num(&c["repl-bytes"]);
            let packets = num(&c["orig-packets"]) + num(&c["repl-packets"]);
            seen.insert(id.to_string());
            let prev = self.last.insert(id.to_string(), (bytes, packets));
            if first_round {
                continue;
            }
            // A new connection starts from zero; an existing one reports its growth (a reset counter counts as new).
            let (pb, pp) = prev.filter(|(b, _)| *b <= bytes).unwrap_or((0, 0));
            let (db, dp) = (bytes - pb, packets - pp);
            if db <= 0 && dp <= 0 {
                continue;
            }
            let proto = c["protocol"].as_str().unwrap_or("other").to_ascii_lowercase();
            let e = out.entry((src_ip, dst_ip, dst_port, proto)).or_default();
            e.0 += db;
            e.1 += dp;
        }
        self.last.retain(|k, _| seen.contains(k));
        let mut v: Vec<FlowReport> = out
            .into_iter()
            .map(|((src_ip, dst_ip, dst_port, proto), (bytes, packets))| FlowReport { src_ip, dst_ip, dst_port, proto, bytes, packets })
            .collect();
        v.sort_by_key(|f| std::cmp::Reverse(f.bytes));
        v.truncate(1500);
        v
    }
}

/// Read the router's connection table.
pub async fn read_connections(t: &RouterOsTarget) -> Result<Value, String> {
    let client = reqwest::Client::builder().danger_accept_invalid_certs(true).timeout(Duration::from_secs(8)).build().map_err(|e| e.to_string())?;
    let resp = client
        .get(format!("{}/rest/ip/firewall/connection", t.url.trim_end_matches('/')))
        .basic_auth(&t.user, Some(&t.pass))
        .send()
        .await
        .map_err(|e| format!("cannot reach the router: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("the router answered {} for its connection list", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| format!("unreadable answer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conn(id: &str, src: &str, dst: &str, ob: i64, rb: i64) -> Value {
        json!({ ".id": id, "src-address": src, "dst-address": dst, "protocol": "tcp", "orig-bytes": ob.to_string(), "repl-bytes": rb.to_string(), "orig-packets": "2", "repl-packets": "3" })
    }

    #[test]
    fn addresses_split_into_ip_and_port() {
        assert_eq!(split_addr("192.168.88.254:51234"), Some(("192.168.88.254".into(), Some(51234))));
        assert_eq!(split_addr("8.8.8.8"), Some(("8.8.8.8".into(), None)));
        assert_eq!(split_addr("not an address"), None);
    }

    #[test]
    fn only_growth_is_reported_and_the_first_round_only_learns() {
        let mut t = FlowTracker::default();
        let r1 = json!([conn("*1", "10.0.0.5:1000", "1.1.1.1:443", 100, 900)]);
        assert!(t.delta(&r1, true).is_empty(), "history is not reported");
        // 600 more bytes on the same connection, plus a brand-new one
        let r2 = json!([conn("*1", "10.0.0.5:1000", "1.1.1.1:443", 200, 1400), conn("*2", "10.0.0.5:1001", "1.1.1.1:443", 50, 50)]);
        let d = t.delta(&r2, false);
        assert_eq!(d.len(), 1, "two connections to the same place add up");
        assert_eq!((d[0].bytes, d[0].dst_port, d[0].proto.as_str()), (600 + 100, Some(443), "tcp"));
        // nothing changed: nothing to report; a closed connection is forgotten
        assert!(t.delta(&r2, false).is_empty());
        assert!(t.delta(&json!([]), false).is_empty());
        assert!(t.last.is_empty());
    }
}
