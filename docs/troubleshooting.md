# Troubleshooting: RADIUS, hotspot and site agent

These are real failures hit while bringing up a live site. Each one lists the
**exact log line** to search for, the cause, the fix, and how to avoid it next
time. Read this before changing FreeRADIUS, the router or the agent.

> Placeholders: `<LOCAL_KEY>` = `LOCAL_KEY` in `/etc/wifi-bms/site-agent.env`;
> `<RADIUS_SECRET>` = the router's `/radius` secret (also in `clients.conf`);
> `<NODE_TOKEN>` = the site's `nt_...` token; `<central>` = the platform URL;
> `<agent-ip>` = the mini-PC's LAN address (e.g. `192.168.88.2`).

## How a login actually flows

```
phone → portal /connect (voucher code) → ticket (tk… / tp…)
      → router hotspot → FreeRADIUS → site agent /radius/authorize
      → central /v1/node/radius/authorize → Access-Accept
```

Three different credentials are in play. Fix one hop at a time:

| Hop | Credential |
|---|---|
| router → FreeRADIUS | RADIUS shared secret |
| FreeRADIUS → agent | `X-Agent-Key: <LOCAL_KEY>` |
| agent → central | `Authorization: Bearer <NODE_TOKEN>` |

**A ticket is single-use.** The central platform sets `authorised_at` on the
first successful authorize; a second authorize with the same ticket is rejected
by design. Always generate a fresh ticket per test.

**RADIUS authorize expects the ticket, not the voucher code.** Testing with the
raw 8-character code returns `unknown ticket`.

---

## 1. `{"error":"bad agent key"}` in the FreeRADIUS log

```
ERROR: (N) rest: ERROR: Server returned:
ERROR: (N) rest: ERROR: {"error":"bad agent key"}
```

**Cause.** `policy.d/wifibms` sends an `X-Agent-Key` that is not the agent's
`LOCAL_KEY` (usually left over from an earlier key).

**Fix.**

```bash
sudo sed -i -E 's/X-Agent-Key: *[^"]+/X-Agent-Key: <LOCAL_KEY>/' \
  /etc/freeradius/3.0/policy.d/wifibms
sudo grep X-Agent-Key /etc/freeradius/3.0/policy.d/wifibms
sudo freeradius -XC && sudo systemctl restart freeradius
```

**Avoid.** When rotating `LOCAL_KEY`, update the agent env *and*
`policy.d/wifibms`, then restart both services.

---

## 2. A valid voucher still gets `Access-Reject`

`radclient` returns `Access-Reject` with **no** `Reply-Message`, and the
FreeRADIUS log shows no `rest` error (the REST call itself returned 200).

**Cause A — the agent is called twice.** A bare `rest` next to `wifibms_rest`
in the `authorize` section makes two authorize calls. The first consumes the
single-use ticket; the second rejects it.

```bash
sudo grep -n -A10 '^authorize {' /etc/freeradius/3.0/sites-enabled/default
```

Wrong (two calls):

```
authorize {
	wifibms_rest
	update control { Auth-Type := Accept }
	preprocess
	rest                    # ← remove this
	update control { Auth-Type := Accept }
}
```

Right (one call):

```
authorize {
	wifibms_rest
	update control {
		Auth-Type := Accept
	}
	...
}
```

**Cause B — the trust rule is missing.** Without
`update control { Auth-Type := Accept }`, FreeRADIUS runs PAP, finds no
`Cleartext-Password`, and rejects. The agent's 200 alone is not enough.

**Fix.** Keep exactly one `wifibms_rest` (the policy adds the header and calls
`rest`), followed by the `Auth-Type := Accept` update. Remove any bare `rest`.

**Avoid.** Never add a bare `rest` to `authorize` or `accounting` when the
`wifibms_rest` policy exists — the policy already calls `rest`.

---

## 3. Accounting fails / no `Accounting-Response`

The login works but the session never appears in admin, or radclient times out
on port 1813, with `bad agent key` in the log.

**Cause.** The `accounting` section calls a bare `rest`, which bypasses the
policy that adds `X-Agent-Key`.

**Fix.** The accounting section should be just:

```
accounting {
	wifibms_rest
}
```

Then `sudo freeradius -XC && sudo systemctl restart freeradius`.

**Verify.** A start must return a response:

```bash
printf 'Acct-Status-Type=Start,User-Name=<ticket-user>,Acct-Session-Id=test1,Calling-Station-Id=AA-BB-CC-DD-EE-FF,Framed-IP-Address=10.10.3.247,Acct-Input-Octets=0,Acct-Output-Octets=0\n' \
  | radclient -x -t 5 -r 1 127.0.0.1:1813 acct testing123
# Received Accounting-Response
```

---

## 4. `CoA-NAK` — admin disconnect / speed changes do nothing

```
ERROR site_agent::service: router CoA failed; will retry on the next update
error=radclient coa failed: ... Expected CoA-ACK got CoA-NAK
```

