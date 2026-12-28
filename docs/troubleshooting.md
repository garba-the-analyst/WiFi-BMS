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
printf 'User-Name = "<ticket-user>"\nFramed-IP-Address = "<session-ip>"\nSession-Timeout = "3600"\n' \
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

This is real on RouterOS 7 in **home** device mode: the hotspot is allowed, but every static
`/ip hotspot walled-garden` (host-name) entry is marked inactive with that comment and allows
nothing. The separate `/ip hotspot walled-garden ip` (address) list is not affected. That is why
the portal, Paystack and Korapay still work: their current Cloudflare addresses are in the IP
list.

Check the three tables:

```
/system device-mode print
/ip hotspot walled-garden print terse
/ip hotspot walled-garden ip print terse
```

Add or refresh an address (resolve it from a machine behind the router first):

```
getent ahostsv4 js.paystack.co
/ip hotspot walled-garden ip add dst-address=<ip> comment=w2l-pay
```

The repository ships `deploy/routeros-walled-garden-refresh.rsc`, which resolves the whole
set on the router and adds only the missing entries:

* `w2l-portal`: `wifi.waste2light.com`, Paystack (`api`, `checkout`, `js`, apex), Cloudflare
  Turnstile/insights, and Google Fonts;
* `w2l-pay`: Korapay (`api`, `checkout`, `dashboard`, apex), Korahq, Bachs (`checkout`, `api`, sandbox hosts)
  and the Webflow CDN.

Paste it into the router terminal after any portal/payment change, or run the same body from
an external cron over SSH/REST. Check the result with:

```
/ip hotspot walled-garden ip print terse
```

The durable fix is to switch the router to **advanced** device mode, which activates the host
entries and follows DNS changes. It needs physical confirmation:

```
/system device-mode/update mode=advanced
```

then press the router's reset button within 5 minutes. Home mode is restored the same way.
Until then, keep the IP list current; a provider that moves to a new address is blocked before
login even though its host entry looks present.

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

## 11. Analytics shows far less data than customers used (FastTrack)

**Symptom.** A phone downloaded 300+ MB of games; Analytics and the customer's session show about 3 MB. The
Overview shows the red box "Customer usage looks too low", or "Measured at router" is many times larger than
"Counted per customer".

