//! Automatic discovery of the network gear at a site.
//!
//! Nobody types the access points, radios and switches into `devices.json`. The agent asks the router
//! (which sees every device that is plugged into it, over the same read-only REST login it already uses)
//! and works the rest out by itself:
//!
//! 1. **Candidates.** The router's neighbour list (MikroTik MNDP, Cisco CDP and LLDP announcements), its
//!    hotspot bypass list (the devices the operator exempts from the login page, i.e. infrastructure), its
//!    ARP table and its DHCP leases. Devices behind a point-to-point radio link appear in the ARP table
//!    too, because the link is a bridge.
//! 2. **Gear or customer?** A neighbour announcement is gear. A bypassed hotspot entry is gear once it
//!    identifies itself. An ARP or lease entry is gear when its host name or MAC prefix says so. Anything
//!    the hotspot sees as an ordinary customer is never gear.
//! 3. **Identify.** Each new device is asked who it is: the router's neighbour record (identity, board,
//!    firmware version), SNMP `sysDescr` and `sysName` (community `public`), and the title and `Server`
//!    header of its web page. From those it gets a model, a firmware version, a kind and a name.
//! 4. **Remember.** What was found is kept in a small JSON file, so that a device that goes dark is
//!    reported OFFLINE (which is the point of monitoring) instead of vanishing. A device not seen for
//!    30 days is forgotten.
//!
//! Devices the operator did list by hand (ping, SNMP, Omada) always win: a discovered device with the same
//! address or MAC is dropped, so nothing is shown twice.
//!
//! Probing is restricted to private addresses on the site's own network, and the addresses are checked
//! with [`crate::devices::safe_host`] before anything is run.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::task::JoinSet;

use crate::devices::{parse_oid, ping, safe_host, snmp_get, DeviceReport, RouterOsTarget, SnmpValue};

/// A device not seen for this long is forgotten.
const FORGET_AFTER_S: i64 = 30 * 24 * 3600;
/// Re-ask a device who it is this often (firmware changes after an upgrade).
const REFRESH_S: i64 = 3600;
/// A device that would not say who it is is tried again this often, not every round.
const RETRY_S: i64 = 600;

const SYS_DESCR: &str = "1.3.6.1.2.1.1.1.0";
const SYS_UPTIME: &str = "1.3.6.1.2.1.1.3.0";
const SYS_NAME: &str = "1.3.6.1.2.1.1.5.0";

// ---------------------------------------------------------------------------
// Candidates (what the router tells us)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strength {
    /// Announced itself (neighbour list) or its name says it is gear: accepted at once.
    Strong,
    /// Bypassed on the hotspot: accepted once it identifies itself.
    Weak,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Candidate {
    pub mac: Option<String>,
    pub ip: Option<String>,
    pub iface: Option<String>,
    /// From a neighbour announcement.
    pub identity: Option<String>,
    pub platform: Option<String>,
    pub board: Option<String>,
    pub version: Option<String>,
    pub descr: Option<String>,
    /// From DHCP.
    pub hostname: Option<String>,
    pub strength: Option<Strength>,
}

fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_string)
}

pub fn norm_mac(m: &str) -> Option<String> {
    let m = m.trim().to_ascii_lowercase().replace('-', ":");
    let ok = m.split(':').count() == 6 && m.split(':').all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()));
    (ok && m != "00:00:00:00:00:00").then_some(m)
}

fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

/// MAC prefixes of makers whose products are network gear, not phones (MikroTik, Ubiquiti, Cambium, Mimosa).
const GEAR_OUI: &[&str] = &[
    "4c:5e:0c", "64:d1:54", "2c:c8:1b", "b8:69:f4", "cc:2d:e0", "e4:8d:8c", "d4:ca:6d", "48:8f:5a", "dc:2c:6e", "74:4d:28", "08:55:31", "18:fd:74", "78:9a:18",
    "c4:ad:34", "f4:1e:57", "6c:3b:6b", "00:0c:42", "24:5a:4c", "74:ac:b9", "78:8a:20", "80:2a:a8", "f0:9f:c2", "fc:ec:da", "44:d9:e7", "68:d7:9a", "b4:fb:e4",
    "dc:9f:db", "18:e8:29", "04:18:d6", "00:27:22", "e0:63:da", "10:5a:95", "6c:4c:bc",
];

const NAME_HINTS: &[&str] = &[
    "eap",
    "cpe",
    "archer",
    "tl-",
    "tplink",
    "tp-link",
    "omada",
    "oc200",
    "mikrotik",
    "routerboard",
    "ubnt",
    "unifi",
    "airmax",
    "nanostation",
    "nanobeam",
    "litebeam",
    "powerbeam",
    "pharos",
    "switch",
    "access-point",
    "accesspoint",
    "-ap",
    "ap-",
    "wap",
    "hap",
    "cap-",
    "radio",
    "bridge",
];

/// Does a DHCP host name or a MAC prefix say "network gear"? (Phones are named after their owners.)
pub fn looks_like_gear(hostname: Option<&str>, mac: Option<&str>) -> bool {
    if let Some(h) = hostname {
        let h = h.to_ascii_lowercase();
        if NAME_HINTS.iter().any(|k| h.contains(k)) {
            return true;
        }
    }
    mac.map(|m| GEAR_OUI.iter().any(|p| m.starts_with(p))).unwrap_or(false)
}

/// Candidates out of the router's neighbour list. Every entry is gear: only network devices announce themselves.
pub fn from_neighbors(v: &Value) -> Vec<Candidate> {
    rows(v)
        .filter_map(|n| {
            let mac = s(n, "mac-address").and_then(|m| norm_mac(&m));
            let ip = s(n, "address")
                .or_else(|| s(n, "address4"))
                .map(|a| a.split(',').next().unwrap_or("").trim().to_string())
                .filter(|a| a.parse::<Ipv4Addr>().is_ok());
            if mac.is_none() && ip.is_none() {
                return None;
            }
            Some(Candidate {
                mac,
                ip,
                iface: s(n, "interface"),
                identity: s(n, "identity"),
                platform: s(n, "platform"),
                board: s(n, "board"),
                version: s(n, "version"),
                descr: s(n, "system-description"),
                strength: Some(Strength::Strong),
                ..Default::default()
            })
        })
        .collect()
}

