# Central deployment

Requirements: a VPS (1 vCPU / 1 GB is enough to start), a domain pointing at it (production: `wifi.waste2light.com`), Docker with Compose v2.

1. `cp .env.example .env`, set `PUBLIC_HOST`, two database passwords, and `PLATFORM_MASTER_KEY` (`openssl rand -hex 32`).
   **Back the master key up offline.**
2. `docker compose up -d db`
3. `docker compose --profile tools run --rm migrate` applies each migration once (recorded in `schema_migrations`),
   then creates the `platform_login` role the API uses. Re-run it after pulling new migrations.
4. Create your establishment (once per business; this is how one install serves several):
   `docker compose run --rm api create-tenant mywifi "My Wi-Fi" site-1 "Main site"`
5. Edit `deploy/config.json` so `tenant` and `site` match step 4. Name, tagline, colour and support phone are set later in
   **Settings → Business details**, so one build serves every establishment. Then
   `docker compose up -d --build api caddy`. The Caddy image builds the web app and obtains a TLS certificate automatically.
6. Create the first system admin: `ADMIN_PASSWORD='long passphrase' docker compose run --rm -e ADMIN_PASSWORD api create-admin mywifi you@example.com system_admin`
   (roles: `system_admin`, `ceo`, `admin`, `customer_rep`; the others are created in the **Staff** page).
7. Sign in at `/admin`. You are asked to turn on 2-step verification first. Then add the Paystack key in Settings, create plans, and
   add your CEO and staff.
8. In each payment provider's dashboard set the webhook URL shown on **Payment gateways** (admin), e.g. `https://<host>/v1/t/mywifi/webhooks/paystack` (see `docs/payments.md`).
9. Create a site key per site (Settings → Site agent keys) and follow `docs/site-setup.md`.

### Second establishment
Repeat step 4 with a new slug, create its system admin (step 6), and point a second host or config at it. Data is separated by
row-level security: staff, customers, plans, vouchers and logs of one establishment are never visible to another.

### 2-step verification
Every staff account must use one method: an authenticator app (always available), an emailed code, or an SMS code. Email and SMS
are offered only when the server is configured for them (otherwise the app is the only option):

| Variable | Purpose |
|---|---|
| `SMTP_URL`, `MAIL_FROM` | email codes, e.g. `smtps://user:pass@smtp.example.com:465` |
| `TERMII_API_KEY`, `TERMII_SENDER_ID` | SMS codes through Termii (written from their documentation; send a test code to your own phone before relying on it) |
| `REQUIRE_2FA=0` | development only: allows sign-in without 2-step verification |

A staff member who loses their phone is reset by their manager (Staff → Manage → Reset 2-step) and enrols again.
Upgrading from an earlier version: existing accounts keep working, the old owner becomes `system_admin`, and each person is asked
to enrol 2-step verification at their next sign-in.

### The error log
**Error log** in the admin area (visible to every staff role) collects problems from the API, database, payments, SMS, email,
the web app, hardware (a site agent that goes silent for 5 minutes, and its recovery), RADIUS and the site agent itself. Each entry
carries a "check first" hint, the request id, details and a stack where there is one; repeats are grouped. Entries are kept 90 days.
Known limit: a failure that cannot be tied to one establishment (a request with no tenant in its address) appears in the server's
own log (`docker compose logs api`) only.

### The Devices page
Admin → **Devices** shows every CPE radio, access point and router with health, signal and the customers on each. It is fed by the site agent (`DEVICES_FILE`); setup, thresholds and the Omada/SNMP/RouterOS options are in docs/site-setup.md. Changes of state land in the Error log as `hardware.device_offline`, `hardware.device_degraded`, `hardware.device_recovered` and `hardware.collector_failed`.

## Backups
`docker compose exec db pg_dump -U owner wifibms | gzip > backup-$(date +%F).sql.gz` nightly, copied off the server.
Test a restore. The `audit_log` hash chain survives a restore; verify with `/admin/audit/verify`.

## Upgrades
```bash
cd ~/wifi-bms && git pull
docker compose build api caddy            # caddy rebuilds the web app (live graphs, gateways screen)
docker compose --profile tools run --rm migrate   # applies 0009 (gateways), 0010 (link totals), 0011 (Korapay, transfers), 0012 (drops speed profiles); skips ones already applied
docker compose up -d api caddy
curl -s https://<host>/healthz            # ok
```
Take a backup first (see Backups). Migrations are additive except `0012_no_speed_ceiling.sql`, which drops the
speed-profile columns and table: plans no longer carry a bandwidth ceiling, and the site agent strips any rate a
still-old platform sends.
After the upgrade: sign in, open **Payment gateways** (Paystack shows as before) and **Live**.
Then update each site PC: `git pull`, rebuild and reinstall the site agent (`docs/site-setup.md`), `sudo systemctl restart site-agent`,
and run `/ip firewall filter disable [find action=fasttrack-connection]` on the router if usage looked too low
(`docs/troubleshooting.md` section 11). Roll back by checking out the previous commit and rebuilding; the new tables are ignored by old code.

Router (walled garden, so card pages of other providers load before login): paste the four `*.flutterwave.com`/`*.monnify.com`/`*.korapay.com`/`*.bachs.io` lines from `deploy/routeros-hotspot.rsc` (they are additive).

WebSockets: nothing to configure in Caddy. Cloudflare must have WebSockets on (default). The CSP in `deploy/Caddyfile`
already allows `wss://$PUBLIC_HOST`.

## One host, one certificate

Everything is served from `https://wifi.waste2light.com`:

| URL | What |
|---|---|
| `/` , `/order/…`, `/member…`, `/connect` | customer portal (captive portal landing, plans, wallet, refund request) |
| `/admin` | staff back office, same web app. Every call it makes needs an `at_` token and the role for that action |
| `/v1/*`, `/healthz` | API (Caddy proxies only these to the `api` container) |

There is no admin subdomain. Hiding `/admin` is not the protection; the sign-in, roles and 2-step verification are.

### Cloudflare
1. DNS: `A  wifi  →  <VPS IP>`. Proxied (orange cloud) is fine.
2. SSL/TLS mode: **Full (strict)**. Caddy holds a valid certificate, so strict works. (Until the first certificate is issued,
   set the record to DNS-only for a minute if validation fails.)
3. Caddy trusts Cloudflare's address ranges (`deploy/Caddyfile`) and reads the visitor's address from `CF-Connecting-IP`.
   Re-check the list at <https://www.cloudflare.com/ips/> from time to time. Without this the rate limits would see
   Cloudflare, not the customer.
4. Firewall the VPS to ports 80/443 (and SSH from your own address).

### The router
- Upload `deploy/routeros-login.html` as the hotspot's `login.html`, replacing `__SITE__` and `__PUBLIC_HOST__` for each router.
  It sends the customer to the portal; the portal then logs them in with a one-time ticket by GET to the router's `link-login-only` address.
- Walled garden: allow the portal host, `*.paystack.com`, `*.paystack.co`, `js.paystack.co`, `checkout.paystack.com`
  so customers can reach the portal and pay before they are online. Add Cloudflare's challenge hosts only if you enable its challenges on the site.
- The router's built-in hotspot login page handles the phone's captive-portal check, so the portal opens with the phone's normal settings.
  The customer does not need to turn off mobile data or change Private DNS. An active VPN can still hide the portal; that is a choice on the phone.
- After login the router sends the customer to `/usage`, which shows the plan or voucher, its status, time and data left, speed and session totals.
- Change `terms.html` (`web/public/terms.html`) to your real terms before launch; have them reviewed for Nigerian law.