**Cause.** Usage per customer is the RADIUS accounting the router reports for each hotspot session
(`Acct-Input-Octets` = what the customer **uploaded**, `Acct-Output-Octets` = what they **downloaded**; the
platform adds the `Acct-*-Gigawords` part, see `radius::update`). If the router has a **FastTrack** rule
(`/ip firewall filter` with `action=fasttrack-connection`, present in MikroTik's default firewall), packets of
established connections skip the hotspot counters, connection tracking and queues, so they are never counted.
Only the start of each connection is counted: a few MB for a 300 MB download.

**Confirm (on the router, read-only).**

```
/ip firewall filter print where action=fasttrack-connection
/interface print stats where name=ether1
```

If the first command lists a rule, FastTrack is on. `rx-byte` / `tx-byte` of the internet port (`ether1`) are
exact whatever FastTrack does; compare them with the Overview. The platform already does this for you: the site
agent reports those counters every 15 s (`/v1/node/wan`) and the Overview shows them as
"Internet used (measured at the router, exact)".

**Fix (makes per-customer counts correct; reversible).**

```
/ip firewall filter disable [find action=fasttrack-connection]
```

Cost: the router's CPU does more work per packet. On a small router (hAP/RB951) check
`/system resource print` while a download runs; if CPU stays near 100 %, keep FastTrack off for correctness and
use a stronger router, or accept the exact link total instead of per-customer figures. To undo:
`/ip firewall filter enable [find action=fasttrack-connection]`.

**Also true with FastTrack on:** per-user accounting is bypassed, because fasttracked packets
skip the queue path entirely. That is a second reason to disable it on a hotspot.

**Avoid.** Never re-import MikroTik's default firewall onto a hotspot router without removing the FastTrack
rule. `deploy/routeros-hotspot.rsc` disables it. Do not "fix" the numbers by adding the WAN total to sessions:
the WAN total is the truth for the link; per-customer is the attribution. Keep both.

**Reading the numbers.** Download = what customers pulled = WAN `rx` = sessions' `bytes_out`. Upload = WAN `tx` =
sessions' `bytes_in`. The old screens had these two labels swapped; if you see Download and Upload reversed in a
copy of the UI, it is out of date.

## 12. Live graph: no data, "Reconnecting…", or "No data from the site"

The Live page and the Overview chart read a WebSocket at `wss://<host>/v1/t/<tenant>/admin/live`. The site agent
reads the router's internet port about twice a second and pushes batches to `/v1/node/live` once a second.

| Badge | Meaning | Check |
|---|---|---|
| Live | readings arriving | nothing to do |
| No data from the site | socket works, no readings for 6 s | the site PC / agent / router (below) |
| Reconnecting… | the browser lost the socket | your internet; the VPS; Cloudflare |
| Signed out | session expired or revoked | sign in again |

**"No data from the site".** On the site PC:

```bash
sudo journalctl -u site-agent -n 80 --no-pager | grep -i "live speed\|link totals"
```

- `live speed: router not read (will keep trying)`: the REST login to the router fails. Check `devices.json`
  (`url`, `user`, `pass`) and that `/ip service` has `www-ssl` (or `www`) enabled for the agent's address.
- `the router has no interface with that name`: set `"live_interface": "ether1"` (your internet port) in the
  router's entry in `devices.json`; restart the agent.
- `live speed not delivered`: the agent cannot reach the VPS. Same checks as the metrics push (triage item 3).
- To turn the feature off for a weak router: `"no_live": true`.

**Load on a small router.** Reading the counters twice a second is light, but the agent slows itself down
(up to once per 2 s) when the router answers slowly, so it never starves the hotspot. The browser still redraws
every 500 ms. The chart shows a gap, never a zero, when nothing arrived.

**"Reconnecting…" forever, but the rest of the admin works.** Something in front of the API drops WebSockets.
- Caddy needs no setting (it proxies upgrades). Confirm the CSP in `deploy/Caddyfile` has
  `connect-src 'self' wss://{$PUBLIC_HOST}`; the browser console says "violates Content Security Policy" otherwise.
- Cloudflare: WebSockets must be on (Network tab; it is by default). Cloudflare closes sockets idle for ~100 s;
  the platform sends a heartbeat every 5 s and a ping every 20 s, so it should never idle.
- Server log lines: `too many live connections` (429) = more than 20 tabs from one address, 60 per business,
  300 in total. Close old tabs. A cross-site page gets 403 (Origin check): make sure `PUBLIC_BASE_URL` is exactly
  the address in the browser.

**What the server never does.** It never stores live readings (two-minute memory ring only) and never replays
them. After an API restart the chart starts empty and fills within seconds. The *exact totals* are different:
they are stored (5-minute buckets, `wan_usage`) and survive restarts and outages, because the agent sends
absolute counter values, and the platform stores the difference.

## 13. Notes on how the live pipeline is hardened (read before changing it)

- The token is sent as the first WebSocket message, never in the URL (URLs end up in logs).
- Sample times come from the SERVER's clock. A site PC with a wrong clock cannot move points around the chart.
- Agent input is validated: at most 8 samples per batch, finite numbers, 0 to 10 Gbit/s, 10 batches/s per site.
- The browser session is re-checked every 60 s. Logging out or removing a user closes their sockets.
- Counters that go DOWN are a router reboot: everything since the reset is counted, nothing is invented.
  A checkpoint implying more than 10 Gbit/s is ignored (treated as corrupt) but becomes the new baseline.
- Everything is bounded in memory: 240 samples per site, 2,000 sites, idle rings dropped after 10 minutes.
- The hub, socket counters and breaker are process-global (`OnceLock`) because `AppState` is built by hand in
  tests; do not add fields to it for this.
- Tests: `cargo test -p platform-api --lib live` (unit) and `api/tests/live_monitoring.rs` (real database + real socket).

## 14. Customer paid by transfer but the plan did not activate

1. Ask for the **order reference** (shown on the payment page, `ord_...`). Admin → Orders: status `pending` means nothing was
   confirmed yet; `refund_flagged` means the amount did not match (see Payments needing review).
2. The customer can press **I have sent the money**; that asks the provider directly (`POST /v1/t/<tenant>/orders/<ref>/check`,
   20 per minute per order). If the provider says paid, access is granted at once.
3. Still `pending`: Admin → Payment gateways → the provider's card shows failures and the last error. A webhook that never
   arrives is usually a wrong webhook URL or secret in the provider's dashboard (docs/payments.md). Server log lines:
   `payment.webhook_rejected` (bad signature/secret), `payment not confirmed yet` (provider says not paid).
4. A transfer of a **different amount** is never granted automatically. Refund it or top up the difference by agreement.
5. `bank transfer is not available right now` on the portal: no enabled provider can take a transfer. An account
   on our own page needs Paystack, Flutterwave, Monnify or Korapay with working keys (check **Test keys**);
   with only Bachs enabled, the button instead opens Bachs' hosted page showing a one-off bank-transfer
   account number for the order. If that page says no payment method is available, the `NGN_BANK_TRANSFER`
   corridor is not enabled on the Bachs account.
6. Card box does not open on the portal: the browser console says "Content Security Policy". Confirm `deploy/Caddyfile` allows
   `https://js.paystack.co` (script) and `https://checkout.paystack.com` (frame), then `docker compose up -d --build caddy`.
   If the script is blocked the portal falls back to the hosted page by itself. On the hotspot, the provider hosts must be in the
   walled garden before login.

## 15. A customer says the speed is poor

**First, confirm there is no per-user queue.** Plans deliberately carry no bandwidth ceiling
(time/data budgets only), and neither the platform nor the site agent ever sends a
`Mikrotik-Rate-Limit`, so no `<hotspot-...>` dynamic queue should exist:

```
/queue simple print stats          # should be empty while nobody is connected
/ip hotspot active print
```

If a dynamic queue with a `max-limit` is present, an older platform/agent build is still
capping the session: rebuild and reinstall the site agent (it strips any rate attribute),
and redeploy the platform without speed profiles (migration `0012_no_speed_ceiling.sql`).

What is left is the site's real capacity, which every customer shares:

* the router forwards roughly **35-40 Mbps total** on this box (RB951Ui-2HnD, 600 MHz, FastTrack
  deliberately off for per-user accounting). CPU reaches 55-100% at that rate and occasionally
  stalls `/rest` for 2-2.5 s, which is why the agent's live read now uses a 4 s timeout and one retry;
* the 5 GHz CPE link is 144 Mbps PHY (`-5 dBm`, 100 Mbps Ethernet at the remote end);
* the WAN itself measured ~41 Mbps to Cloudflare and ~35 Mbps to Google through the router.

So with several customers downloading at once, each one feels slow even though no plan caps
them. There is no setting to raise: the fix is fewer simultaneous heavy downloads, a faster
router, or a bigger WAN link.

Other things that look like "slow internet":

* a client on the 2.4 GHz `Waste2Light Workspace` radio far from the router: check its
  `signal-strength` and `tx-rate` in `/interface wireless registration-table`;
* the main EAPs being offline, leaving customers on the router's weaker built-in radio (or on
  a 2.4 GHz band). Power/uplink the EAPs first, and prefer the 5 GHz SSID.