/// The hotspot's view: MACs that are ordinary customers (never gear) and entries the operator bypassed (infrastructure).
pub fn hotspot_split(hosts: &Value, bindings: &Value) -> (HashSet<String>, Vec<Candidate>) {
    let truthy = |v: &Value, k: &str| v.get(k).map(|x| x.as_bool().unwrap_or(false) || x.as_str() == Some("true")).unwrap_or(false);
    let mut customers = HashSet::new();
    for h in rows(hosts) {
        if let Some(mac) = s(h, "mac-address").and_then(|m| norm_mac(&m)) {
            if !truthy(h, "bypassed") {
                customers.insert(mac);
            }
        }
    }
    // A bypass entry carries no address when it matches by MAC alone; the device's current address is on
    // its (bypassed) hotspot host entry, so borrow it from there.
    let mut host_ip: HashMap<String, String> = HashMap::new();
    for h in rows(hosts) {
        if truthy(h, "bypassed") {
            if let (Some(mac), Some(ip)) = (s(h, "mac-address").and_then(|m| norm_mac(&m)), s(h, "address").filter(|a| a.parse::<Ipv4Addr>().is_ok())) {
                host_ip.insert(mac, ip);
            }
        }
    }
    let mut bypassed = Vec::new();
    for b in rows(bindings) {
        if s(b, "type").as_deref() != Some("bypassed") || truthy(b, "disabled") {
            continue;
        }
        let mac = s(b, "mac-address").and_then(|m| norm_mac(&m));
        let ip = s(b, "address").filter(|a| a.parse::<Ipv4Addr>().is_ok()).or_else(|| mac.as_ref().and_then(|m| host_ip.get(m).cloned()));
        if mac.is_none() && ip.is_none() {
            continue;
        }
        bypassed.push(Candidate { mac, ip, hostname: s(b, "comment"), strength: Some(Strength::Weak), ..Default::default() });
    }
    (customers, bypassed)
}

/// Candidates from ARP and DHCP: only the ones that look like gear, and never an ordinary hotspot customer.
pub fn from_arp_and_leases(arp: &Value, leases: &Value, customers: &HashSet<String>) -> Vec<Candidate> {
    let mut by_mac: HashMap<String, Candidate> = HashMap::new();
    for a in rows(arp) {
        let Some(mac) = s(a, "mac-address").and_then(|m| norm_mac(&m)) else { continue };
        let ip = s(a, "address").filter(|x| x.parse::<Ipv4Addr>().is_ok());
        let c = by_mac.entry(mac.clone()).or_default();
        c.mac = Some(mac);
        c.ip = ip.or(c.ip.take());
        c.iface = s(a, "interface").or(c.iface.take());
    }
    for l in rows(leases) {
        let Some(mac) = s(l, "mac-address").and_then(|m| norm_mac(&m)) else { continue };
        let c = by_mac.entry(mac.clone()).or_default();
        c.mac = Some(mac);
        c.ip = c.ip.take().or(s(l, "active-address")).or(s(l, "address"));
        c.hostname = s(l, "host-name").or(s(l, "comment")).or(c.hostname.take());
    }
    by_mac
        .into_values()
        .filter(|c| c.mac.as_ref().map(|m| !customers.contains(m)).unwrap_or(false))
        .filter(|c| looks_like_gear(c.hostname.as_deref(), c.mac.as_deref()))
        .map(|mut c| {
            c.strength = Some(Strength::Strong);
            c
        })
        .collect()
}

/// Merge candidates that are the same device (same MAC, or same address when a MAC is unknown). Strong wins over weak, and
/// each field keeps the first value that was given.
pub fn merge_candidates(list: Vec<Candidate>) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for c in list {
        let at = out.iter().position(|o| {
            (c.mac.is_some() && o.mac == c.mac) || (c.mac.is_none() && c.ip.is_some() && o.ip == c.ip) || (o.mac.is_none() && o.ip.is_some() && o.ip == c.ip)
        });
        match at {
            None => out.push(c),
            Some(i) => {
                let o = &mut out[i];
                o.mac = o.mac.take().or(c.mac);
                o.ip = o.ip.take().or(c.ip);
                o.iface = o.iface.take().or(c.iface);
                o.identity = o.identity.take().or(c.identity);
                o.platform = o.platform.take().or(c.platform);
                o.board = o.board.take().or(c.board);
                o.version = o.version.take().or(c.version);
                o.descr = o.descr.take().or(c.descr);
                o.hostname = o.hostname.take().or(c.hostname);
                if c.strength == Some(Strength::Strong) {
                    o.strength = Some(Strength::Strong);
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Identification (who is it, what firmware does it run)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Identity {
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub kind: String,
    /// The name the device gave itself (identity, sysName, host name), when it is a real one.
    pub own_name: Option<String>,
    pub sys_descr: Option<String>,
    pub http_title: Option<String>,
}

impl Identity {
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.firmware.is_none() && self.own_name.is_none() && self.sys_descr.is_none() && self.http_title.is_none()
    }
}

/// Which kind of device? Read from every description the device gave. Specific words first.
pub fn classify(text: &str) -> &'static str {
    let t = text.to_ascii_lowercase();
    let has = |ks: &[&str]| ks.iter().any(|k| t.contains(k));
    if has(&["oc200", "oc300", "omada controller", "unifi controller", "cloud key"]) {
        "controller"
    } else if has(&["switch", "tl-sg", "tl-sf", "crs1", "crs2", "crs3", "edgeswitch", "usw-", "css3", "css6"]) {
        "switch"
    } else if has(&[
        "cpe",
        "pharos",
        "nanostation",
        "nanobeam",
        "litebeam",
        "powerbeam",
        "nanobridge",
        "airmax",
        "airfiber",
        "wireless bridge",
        "ptp",
        "lhg",
        "sxt",
        "dishbox",
        "netmetal",
        "radio",
    ]) {
        "cpe"
    } else if has(&["eap", "access point", "access-point", "wap", "cap ac", "cap-", "hap ", "wap ac", "unifi ap", "uap", "u6-", "ap-", "-ap", "omada ap"]) {
        "ap"
    } else if has(&["router", "routerboard", "routeros", "archer", "tl-wr", "tl-er", "edgerouter", "ccr", "rb9", "rb7", "rb4", "rb3", "rb2", "rb1", "rb9"]) {
        "router"
    } else {
        "other"
    }
}

/// Pull a firmware version out of free text such as `TP-LINK EAP225 v3 Firmware Version 5.1.0 Build 20230505`,
/// `7.13.2 (stable)` or `Pharos CPE510 ... V2.2.1`.
pub fn extract_firmware(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let is_ver = |tok: &str| {
        let tok = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
        let tok = tok.strip_prefix(['v', 'V']).unwrap_or(tok);
        tok.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
            && tok.contains('.')
            && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    };
    let toks: Vec<&str> = text.split_whitespace().collect();
    let lt: Vec<String> = lower.split_whitespace().map(str::to_string).collect();
    // After a "version" / "firmware" / "fw" / "ver" label.
    for (i, l) in lt.iter().enumerate() {
        let l = l.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if matches!(l, "version" | "firmware" | "fw" | "ver" | "release" | "software") {
            if let Some(next) = toks[i + 1..].iter().take(3).find(|t| is_ver(t)) {
                let v = next.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
                let v = v.strip_prefix(['v', 'V']).unwrap_or(v);
                let mut out = v.to_string();
                // Keep "(stable)" or "Build 2023..." only when it directly follows.
                if let Some(b) = toks.iter().position(|t| std::ptr::eq(*t, *next)).and_then(|p| toks.get(p + 1)) {
                    if b.eq_ignore_ascii_case("build") {
                        if let Some(n) = toks.iter().position(|t| std::ptr::eq(*t, *next)).and_then(|p| toks.get(p + 2)) {
                            out = format!("{out} build {n}");
                        }
                    }
                }
                return Some(out);
            }
        }
    }
    // A bare "7.13.2" or "v2.2.1" token anywhere.
    toks.iter().find(|t| is_ver(t)).map(|t| {
        let v = t.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
        v.strip_prefix(['v', 'V']).unwrap_or(v).to_string()
    })
}

/// A model number out of free text: the first token that has letters and digits together and looks like a product code.
pub fn extract_model(text: &str) -> Option<String> {
    let known = [
        "eap", "tl-", "cpe", "archer", "oc2", "oc3", "rb", "crs", "css", "hap", "cap", "wap", "nano", "lite", "power", "uap", "usw", "u6", "er-", "edge",
        "ccr", "lhg", "sxt",
    ];
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '"' | '<' | '>' | '|'))
        .map(|t| t.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .find(|t| {
            let l = t.to_ascii_lowercase();
            t.len() >= 3
                && t.chars().any(|c| c.is_ascii_digit())
                && t.chars().any(|c| c.is_ascii_alphabetic())
                && known.iter().any(|k| l.starts_with(k))
                && !l.starts_with("rb")
                || (l.starts_with("rb") && t.chars().skip(2).all(|c| c.is_ascii_alphanumeric()) && t.len() >= 5)
        })
        .map(str::to_string)
}

/// The `<title>` of a web page, cleaned up.
pub fn html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let from = lower[start..].find('>')? + start + 1;
    let end = lower[from..].find("</title")? + from;
    let t: String = html[from..end].split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty() && t.len() <= 120).then_some(t)
}

