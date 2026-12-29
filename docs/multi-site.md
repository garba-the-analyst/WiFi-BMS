# Many sites, one platform

One central server runs every site. Each site is its own place (the neighbourhood, the workspace, a client's shop) with its own
name, plans and prices, hardware, traffic and customers. Staff switch between sites in the admin; customers only ever see the site
they are standing in.

## How a site is recognised

| Where | How the site is identified |
|---|---|
| Customer portal | The MikroTik hotspot sends people to `https://<host>/?site=<short-name>` (from `login.html`). The portal shows that site's name, welcome message, support phone and plans. |
| Site agent | Each site has its own **site agent key** (`nt_...`). Everything the agent sends (logins, usage, hardware, traffic) lands on that site and cannot land anywhere else. |
| Staff | **Sites** page, and the **Looking at** menu at the top of the left bar. |

The short name (for example `neighbourhood`) is fixed when the site is created because every router's login page uses it. Everything
else (name, status, time zone, address, support phone, welcome message, map position) can be changed remotely at any time.

## Staff: working with sites

* **Switch site.** The left bar shows **Looking at: All sites / Neighbourhood / Workspace**. Overview, Analytics, Orders, Devices and
  Traffic follow your choice. The choice is remembered in your browser. (The menu appears once there are two or more sites.)
* **Sites page.** Every site with plans on sale, device count, customers online now, and when its agent last checked in. CEO and
  system admin can create and edit sites. A site set to *maintenance*, *planned* or *retired* stops selling to customers.
* **Plans per site.** Plans page, edit a plan, **Where it is sold**: *Every site* (the default) or *Only some sites*, with an optional
  price for each site. An empty price uses the plan's base price. The portal, wallet purchases and manual vouchers all use the
  site's own price, and refuse a plan the site does not sell. People who already bought keep exactly what they bought.
* **Devices per site.** Devices page shows the hardware of the chosen site (access points, radios, router, switch): health, signal,
  who is connected. Open a device to give it your own **name, location and notes** (CEO / system admin); the agent never overwrites them.
* **Traffic per site.** Traffic page: data moved, devices talking, top talkers, top destinations, protocols, a time chart and the latest
  conversations, for one site or all.

## Traffic: what is and is not recorded

The site agent reads the MikroTik router's connection table every 30 seconds (read-only, over the router's REST service, the same
login used for the Devices page) and sends the growth in bytes and packets per *source device → destination address and port*.

Recorded: time, source address, destination address, port, protocol, bytes, packets. **Not** recorded: page contents, URLs, domain
names, passwords. Kept 14 days, then deleted. Turn it off at a site with `"no_flows": true` in that site's `devices.json`.
Tell customers in your terms what you log, and check your local obligations (in Nigeria, the NDPA) before relying on it.

Limits to know: the connection table shows what the router tracked; very short connections between two reads can be missed, and
traffic that never passes the router (device to device on the same access point) is not seen.

## Adding another site (about 30 minutes, plus hardware)

1. **Sites → New site**: name, short name, time zone, welcome message.
2. **Plans**: for each plan, choose whether the new site sells it and at what price. New sites do **not** inherit plans that are
   limited to chosen sites, but do get every "Every site" plan.
3. **Settings → Site agent keys**: create a key named after the site. Copy it once.
4. At the new site: set up the MikroTik with `deploy/routeros-hotspot.rsc`, putting `?site=<short-name>` in the login page link
   (`deploy/routeros-login.html`); install the site agent with that key (`docs/agent-setup.md`) and list the hardware in `devices.json`
   (`docs/site-setup.md`).
5. Switch to the site in the admin; the Devices page fills within a minute and the Sites page shows the agent as heard from.

Each site needs its own router, internet and site agent machine. Scale is limited by the central server, not the code: sites are rows,
not deployments. Traffic summaries are the biggest data (about a thousand rows per site per minute at the busiest); the 14-day
clean-up keeps the table bounded.

## Taking this to another business

The code is white-label: nothing is hard-coded to one business except the text in `deploy/config.json`.

1. **Their own deployment (recommended).** Clone the repository onto a server for them, copy `.env.example` to `.env` with their own
   secrets and Paystack account, and follow `docs/deployment.md`. Their data never shares a database with yours.
2. **Run the helper:**
   `deploy/new-client.sh <client-slug> "<Business name>" <first-site-slug> "<First site name>" <admin-email> [support-phone]`
   It creates the business, its first site and its system admin, and writes `deploy/clients/<client-slug>/config.json`
   (mount that as `/srv/config.json`).
3. **Brand.** Sign in to `/admin` → Settings → brand: name, tagline, colour, support phone. Add their domain to the Caddy/Cloudflare
   Tunnel setup (`docs/deployment.md`, `docs/single-box.md`).
4. **Their sites** as above. They get remote access to monitoring and sales from anywhere, with their own staff, roles and 2-step
   verification.
5. **Changing the look further** is a matter of `web/src/style.css` (colours, fonts) and the texts in `web/src/views`.

A second business can instead share your server (`create-tenant` again; row-level security keeps the two apart) but then you carry
their data and uptime. Prefer separate deployments for paying clients.

## Separate plans, prices and vouchers per site

Example: the neighbourhood site sells internet only; the Site 2 workspace sells internet plus power, desk and comfort,
so its prices are higher.

1. Admin → Plans → create a plan for each site (e.g. `Home 1 hour` at ₦100, `Workspace 1 hour` at ₦300).
2. For each plan choose **Only some sites** and tick just its own site. Customers see only their site's plans.
3. Vouchers issued by staff are issued **for a site** and a plan sold there.
4. A voucher (or a wallet purchase) **only works at sites where its plan is sold**. A neighbourhood code used in the
   workspace is refused with "this code is for a different site". This is checked when the customer connects and again when
   the router asks for permission.

Keep one plan per site. A single plan ticked for two sites with different prices can be bought at the cheaper site and then
used at the other, because the voucher belongs to the plan, not the price.
An outside access point on the same site shares that site's plans; to price it separately it needs its own site (own router
or hotspot server) and its own plans.