## 16. A payment page (Bachs, Flutterwave, ...) does not load on the captive portal

**What happens.** The customer taps "Pay by card", the browser is sent to the provider's hosted page, and the
page never loads or times out. Our own pages (bank transfer, Paystack card box) are not affected.

**Why.** A customer who has not logged in can only reach what the hotspot walled garden allows. Two things
break this:

1. The provider's checkout host is not in the walled garden at all (it is often not the same name as its API,
   for example a separate checkout or CDN host).
2. On a router in `home` device-mode, host-name entries (`dst-host=*.bachs.io`) show as **inactive**
   (section 9), so even a correct entry does nothing. IP entries do work.

**Find the real host** (VPS):
```
docker compose exec db psql -U postgres wifibms -c \
  "select gateway, authorization_url from orders where gateway='bachs' order by created_at desc limit 3;"
```
The host in `authorization_url` is the page the customer is sent to. If there is no row, the order never got a
checkout address: open **Payment gateways**, press **Test keys** on Bachs, and read the answer (a rejected key
or a wrong sandbox/live key is the other common cause; sandbox keys start `sk_sandbox_`).

**Allow it by address** (works in home device-mode):
```
deploy/walled-garden-ips.sh <checkout-host> <api-host> > /tmp/wg.rsc   # on any machine with DNS
```
Paste `/tmp/wg.rsc` into the router terminal. Check with `/ip hotspot walled-garden ip print where comment=bms-pay`.
Re-run it when the page stops loading again, because CDN addresses change. The durable fix is the router's
device-mode `advanced` (physical reset within 5 minutes, see section 9), after which the `dst-host` lines in
`deploy/routeros-hotspot.rsc` work and no refresh is needed.