**Cause.** RouterOS only matches a live hotspot session for CoA/Disconnect when
the request carries **`Framed-IP-Address`** (the session's address). Sending only
`User-Name` + `Acct-Session-Id` is NAK'd.

**Fix.** The agent includes `Framed-IP-Address` from the accounting request
(`site-agent/src/control.rs`). Rebuild and reinstall the agent after changing it.

**Verify manually** (expect `CoA-ACK`):

```bash
printf 'User-Name = "<ticket-user>"\nFramed-IP-Address = "<session-ip>"\nMikrotik-Rate-Limit = "2000k/2000k"\n' \
  | radclient -x -t 3 -r 1 <router-ip>:3799 coa <RADIUS_SECRET>
```

**Avoid.** Do not assume `Acct-Session-Id` is enough on RouterOS; include the
session IP. Also confirm `/radius incoming` is `accept: yes port: 3799`.

---

## 5. FreeRADIUS will not start

### `Failed to add duplicate client ...`

Two `client` blocks share the same IP (for example an old `client mikrotik`
plus `client wifibms-router`). Keep one block. The installer now removes **any**
block for the router IP, whatever its name.

### `Duplicate virtual server "default"`

A backup such as `sites-enabled/default.bak` is loaded as a second server.
Backups must live **outside** `sites-enabled/`, e.g.
`/etc/freeradius/3.0/wifibms-backup/`.

**Always** validate before restarting:

```bash
sudo freeradius -XC | tail -1     # Configuration appears to be OK
sudo systemctl restart freeradius
```

---

## 6. Login succeeds but the customer has no internet

Check the router's default route:

```
/ip route print where dst-address=0.0.0.0/0
```

If a stale route points at the mini-PC (a "temporary bench upstream"), client
traffic is split away from the real WAN and breaks. Remove every default route
that is not the Starlink/WAN route. Then verify `/ping 8.8.8.8` and
`/ip hotspot active print`.

---

## 7. `unknown ticket` when testing with the voucher code

The RADIUS authorize path expects the portal-issued ticket, not the 8-character
voucher. Get a fresh ticket first:

```bash
curl -s -X POST https://<central>/v1/t/<tenant>/connect \
  -H 'content-type: application/json' \
  -d '{"code":"ABCD2345","site":"site-2","mac":"AA:BB:CC:DD:EE:FF","accept_terms":true}'
# {"username":"tk...","password":"tp_...","expires_in_secs":120}
```

Then send that username/password to FreeRADIUS. Never reuse a ticket.

---

## 8. RouterOS `/radius` says `Network unreachable` but ping works

The `/radius` **status** is a cached health indicator and can be stale from
before a fix. It updates on the next request; it is not proof of a broken path.
Verify directly instead:

```bash
# from the FreeRADIUS host
ss -lunp | grep -E ':1812|:1813'
printf 'User-Name=x,User-Password=y\n' | radclient -x -t 5 127.0.0.1:1812 auth testing123
```

Also confirm the router can ping `<agent-ip>` and that `/radius` has the right
address and secret.

---

## 9. Walled garden shows `inactivated, not allowed by device-mode`

This label can be stale. Check `/system device-mode print` (`hotspot: yes`) and
whether the portal domain has hits (`/ip hotspot walled-garden print`). If the
portal is reachable before login, it is working; if not, add the portal domain
to the walled garden.

## 10. Turn on per-request logs

FreeRADIUS ships with `auth = no`, so `/var/log/freeradius/radius.log` stays
empty even while logins work. Enable one line per request with:

```bash
sudo ~/Documents/Wifi-BMS/deploy/enable-radius-logging.sh
```

It sets `auth = yes` inside the `log { }` block, keeps `auth_badpass` and
`auth_goodpass` off (never log the password), adds `detail` to the
`accounting { }` block for Start/Interim/Stop files, validates with
`freeradius -XC`, and restarts the service. Then:

```bash
sudo tail -f /var/log/freeradius/radius.log
sudo tail -f /var/log/freeradius/radacct/192.168.88.1/detail-*
```

An `Access-Request` / `Login OK` / `Access-Accept` sequence confirms the
router reached FreeRADIUS and the agent accepted the ticket. If the request
never appears, the problem is between the router and port 1812, not the agent.

The script backs up `radiusd.conf` and `sites-enabled/default` to
`/var/backups/freeradius/` first (never inside `sites-enabled/`, which would
load them as a duplicate server). If `freeradius -XC` fails it restores both
files automatically and does not restart. To undo manually, copy the
`.bak.<timestamp>` files back and `sudo systemctl restart freeradius`.

---

## Quick triage checklist

1. `systemctl is-active freeradius site-agent`
2. `curl -H 'X-Agent-Key: <LOCAL_KEY>' http://127.0.0.1:8081/healthz` → `ok`
3. `curl -H 'Authorization: Bearer <NODE_TOKEN>' -X POST https://<central>/v1/node/metrics -H 'content-type: application/json' -d '{"metrics":[]}'` → 200
4. `sudo freeradius -XC` → `Configuration appears to be OK`
5. `ss -lunp | grep -E ':1812|:1813'` → listening on `0.0.0.0`
6. Portal `/connect` → fresh ticket; `radclient` → `Access-Accept`
7. Accounting start → `Accounting-Response`
8. Router: `/ip hotspot active print` shows the client; `/ping <agent-ip>` is 0% loss
9. CoA test with `Framed-IP-Address` → `CoA-ACK`

## Notes for AI agents and future developers

- **Read the exact JSON error.** `{"error":"..."}` means a configuration/auth
  failure (bad key, missing fields). `{"reply:Reply-Message":...}` is a normal
  business reject (unknown/used ticket, no data left).
- **Do not trust RouterOS status fields** (`/radius` status, walled-garden
  "inactivated"); test the actual packet path.
- **Never test the same ticket twice.** The first authorize consumes it.
- **Do not put backups in `sites-enabled/`.**
- **Do not add a bare `rest` beside `wifibms_rest`.** One policy call only.
- **RouterOS CoA needs `Framed-IP-Address`.** Without it you get `CoA-NAK`.
- **The three secrets are independent.** Changing one does not change the
  others; update router, `clients.conf` and the agent env together.
- **Prefer `radclient` + a fresh portal ticket** over guessing. It isolates the
  FreeRADIUS/agent path from the phone and the router.