/// Is this a name worth showing, or the factory default? ("MikroTik" or an address says nothing.)
fn real_name(n: &str) -> bool {
    let l = n.trim().to_ascii_lowercase();
    !(l.is_empty()
        || l.len() > 60
        || matches!(l.as_str(), "mikrotik" | "localhost" | "router" | "switch" | "(none)" | "unknown" | "default")
        || l.parse::<IpAddr>().is_ok())
}

/// Combine everything known about one device into an [`Identity`]. Pure: the network work is done by the caller.
pub fn identify(c: &Candidate, sys_descr: Option<&str>, sys_name: Option<&str>, http_title: Option<&str>, http_server: Option<&str>) -> Identity {
    let mut texts: Vec<&str> = Vec::new();
    for t in [c.platform.as_deref(), c.board.as_deref(), c.descr.as_deref(), sys_descr, http_title, http_server, c.identity.as_deref(), c.hostname.as_deref()]
        .into_iter()
        .flatten()
    {
        texts.push(t);
    }
    let all = texts.join(" ");
    let model = c
        .board
        .clone()
        .filter(|b| real_name(b))
        .or_else(|| sys_descr.and_then(extract_model))
        .or_else(|| http_title.and_then(extract_model))
        .or_else(|| c.descr.as_deref().and_then(extract_model))
        .or_else(|| c.identity.as_deref().and_then(extract_model));
    let firmware = c
        .version
        .as_deref()
        .and_then(|v| extract_firmware(v).or_else(|| Some(v.split_whitespace().next().unwrap_or(v).to_string())))
        .or_else(|| sys_descr.and_then(extract_firmware))
        .or_else(|| c.descr.as_deref().and_then(extract_firmware));
    // A MikroTik that announces itself with a platform is classed from its board name (cAP, hAP, CRS, RB...).
    let kind = {
        let from_board = c.board.as_deref().map(classify).unwrap_or("other");
        if from_board != "other" {
            from_board
        } else {
            let k = classify(&all);
            if k == "other" && c.platform.as_deref().map(|p| p.eq_ignore_ascii_case("mikrotik")).unwrap_or(false) {
                "router"
            } else {
                k
            }
        }
    };
    let own_name = c
        .identity
        .clone()
        .filter(|n| real_name(n))
        .or_else(|| sys_name.map(str::to_string).filter(|n| real_name(n)))
        .or_else(|| c.hostname.clone().filter(|n| real_name(n)));
    Identity {
        model,
        firmware,
        kind: kind.to_string(),
        own_name,
        sys_descr: sys_descr.map(|d| d.chars().take(200).collect()),
        http_title: http_title.map(str::to_string),
    }
}

fn last3(mac: &str) -> String {
    mac.split(':').skip(3).collect::<Vec<_>>().join("").to_ascii_uppercase()
}

/// A name for a device that has none of its own: `EAP225 · A1B2C3`.
pub fn fallback_name(id: &Identity, mac: Option<&str>, ip: Option<&str>) -> String {
    let tag = mac.map(last3).or_else(|| ip.map(str::to_string)).unwrap_or_default();
    let base = id.model.clone().unwrap_or_else(|| match id.kind.as_str() {
        "ap" => "Access point".into(),
        "cpe" => "Radio".into(),
        "switch" => "Switch".into(),
        "router" => "Router".into(),
        "controller" => "Controller".into(),
        _ => "Device".into(),
    });
    format!("{base} · {tag}")
}

// ---------------------------------------------------------------------------
// Probes (the only network work apart from the router read)
// ---------------------------------------------------------------------------

/// Only the site's own private network is ever probed.
pub fn is_private(ip: &str) -> bool {
    match ip.parse::<Ipv4Addr>() {
        Ok(a) => a.is_private() || a.is_link_local(),
        Err(_) => false,
    }
}

/// sysDescr, sysName, uptime seconds.
type SnmpAnswer = (Option<String>, Option<String>, Option<i64>);
/// page title, Server header.
type WebAnswer = (Option<String>, Option<String>);

async fn snmp_identity(ip: &str) -> (Option<String>, Option<String>, Option<i64>) {
    let Ok(addr) = format!("{ip}:161").parse::<SocketAddr>() else { return (None, None, None) };
    let oids: Vec<Vec<u32>> = [SYS_DESCR, SYS_NAME, SYS_UPTIME].iter().filter_map(|o| parse_oid(o)).collect();
    let Ok(vals) = snmp_get(addr, "public", &oids).await else { return (None, None, None) };
    let get = |o: &str| parse_oid(o).and_then(|k| vals.iter().find(|(x, _)| *x == k).map(|(_, v)| v.clone()));
    let text = |v: Option<SnmpValue>| match v {
        Some(SnmpValue::Text(t)) if !t.trim().is_empty() => Some(t.trim().to_string()),
        _ => None,
    };
    let up = get(SYS_UPTIME).and_then(|v| v.as_f64()).map(|t| (t / 100.0) as i64);
    (text(get(SYS_DESCR)), text(get(SYS_NAME)), up)
}

