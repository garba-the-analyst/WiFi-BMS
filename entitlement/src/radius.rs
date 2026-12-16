//! Formats session limits as FreeRADIUS reply attributes for a MikroTik
//! Hotspot.
//!
//! Attribute names follow FreeRADIUS's `dictionary.mikrotik`. Check them
//! against your RouterOS and FreeRADIUS versions during the stage-3 test with
//! `radtest`, especially `Mikrotik-Total-Limit-Gigawords`.
//!
//! Plans carry no bandwidth ceiling, so no `Mikrotik-Rate-Limit` attribute is
//! ever emitted: a session is bounded only by its time and data budgets.

use crate::entitlement::SessionLimits;

/// Split a 64-bit byte count into the low 32 bits and the number of whole
/// 4 GiB blocks (the "gigawords"), because RADIUS integers are 32 bits wide.
pub fn split_gigawords(bytes: u64) -> (u32, u32) {
    ((bytes & 0xFFFF_FFFF) as u32, (bytes >> 32) as u32)
}

/// The reply attributes for one session, as `(name, value)` pairs.
pub fn reply_attributes(limits: &SessionLimits) -> Vec<(String, String)> {
    let mut out = vec![
        ("Session-Timeout".to_owned(), limits.session_timeout_secs.to_string()),
        ("Idle-Timeout".to_owned(), limits.idle_timeout_secs.to_string()),
        ("Acct-Interim-Interval".to_owned(), limits.interim_secs.to_string()),
    ];
    if let Some(bytes) = limits.total_limit_bytes {
        let (low, giga) = split_gigawords(bytes);
        out.push(("Mikrotik-Total-Limit".to_owned(), low.to_string()));
        if giga > 0 {
            out.push(("Mikrotik-Total-Limit-Gigawords".to_owned(), giga.to_string()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gigawords_split() {
        assert_eq!(split_gigawords(1_000), (1_000, 0));
        assert_eq!(split_gigawords(5 * 1024 * 1024 * 1024), (1_073_741_824, 1));
        assert_eq!(split_gigawords(u64::from(u32::MAX) + 1), (0, 1));
    }
}