**Quick test from a phone that has not logged in:** open the `authorization_url` host in the phone browser. If it
loads, the walled garden is fine and the problem is the key or the order; if not, it is the walled garden.

## 17. How vouchers count time (and when they end)

| Pass | Counts | Ends when |
|---|---|---|
| Hourly (connected time under a day) | Only minutes the device really used (at least 20 KB that minute). Idle and away time is free. | The connected minutes are used up, **or** the device has had no active minute for the plan's away limit (default 1 hour), **or** its validity window (default 24 h from first use) closes. |
| Daily / weekly / monthly | Wall-clock window from the first connection (1 / 7 / 30 days). | The window closes. Being away never ends it. The router also enforces the end with a session timeout. |
| Data plan | Bytes used. | The bytes run out or the window closes. |

The "away limit" is set per plan (**Plans**, field "Ends if the device stays away"): blank = automatic (1 hour for
hourly, none for the rest), a number of hours, or 0 = never. A device that goes quiet while still connected is
disconnected after 5 minutes (the idle timeout) and the away clock then runs from its last active minute.
Unused minutes of an abandoned pass are forfeited, not refunded. The background sweep (every few minutes) marks
abandoned passes expired so the admin screens agree; reconnecting is refused immediately either way.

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
10. `/ip firewall filter print where action=fasttrack-connection` → nothing (else usage is under-counted, section 11)
11. Admin → Live shows the badge "Live" (section 12)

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
- **Per-customer usage is an attribution, the router's port counters are the truth.** If they disagree,
  suspect FastTrack (section 11) before suspecting the code.
- **A gap in the live graph is correct behaviour** when the site sent nothing. Do not "fix" it by drawing zeros.
- **Prefer `radclient` + a fresh portal ticket** over guessing. It isolates the
  FreeRADIUS/agent path from the phone and the router.

## 18. Payment works over mobile data but fails inside the Wi-Fi login sheet

Symptom: a customer connected to the Wi-Fi taps a pay button. The provider's page (Bachs, Korapay/OPay...)
half-loads, then the phone says "Hotspot login cannot open the page because it could not establish a secure
connection". The same payment works when the phone uses mobile data, and the code arrives.

Cause: before login the phone's login sheet is tied to the Wi-Fi and can reach only the addresses in the hotspot
walled garden. A provider's page pulls from several hosts (checkout, API, assets, and for "Pay with OPay" the
`opaycheckout.com` pages). One missing host breaks the page. A phone that falls back to mobile data hides the
problem, which is why it works "outside" the Wi-Fi; a customer with no data cannot pay at all.

Fix:
1. Paste `deploy/routeros-walled-garden-refresh.rsc` on the router (it now includes OPay, more Bachs/Korapay,
   Flutterwave and Monnify hosts). Do this on every site's router, and again after any provider change.
2. If a page still fails in the login sheet, run `deploy/routeros-walled-garden-learn.rsc` (PART A, try the payment
   from an un-logged-in phone, PART B, PART C). It prints the addresses the page tried that are not allowed; add
   their names to the refresh script's `payHosts` list and run it again.
3. Prefer bank transfer for customers: the account number is shown on our own page, which is always reachable.
   That needs a transfer-capable provider (Paystack, Flutterwave, Monnify or Korapay); Bachs is hosted-only.