async fn http_identity(ip: &str) -> (Option<String>, Option<String>) {
    let Ok(client) =
        reqwest::Client::builder().danger_accept_invalid_certs(true).timeout(Duration::from_secs(3)).redirect(reqwest::redirect::Policy::limited(2)).build()
    else {
        return (None, None);
    };
    for scheme in ["http", "https"] {
        if let Ok(resp) = client.get(format!("{scheme}://{ip}/")).send().await {
            let server = resp.headers().get("server").and_then(|h| h.to_str().ok()).map(str::to_string);
            let body = resp.text().await.unwrap_or_default();
            let body: String = body.chars().take(20_000).collect();
            return (html_title(&body), server);
        }
    }
    (None, None)
}

// ---------------------------------------------------------------------------
// The memory of what was found
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Known {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub name_from_device: bool,
    pub kind: String,
    pub model: Option<String>,
    pub mac: Option<String>,
    pub ip: Option<String>,
    pub firmware: Option<String>,
    pub iface: Option<String>,
    pub sys_descr: Option<String>,
    pub first_seen: i64,
    pub last_seen: i64,
    /// When the device was last asked who it is (0 = never), and whether that produced anything.
    #[serde(default)]
    pub asked_at: i64,
    #[serde(default)]
    pub identified: bool,
    #[serde(default)]
    pub snmp_ok: bool,
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Registry {
    pub devices: Vec<Known>,
}

impl Registry {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("tmp");
        if let Ok(text) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    pub fn forget_old(&mut self, now: i64) {
        self.devices.retain(|d| now - d.last_seen <= FORGET_AFTER_S);
    }

    fn find(&self, c: &Candidate) -> Option<usize> {
        if let Some(m) = &c.mac {
            if let Some(i) = self.devices.iter().position(|d| d.mac.as_deref() == Some(m.as_str())) {
                return Some(i);
            }
        }
        // Address match joins the entries, unless both sides know a (different) MAC.
        self.devices.iter().position(|d| c.ip.is_some() && d.ip == c.ip && (d.mac.is_none() || c.mac.is_none()))
    }
}

/// Fold one remembered device into another (same physical box seen by MAC and by address): keep every
/// known field, earliest first sighting, latest last sighting.
fn merge_into(dst: &mut Known, src: Known) {
    if dst.ip.is_none() {
        dst.ip = src.ip;
    }
    if dst.model.is_none() {
        dst.model = src.model;
    }
    if dst.firmware.is_none() {
        dst.firmware = src.firmware;
    }
    if dst.iface.is_none() {
        dst.iface = src.iface;
    }
    if dst.sys_descr.is_none() {
        dst.sys_descr = src.sys_descr;
    }
    if src.name_from_device && !dst.name_from_device {
        dst.name = src.name;
        dst.name_from_device = true;
    }
    if (dst.kind.is_empty() || dst.kind == "other") && src.kind != "other" {
        dst.kind = src.kind;
    }
    dst.first_seen = dst.first_seen.min(src.first_seen);
    dst.last_seen = dst.last_seen.max(src.last_seen);
    dst.asked_at = dst.asked_at.max(src.asked_at);
    dst.identified |= src.identified;
    dst.snmp_ok |= src.snmp_ok;
}

pub fn key_for(mac: Option<&str>, ip: Option<&str>) -> String {
    match (mac, ip) {
        (Some(m), _) => format!("mac:{m}"),
        (None, Some(i)) => format!("ip:{i}"),
        _ => "unknown".into(),
    }
}

/// Should this candidate be asked who it is now?
fn due(k: Option<&Known>, now: i64) -> bool {
    match k {
        None => true,
        Some(k) if k.identified => now - k.asked_at >= REFRESH_S,
        Some(k) => now - k.asked_at >= RETRY_S,
    }
}

fn apply_identity(k: &mut Known, id: &Identity, c: &Candidate) {
    if id.model.is_some() {
        k.model = id.model.clone();
    }
    if id.firmware.is_some() {
        k.firmware = id.firmware.clone();
    }
    if id.kind != "other" || k.kind.is_empty() || k.kind == "other" {
        k.kind = id.kind.clone();
    }
    if id.sys_descr.is_some() {
        k.sys_descr = id.sys_descr.clone();
    }
    if let Some(n) = &id.own_name {
        k.name = n.clone();
        k.name_from_device = true;
    } else if !k.name_from_device {
        k.name = fallback_name(id, k.mac.as_deref(), k.ip.as_deref());
    }
    k.iface = c.iface.clone().or(k.iface.take());
    k.identified = !id.is_empty();
}

/// Fold this round's candidates into the registry. `probe` supplies what the network says about a candidate
/// (SNMP and web); it is a parameter so the logic is tested without a network. Returns the keys seen this round.
pub fn update_registry<F>(reg: &mut Registry, cands: &[Candidate], now: i64, mut probe: F) -> HashSet<String>
where
    F: FnMut(&Candidate) -> (Option<String>, Option<String>, Option<String>, Option<String>),
{
    let mut seen = HashSet::new();
    for c in cands {
        // One device can be remembered twice (by MAC from a neighbour sighting, by address from a bypass
        // entry). If this candidate matches both entries, fold them into one before updating.
        let mac_at = c.mac.as_ref().and_then(|m| reg.devices.iter().position(|d| d.mac.as_deref() == Some(m.as_str())));
        let ip_at = c.ip.as_ref().and_then(|ip| reg.devices.iter().position(|d| d.ip.as_deref() == Some(ip.as_str())));
        if let (Some(mi), Some(ii)) = (mac_at, ip_at) {
            if mi != ii {
                let other = reg.devices.remove(ii);
                let at = if mi > ii { mi - 1 } else { mi };
                merge_into(&mut reg.devices[at], other);
            }
        }
        let at = reg.find(c);
        let ask = due(at.map(|i| &reg.devices[i]), now);
        let (descr, sname, title, server) = if ask { probe(c) } else { (None, None, None, None) };
        let id = identify(c, descr.as_deref(), sname.as_deref(), title.as_deref(), server.as_deref());
        match at {
            Some(i) => {
                let k = &mut reg.devices[i];
                k.last_seen = now;
                k.ip = c.ip.clone().or(k.ip.take());
                k.mac = c.mac.clone().or(k.mac.take());
                k.key = key_for(k.mac.as_deref(), k.ip.as_deref());
                k.iface = c.iface.clone().or(k.iface.take());
                if ask {
                    k.asked_at = now;
                    k.snmp_ok = descr.is_some();
                    // A failed round must not wipe what an earlier round learned.
                    if !id.is_empty() {
                        apply_identity(k, &id, c);
                    }
                }
                seen.insert(k.key.clone());
            }
            None => {
                // A bypassed entry only counts once it has said who it is.
                if c.strength == Some(Strength::Weak) && id.is_empty() {
                    continue;
                }
                let mut k = Known {
                    key: key_for(c.mac.as_deref(), c.ip.as_deref()),
                    mac: c.mac.clone(),
                    ip: c.ip.clone(),
                    first_seen: now,
                    last_seen: now,
                    asked_at: now,
                    snmp_ok: descr.is_some(),
                    ..Default::default()
                };
                apply_identity(&mut k, &id, c);
                if k.name.is_empty() {
                    k.name = fallback_name(&id, k.mac.as_deref(), k.ip.as_deref());
                }
                seen.insert(k.key.clone());
                reg.devices.push(k);
            }
        }
    }
    seen
}

/// Drop discovered devices that the operator already listed by hand (same address or same MAC).
pub fn drop_listed(found: Vec<DeviceReport>, listed: &[DeviceReport], listed_ips: &HashSet<String>) -> Vec<DeviceReport> {
    found
        .into_iter()
        .filter(|d| {
            let ip_dup = d.ip.as_ref().map(|i| listed_ips.contains(i) || listed.iter().any(|l| l.ip.as_ref() == Some(i))).unwrap_or(false);
            let mac_dup = d.mac.as_ref().map(|m| listed.iter().any(|l| l.mac.as_ref().map(|x| x.eq_ignore_ascii_case(m)).unwrap_or(false))).unwrap_or(false);
            !(ip_dup || mac_dup)
        })
        .collect()
}

pub fn report_for(k: &Known, reachable: bool, latency: Option<f64>, loss: Option<f64>, uptime: Option<i64>) -> DeviceReport {
    DeviceReport {
        key: k.key.clone(),
        name: k.name.clone(),
        kind: if k.kind.is_empty() { "other".into() } else { k.kind.clone() },
        model: k.model.clone(),
        mac: k.mac.clone(),
        ip: k.ip.clone(),
        firmware: k.firmware.clone(),
        reachable,
        uptime_s: if reachable { uptime } else { None },
        latency_ms: latency,
        loss_pct: loss,
        details: Some(
            json!({ "discovered": true, "first_seen": k.first_seen, "last_seen": k.last_seen, "interface": k.iface, "sys_descr": k.sys_descr, "identified": k.identified }),
        ),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Pairing the radios of a point-to-point link
// ---------------------------------------------------------------------------

/// The part of a radio's name that is the same at both ends of a link: `Hub-radio` and `Remote-radio` both give `radio`;
/// two unnamed `CPE510 · A1B2C3` / `CPE510 · D4E5F6` both give `cpe510`.
pub fn link_stem(name: &str) -> String {
    const ROLE: &[&str] =
        &["hub", "remote", "main", "base", "station", "sta", "ap", "client", "master", "slave", "side", "end", "a", "b", "1", "2", "tx", "rx", "site"];
    let head = name.split('·').next().unwrap_or(name);
    head.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty() && !ROLE.contains(w)).collect::<Vec<_>>().join(" ")
}

/// Work out which radio talks to which, and write each one's `peer`. Only when it is unambiguous:
/// 1. radios whose names share a stem (`Hub-radio` / `Remote-radio`) pair up when exactly two share it;
/// 2. otherwise, if exactly two radios are left unpaired on the whole site, they are the link.
///
/// Three or more that cannot be told apart are left alone (a wrong pairing is worse than none); a peer already
/// set (by hand) is never changed.
pub fn infer_peers(reports: &mut [DeviceReport]) {
    let free: Vec<usize> = (0..reports.len()).filter(|&i| reports[i].kind == "cpe" && reports[i].peer.is_none()).collect();
    let mut paired: HashSet<usize> = HashSet::new();
    let mut by_stem: HashMap<String, Vec<usize>> = HashMap::new();
    for &i in &free {
        by_stem.entry(link_stem(&reports[i].name)).or_default().push(i);
    }
    let mut links: Vec<(usize, usize)> = Vec::new();
    for ids in by_stem.values() {
        if let [a, b] = ids[..] {
            links.push((a, b));
            paired.insert(a);
            paired.insert(b);
        }
    }
    let left: Vec<usize> = free.iter().copied().filter(|i| !paired.contains(i)).collect();
    if let [a, b] = left[..] {
        links.push((a, b));
    }
    for (a, b) in links {
        let (na, nb) = (reports[a].name.clone(), reports[b].name.clone());
        reports[a].peer = Some(nb);
        reports[b].peer = Some(na);
    }
}

// ---------------------------------------------------------------------------
// The round
// ---------------------------------------------------------------------------

async fn rest(t: &RouterOsTarget, client: &reqwest::Client, path: &str) -> Result<Value, String> {
    let url = format!("{}/rest/{}", t.url.trim_end_matches('/'), path);
    let resp = client.get(url).basic_auth(&t.user, Some(&t.pass)).send().await.map_err(|e| format!("cannot reach the router: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("the router answered {} for {path}", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| format!("unreadable answer: {e}"))
}

/// Is this device connected right now: it answered this round's ping, or it announced itself on the
/// neighbour list this round. A remembered device that no longer answers (unplugged, powered off, or only
/// seeded by a hotspot bypass entry) is not reported until it comes back, so the device list only ever
/// shows gear that is actually there.
pub fn is_connected(r: &DeviceReport, neighbour_macs: &HashSet<String>, neighbour_ips: &HashSet<String>) -> bool {
    r.reachable
        || r.mac.as_ref().map(|m| neighbour_macs.contains(&m.to_ascii_lowercase())).unwrap_or(false)
        || r.ip.as_ref().map(|i| neighbour_ips.contains(i)).unwrap_or(false)
}

/// What the router says is on the network, as candidates, plus the MACs and addresses the neighbour list
/// itself announced this round (live beacons, as opposed to table entries that can linger). A table the
/// router will not give is skipped; only a router that answers nothing at all is an error.
pub async fn read_candidates(t: &RouterOsTarget) -> Result<(Vec<Candidate>, HashSet<String>, HashSet<String>), String> {
    let client = reqwest::Client::builder().danger_accept_invalid_certs(true).timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())?;
    let (neighbors, arp, leases, hosts, bindings) = tokio::join!(
        rest(t, &client, "ip/neighbor"),
        rest(t, &client, "ip/arp"),
        rest(t, &client, "ip/dhcp-server/lease"),
        rest(t, &client, "ip/hotspot/host"),
        rest(t, &client, "ip/hotspot/ip-binding"),
    );
    if let (Err(e), Err(_), Err(_)) = (&neighbors, &arp, &leases) {
        return Err(e.clone());
    }
    let empty = json!([]);
    let (customers, bypassed) = hotspot_split(hosts.as_ref().unwrap_or(&empty), bindings.as_ref().unwrap_or(&empty));
    let router_host = t.url.split("//").nth(1).unwrap_or(&t.url).split([':', '/']).next().unwrap_or("").to_string();
    let neighbours = from_neighbors(neighbors.as_ref().unwrap_or(&empty));
    let neighbour_macs: HashSet<String> = neighbours.iter().filter_map(|c| c.mac.clone()).collect();
    let neighbour_ips: HashSet<String> = neighbours.iter().filter_map(|c| c.ip.clone()).collect();
    let mut all = neighbours;
    all.extend(from_arp_and_leases(arp.as_ref().unwrap_or(&empty), leases.as_ref().unwrap_or(&empty), &customers));
    all.extend(bypassed);
    let mut merged = merge_candidates(all);
    merged.retain(|c| c.ip.as_deref() != Some(router_host.as_str()) && c.ip.as_deref().map(is_private).unwrap_or(true));
    // A customer's phone is never gear, whatever else it looks like.
    merged.retain(|c| c.strength == Some(Strength::Strong) && c.identity.is_some() || c.mac.as_ref().map(|m| !customers.contains(m)).unwrap_or(true));
    Ok((merged, neighbour_macs, neighbour_ips))
}

fn now_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Where the memory of discovered devices lives: next to the offline queue.
pub fn registry_path(spool_path: &str) -> PathBuf {
    Path::new(spool_path).with_file_name("devices-found.json")
}

/// Some gear drops ICMP but answers its management page; a successful TCP connect is reachability
/// evidence enough to list it.
async fn tcp_reachable(ip: &str) -> bool {
    for port in [443u16, 80] {
        if tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect((ip, port))).await.map(|r| r.is_ok()).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// One discovery round: find, identify, remember, health-check. Returns a report for every device that is
/// connected this round (see `is_connected`); remembered devices that are dark are kept in memory, not
/// reported, until they come back.
pub async fn run_round(t: &RouterOsTarget, registry_file: &Path, listed_ips: &HashSet<String>) -> Result<Vec<DeviceReport>, String> {
    let (cands, neighbour_macs, neighbour_ips) = read_candidates(t).await?;
    let now = now_s();
    let mut reg = Registry::load(registry_file);

    // Ask each device that is due who it is (in parallel, private addresses only).
    let mut asks: JoinSet<(String, SnmpAnswer, WebAnswer)> = JoinSet::new();
    for c in &cands {
        let at = reg.find(c);
        if !due(at.map(|i| &reg.devices[i]), now) {
            continue;
        }
        if let Some(ip) = c.ip.clone().filter(|ip| safe_host(ip) && is_private(ip)) {
            let key = key_for(c.mac.as_deref(), c.ip.as_deref());
            asks.spawn(async move {
                let (snmp, web) = tokio::join!(snmp_identity(&ip), http_identity(&ip));
                (key, snmp, web)
            });
        }
    }
    let mut probed: HashMap<String, (SnmpAnswer, WebAnswer)> = HashMap::new();
    while let Some(Ok((key, snmp, web))) = asks.join_next().await {
        probed.insert(key, (snmp, web));
    }
    update_registry(&mut reg, &cands, now, |c| match probed.get(&key_for(c.mac.as_deref(), c.ip.as_deref())) {
        Some(((descr, name, _), (title, server))) => (descr.clone(), name.clone(), title.clone(), server.clone()),
        None => (None, None, None, None),
    });
    reg.forget_old(now);
    reg.save(registry_file);

    // Health of everything known. Only connected devices are reported: a device that no longer answers and
    // was not neighbour-sighted this round drops out of the report (its memory stays, so it reappears by
    // itself when it comes back).
    let mut checks: JoinSet<DeviceReport> = JoinSet::new();
    for k in reg.devices.clone() {
        checks.spawn(async move {
            let Some(ip) = k.ip.clone().filter(|i| safe_host(i)) else { return report_for(&k, false, None, None, None) };
            let pinged = ping(&ip).await;
            let up = pinged.map(|(loss, _)| loss < 100.0).unwrap_or(false) || tcp_reachable(&ip).await;
            let uptime = if up && k.snmp_ok && is_private(&ip) { snmp_identity(&ip).await.2 } else { None };
            report_for(&k, up, pinged.and_then(|p| p.1), pinged.map(|p| p.0), uptime)
        });
    }
    let mut out = Vec::new();
    while let Some(Ok(r)) = checks.join_next().await {
        out.push(r);
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out.retain(|r| is_connected(r, &neighbour_macs, &neighbour_ips));
    infer_peers(&mut out);
    Ok(out.into_iter().filter(|r| r.ip.as_ref().map(|i| !listed_ips.contains(i)).unwrap_or(true)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_read_from_what_the_device_says() {
        assert_eq!(classify("TP-Link EAP225 v3"), "ap");
        assert_eq!(classify("Pharos CPE510"), "cpe");
        assert_eq!(classify("NanoStation M5"), "cpe");
        assert_eq!(classify("TL-SG108E 8-port switch"), "switch");
        assert_eq!(classify("OC200 Omada Cloud Controller"), "controller");
        assert_eq!(classify("Archer C60 Wireless Router"), "router");
        assert_eq!(classify("something odd"), "other");
    }

    #[test]
    fn firmware_is_found_in_the_usual_spellings() {
        assert_eq!(extract_firmware("TP-LINK EAP225 Firmware Version 5.1.0 Build 20230505 Rel.12345").as_deref(), Some("5.1.0 build 20230505"));
        assert_eq!(extract_firmware("7.13.2 (stable)").as_deref(), Some("7.13.2"));
        assert_eq!(extract_firmware("Pharos CPE510 V2.2.1").as_deref(), Some("2.2.1"));
        assert_eq!(extract_firmware("no numbers here"), None);
    }

    #[test]
    fn model_and_title_are_extracted() {
        assert_eq!(extract_model("TP-Link EAP225 v3 access point").as_deref(), Some("EAP225"));
        assert_eq!(extract_model("TL-SG108E").as_deref(), Some("TL-SG108E"));
        assert_eq!(html_title("<html><head><TITLE>\n  CPE510  </TITLE></head>").as_deref(), Some("CPE510"));
        assert_eq!(html_title("<html>no title</html>"), None);
    }

    #[test]
    fn a_neighbour_announcement_gives_the_full_picture() {
        let n = json!([{ "mac-address": "4C:5E:0C:AA:BB:CC", "address": "192.168.88.30", "identity": "Roof-cAP", "platform": "MikroTik", "board": "cAP ac", "version": "7.13.2 (stable)", "interface": "ether2" }]);
        let c = from_neighbors(&n);
        assert_eq!(c.len(), 1);
        let id = identify(&c[0], None, None, None, None);
        assert_eq!(id.kind, "ap");
        assert_eq!(id.firmware.as_deref(), Some("7.13.2"));
        assert_eq!(id.own_name.as_deref(), Some("Roof-cAP"));
        assert_eq!(id.model.as_deref(), Some("cAP ac"));
    }

    #[test]
    fn a_tp_link_device_is_named_from_snmp_and_its_web_page() {
        let c = Candidate {
            mac: Some("aa:bb:cc:11:22:33".into()),
            ip: Some("10.20.0.10".into()),
            hostname: Some("CPE510".into()),
            strength: Some(Strength::Strong),
            ..Default::default()
        };
        let id = identify(&c, Some("Pharos CPE510 Firmware Version 2.2.1"), Some("hub-radio"), Some("CPE510"), Some("lighttpd"));
        assert_eq!(id.kind, "cpe");
        assert_eq!(id.firmware.as_deref(), Some("2.2.1"));
        assert_eq!(id.own_name.as_deref(), Some("hub-radio"));
        assert_eq!(id.model.as_deref(), Some("CPE510"));
    }

    #[test]
    fn a_device_with_no_name_gets_a_stable_one() {
        let id = Identity { model: Some("EAP225".into()), kind: "ap".into(), ..Default::default() };
        assert_eq!(fallback_name(&id, Some("aa:bb:cc:11:22:33"), None), "EAP225 · 112233");
        let none = Identity { kind: "switch".into(), ..Default::default() };
        assert_eq!(fallback_name(&none, None, Some("10.0.0.5")), "Switch · 10.0.0.5");
    }

    #[test]
    fn customers_are_never_gear_but_gear_that_looks_like_gear_is() {
        let hosts = json!([{ "mac-address": "11:22:33:44:55:66", "bypassed": "false" }, { "mac-address": "aa:bb:cc:00:00:01", "bypassed": "true" }]);
        let bind = json!([{ "type": "bypassed", "address": "192.168.88.21", "mac-address": "AA:BB:CC:00:00:01", "comment": "EAP225 north" }, { "type": "regular", "address": "192.168.88.99" }]);
        let (customers, bypassed) = hotspot_split(&hosts, &bind);
        assert!(customers.contains("11:22:33:44:55:66") && !customers.contains("aa:bb:cc:00:00:01"));
        assert_eq!(bypassed.len(), 1);
        let arp = json!([{ "mac-address": "11:22:33:44:55:66", "address": "192.168.88.50" }, { "mac-address": "AA:BB:CC:00:00:02", "address": "10.20.0.2" }, { "mac-address": "DE:AD:BE:EF:00:01", "address": "192.168.88.60" }]);
        let leases = json!([{ "mac-address": "11:22:33:44:55:66", "host-name": "TL-Phone" }, { "mac-address": "AA:BB:CC:00:00:02", "host-name": "Archer_C60" }, { "mac-address": "DE:AD:BE:EF:00:01", "host-name": "Amina-phone" }]);
        let c = from_arp_and_leases(&arp, &leases, &customers);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].ip.as_deref(), Some("10.20.0.2"));
    }

    #[test]
    fn a_mikrotik_mac_prefix_alone_marks_gear() {
        assert!(looks_like_gear(None, Some("4c:5e:0c:01:02:03")));
        assert!(!looks_like_gear(Some("Samsung-Galaxy"), Some("3c:5a:b4:01:02:03")));
    }

    #[test]
    fn the_same_device_from_two_tables_becomes_one() {
        let a = Candidate { mac: Some("aa:aa:aa:aa:aa:aa".into()), ip: Some("10.0.0.2".into()), strength: Some(Strength::Weak), ..Default::default() };
        let b = Candidate {
            mac: Some("aa:aa:aa:aa:aa:aa".into()),
            identity: Some("hub".into()),
            version: Some("1.0.0".into()),
            strength: Some(Strength::Strong),
            ..Default::default()
        };
        let m = merge_candidates(vec![a, b]);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].ip.as_deref(), Some("10.0.0.2"));
        assert_eq!(m[0].identity.as_deref(), Some("hub"));
        assert_eq!(m[0].strength, Some(Strength::Strong));
    }

    #[test]
    fn only_private_addresses_are_probed() {
        assert!(is_private("192.168.88.21") && is_private("10.20.0.10") && is_private("172.16.5.1") && is_private("169.254.1.1"));
        assert!(!is_private("8.8.8.8") && !is_private("not-an-ip") && !is_private("172.32.0.1"));
    }

    fn strong(mac: &str, ip: &str, identity: Option<&str>) -> Candidate {
        Candidate { mac: Some(mac.into()), ip: Some(ip.into()), identity: identity.map(str::to_string), strength: Some(Strength::Strong), ..Default::default() }
    }

    #[test]
    fn a_new_device_is_recorded_and_a_silent_probe_does_not_erase_it() {
        let mut reg = Registry::default();
        let c = strong("aa:bb:cc:00:00:09", "192.168.88.22", None);
        let seen = update_registry(&mut reg, std::slice::from_ref(&c), 1_000, |_| {
            (Some("TP-LINK EAP225 Firmware Version 5.1.0 Build 2023".into()), Some("EAP-east".into()), None, None)
        });
        assert_eq!(seen.len(), 1);
        let k = &reg.devices[0];
        assert_eq!((k.name.as_str(), k.kind.as_str(), k.firmware.as_deref()), ("EAP-east", "ap", Some("5.1.0 build 2023")));
        // An hour later the probe is due again and the device does not answer: the earlier knowledge stays.
        update_registry(&mut reg, &[c], 1_000 + REFRESH_S + 1, |_| (None, None, None, None));
        let k = &reg.devices[0];
        assert_eq!((k.name.as_str(), k.firmware.as_deref()), ("EAP-east", Some("5.1.0 build 2023")));
        assert_eq!(reg.devices.len(), 1);
    }

    #[test]
    fn a_bypassed_entry_that_never_says_who_it_is_is_not_gear() {
        let mut reg = Registry::default();
        let w = Candidate { mac: Some("aa:bb:cc:00:00:10".into()), ip: Some("192.168.88.77".into()), strength: Some(Strength::Weak), ..Default::default() };
        update_registry(&mut reg, &[w], 10, |_| (None, None, None, None));
        assert!(reg.devices.is_empty());
    }

    #[test]
    fn a_firmware_upgrade_and_a_new_address_are_picked_up() {
        let mut reg = Registry::default();
        let c = strong("aa:bb:cc:00:00:11", "10.20.0.11", Some("remote-radio"));
        update_registry(&mut reg, std::slice::from_ref(&c), 0, |_| (Some("Pharos CPE510 Version 2.2.0".into()), None, None, None));
        let moved = Candidate { ip: Some("10.20.0.50".into()), ..c };
        update_registry(&mut reg, &[moved], REFRESH_S + 5, |_| (Some("Pharos CPE510 Version 2.3.0".into()), None, None, None));
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.devices[0].firmware.as_deref(), Some("2.3.0"));
        assert_eq!(reg.devices[0].ip.as_deref(), Some("10.20.0.50"));
    }

    #[test]
    fn a_device_gone_for_a_month_is_forgotten_and_one_gone_a_day_is_kept() {
        let mut reg = Registry {
            devices: vec![
                Known { key: "a".into(), last_seen: 0, ..Default::default() },
                Known { key: "b".into(), last_seen: 100 * 24 * 3600, ..Default::default() },
            ],
        };
        reg.forget_old(100 * 24 * 3600 + 24 * 3600);
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.devices[0].key, "b");
    }

    #[test]
    fn the_memory_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("disc-{}", std::process::id()));
        let file = dir.join("devices-found.json");
        let mut reg = Registry::default();
        update_registry(&mut reg, &[strong("aa:bb:cc:00:00:12", "10.0.0.9", Some("sw1"))], 5, |_| (None, None, None, None));
        reg.save(&file);
        assert_eq!(Registry::load(&file), reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hand_listed_devices_win_over_discovered_ones() {
        let found = vec![
            DeviceReport { key: "mac:1".into(), ip: Some("10.20.0.2".into()), ..Default::default() },
            DeviceReport { key: "mac:2".into(), ip: Some("10.20.0.3".into()), mac: Some("AA:BB:CC:00:00:03".into()), ..Default::default() },
            DeviceReport { key: "mac:3".into(), ip: Some("10.20.0.4".into()), ..Default::default() },
        ];
        let listed = vec![DeviceReport { key: "omada".into(), mac: Some("aa:bb:cc:00:00:03".into()), ..Default::default() }];
        let ips: HashSet<String> = ["10.20.0.2".to_string()].into();
        let kept = drop_listed(found, &listed, &ips);
        assert_eq!(kept.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(), vec!["mac:3"]);
    }

    fn radio(name: &str) -> DeviceReport {
        DeviceReport { key: name.into(), name: name.into(), kind: "cpe".into(), ..Default::default() }
    }

    #[test]
    fn the_two_ends_of_a_link_are_paired_by_name() {
        let mut r = vec![radio("Hub-radio"), radio("Remote-radio"), radio("Yard-dish"), radio("Yard-dish remote")];
        infer_peers(&mut r);
        assert_eq!(r[0].peer.as_deref(), Some("Remote-radio"));
        assert_eq!(r[1].peer.as_deref(), Some("Hub-radio"));
        assert_eq!(r[2].peer.as_deref(), Some("Yard-dish remote"));
        assert_eq!(r[3].peer.as_deref(), Some("Yard-dish"));
    }

    #[test]
    fn two_unnamed_radios_of_one_model_are_the_link() {
        let mut r = vec![radio("CPE510 · A1B2C3"), radio("CPE510 · D4E5F6"), DeviceReport { kind: "ap".into(), name: "EAP225".into(), ..Default::default() }];
        infer_peers(&mut r);
        assert_eq!(r[0].peer.as_deref(), Some("CPE510 · D4E5F6"));
        assert_eq!(r[1].peer.as_deref(), Some("CPE510 · A1B2C3"));
        assert_eq!(r[2].peer, None);
    }

    #[test]
    fn two_leftover_radios_with_different_names_are_the_link() {
        let mut r = vec![radio("North tower"), radio("Clinic roof")];
        infer_peers(&mut r);
        assert_eq!(r[0].peer.as_deref(), Some("Clinic roof"));
    }

    #[test]
    fn an_ambiguous_set_is_left_alone_and_a_set_peer_is_kept() {
        let mut r = vec![radio("CPE510 · 000001"), radio("CPE510 · 000002"), radio("CPE510 · 000003")];
        infer_peers(&mut r);
        assert!(r.iter().all(|d| d.peer.is_none()));
        let mut set = vec![radio("A-one"), DeviceReport { peer: Some("somewhere".into()), ..radio("B-two") }];
        infer_peers(&mut set);
        assert_eq!(set[1].peer.as_deref(), Some("somewhere"));
        assert_eq!(set[0].peer, None);
    }

    #[test]
    fn the_memory_file_sits_next_to_the_queue() {
        assert_eq!(registry_path("/var/lib/site-agent/spool.jsonl"), PathBuf::from("/var/lib/site-agent/devices-found.json"));
    }

    #[test]
    fn only_connected_devices_are_reported() {
        let macs: HashSet<String> = ["aa:bb:cc:dd:ee:01".into()].into_iter().collect();
        let ips: HashSet<String> = ["192.168.88.21".into()].into_iter().collect();
        let mk = |reachable: bool, mac: Option<&str>, ip: Option<&str>| DeviceReport {
            reachable,
            mac: mac.map(str::to_string),
            ip: ip.map(str::to_string),
            ..Default::default()
        };
        assert!(is_connected(&mk(true, None, None), &macs, &ips), "answered this round's ping");
        assert!(is_connected(&mk(false, Some("AA:BB:CC:DD:EE:01"), None), &macs, &ips), "neighbour-sighted by MAC, case-insensitive");
        assert!(is_connected(&mk(false, None, Some("192.168.88.21")), &macs, &ips), "neighbour-sighted by address");
        assert!(!is_connected(&mk(false, Some("aa:bb:cc:dd:ee:99"), Some("10.20.0.11")), &macs, &ips), "only seeded by a bypass entry and no probe answered");
        assert!(!is_connected(&mk(false, None, None), &macs, &ips), "remembered only, nothing answered");
    }

    #[test]
    fn a_device_known_by_address_and_by_mac_becomes_one_entry() {
        let mut reg = Registry::default();
        reg.devices.push(Known {
            key: "ip:10.20.0.11".into(),
            ip: Some("10.20.0.11".into()),
            name: "CPE remote".into(),
            kind: "cpe".into(),
            ..Default::default()
        });
        reg.devices.push(Known {
            key: "mac:c0:3a:55:fd:a9:e8".into(),
            mac: Some("c0:3a:55:fd:a9:e8".into()),
            ip: Some("10.20.0.11".into()),
            name: "CPE510".into(),
            kind: "cpe".into(),
            model: Some("CPE510".into()),
            ..Default::default()
        });
        let cands =
            vec![Candidate { mac: Some("c0:3a:55:fd:a9:e8".into()), ip: Some("10.20.0.11".into()), strength: Some(Strength::Strong), ..Default::default() }];
        update_registry(&mut reg, &cands, 1_800_000_000, |_| (None, None, None, None));
        assert_eq!(reg.devices.len(), 1, "one radio, one entry: {:?}", reg.devices.iter().map(|d| &d.key).collect::<Vec<_>>());
        assert_eq!(reg.devices[0].key, "mac:c0:3a:55:fd:a9:e8");
        assert_eq!(reg.devices[0].model.as_deref(), Some("CPE510"));
    }

    #[test]
    fn a_bypass_entry_borrows_its_address_from_the_host_table() {
        let hosts = json!([{ "mac-address": "AA:BB:CC:00:00:01", "address": "10.20.0.12", "bypassed": "true" }]);
        let bind = json!([{ "type": "bypassed", "mac-address": "AA:BB:CC:00:00:01", "comment": "EAP225 remote" }]);
        let (_, bypassed) = hotspot_split(&hosts, &bind);
        assert_eq!(bypassed.len(), 1);
        assert_eq!(bypassed[0].ip.as_deref(), Some("10.20.0.12"));
        assert_eq!(bypassed[0].hostname.as_deref(), Some("EAP225 remote"));
    }

    #[test]
    fn tp_link_eap_addresses_count_as_gear() {
        assert!(looks_like_gear(None, Some("10:5a:95:51:eb:34")), "remote EAP225 OUI");
        assert!(looks_like_gear(None, Some("6c:4c:bc:d2:e5:1c")), "main EAP225 OUI");
    }
}
