# Site 2 hardware setup: CPE510 link, EAP225 APs and the remote workspace

This is the bench-to-roof runbook for the site-2 hardware:

* **2 × TP-Link CPE510** (Pharos, 5 GHz, 300 Mbps) — point-to-point link to the remote workspace.
* **2 × TP-Link EAP225-Outdoor** (Omada AC1200) — paid hotspot at the main site.
* **1 × TP-Link Archer C60** (AC1350) — Wi-Fi at the remote workspace.
* **1 × LiteWave LS1008G** (8-port gigabit, unmanaged) — main-site switch.
* **MikroTik router** — hotspot, RADIUS, DHCP (already running).

Everything is voucher-based. The main site and the remote workspace are both **site-2**, so
the same vouchers work at both ends.

> **Do the whole build on a table first.** Power each device, configure it, prove it with a
> phone, and only then mount it. Every step below says what to check before moving on.

---

## 1. Topology

```
                         SITE 2 — MAIN
  Starlink ── ether1 ── MikroTik ── ether2 ── LS1008G switch ── EAP225 #1 (.21)
                        (hotspot)      │                     └─ EAP225 #2 (.22)
                                       │
                                       └─ ether3 ── CPE510 HUB (10.20.0.10)
                                                         ))) 5 GHz link ((( 
                                                    CPE510 REMOTE (10.20.0.11)
                                                         │
                                              Archer C60 (10.20.0.2, AP mode)
                                                         │
                                              remote-workspace Wi-Fi clients
```

Two separate client networks, both paid:

| Segment | Interface | Client subnet | DHCP | Hotspot |
|---|---|---|---|---|
| Main site (built-in Wi-Fi + EAPs) | `vlan10` (tagged) | `10.10.0.0/22` | `hs-dhcp` | `hotspot1` |
| Remote workspace (Archer C60) | `ether3` (untagged) | `10.20.0.0/22` | `hs-dhcp-remote` | `hotspot-remote` |

The main-site EAPs tag their SSID as **VLAN 10**, exactly like the router's built-in `wlan1`.
The LS1008G is unmanaged, which is fine: it forwards 802.1Q-tagged frames untouched.

The remote site cannot use VLAN 10: the CPE510 passes tagged frames but does **not** untag
them, and the Archer C60 is a consumer router with no 802.1Q support. So the remote link is
**untagged** and gets its own hotspot on `ether3` (same RADIUS, same site-2).

---

## 2. Address and credential plan

Write the real values on paper and label every cable.

| Device | Address | Gateway | Notes |
|---|---|---|---|
| MikroTik | `192.168.88.1` | — | already configured |
| Mini-PC / agent | `192.168.88.2` | `192.168.88.1` | Omada controller here |
| LS1008G switch | unmanaged | — | no IP needed |
| EAP225 #1 | `192.168.88.21` | `192.168.88.1` | SSID `Waste2Light AccessPoint`, VLAN 10 |
| EAP225 #2 | `192.168.88.22` | `192.168.88.1` | same SSID, VLAN 10 |
| CPE510 hub | `10.20.0.10` | `10.20.0.1` | AP mode |
| CPE510 remote | `10.20.0.11` | `10.20.0.1` | Client mode |

> **Units swapped (2026-12-13):** the unit mounted at the hub is the one formerly
> configured as the remote (`C0:3A:55:FD:A6:40`); it has been reconfigured in place as
> the hub — AP mode, SSID `w2l-link-2`, channel 36, IP `10.20.0.10`. The other unit
> (`C0:3A:55:FD:A9:E8`) becomes the remote client (`10.20.0.11`) when it is connected.
> The router's static ARP for `10.20.0.10` already points at `…A6:40`; the `10.20.0.11`
> static ARP was removed and must be re-added for `…A9:E8` at that point. Roles and IPs
> above are unchanged — only which physical box fills each role swapped.
| Archer C60 | `10.20.0.2` | `10.20.0.1` | AP mode, DHCP off |
| CPE link SSID | `w2l-link-2` | — | WPA2-PSK, 5 GHz, hidden optional |
| Client SSID | `Waste2Light AccessPoint` | — | open; the hotspot does the login |

Keep a separate notebook page with: CPE link PSK, device admin passwords, each device MAC,
and which switch port / pole each one uses.

---

## 3. Safety and PoE (read before powering anything)

* **CPE510** uses the **passive 24 V** PoE injector in the box. Never plug it into an
  802.3af/at PoE port or a 48 V injector. Use its own injector.
* **EAP225-Outdoor** accepts **802.3af/at PoE or 24 V passive PoE**. The LS1008G is **not**
  a PoE switch, so use the **24 V injector that came with each EAP**. Do not use a 48 V
  passive injector.
* Do not mix injectors between models. Label each injector with its device.
* Injectors are **indoor only**. The radio/AP end is outdoor; the injector and power brick
  stay inside.
* Use outdoor-rated Cat6, seal every outdoor connector with self-amalgamating tape, and
  leave a **drip loop** so water runs off, not into the port.
* Ground the CPE/AP mounting bracket if the site has a lightning risk. The EAP225-Outdoor
  has 6 kV surge protection, but that is not a substitute for proper grounding.
* Keep cable runs under **100 m** from switch/injector to device.

---

## 4. Bench order

Do them in this order; each one removes a variable for the next.

1. Install the Omada controller on the mini-PC (section 5).
2. Add management DHCP + the remote hotspot to the router (section 6).
3. Configure the two CPE510 radios (section 7).
4. Configure the two EAP225 APs (section 8).
5. Configure the Archer C60 (section 9).
6. Prove the whole path on the bench (section 10).
7. Mount, cable, re-test (section 11).
8. Add the devices to the agent's Devices page (section 12).

---

## 5. Install the Omada Software Controller

The controller is the only way to get per-AP client lists and central SSID/VLAN config.
It runs on the mini-PC at `192.168.88.2`.

### 5.1 Why the versions matter on this PC

* The CPU is an **Intel Core i5 M 460**, which has **no AVX**. MongoDB 5.0 and newer crash
  with `Illegal instruction` on this CPU, so we install **MongoDB 4.4**.
* The Omada package requires **Java 17**. Java 25 is already on the machine but is too new;
  the installer installs 17 and makes it the default `java`.
* The mini-PC has only **3.7 GB RAM**. The controller starts its **own** MongoDB on
  `127.0.0.1:27217` (the system `mongod` on 27017 is only a package dependency). The
  installer caps that MongoDB's cache at 256 MB and the Java heap at 512 MB, so the
  controller does not swap the machine to death.

### 5.2 Run the installer

The package is already downloaded to `~/Downloads/omada/` (a copy is in
`/tmp/opencode/omada/`). The installer finds either. SHA-256:
`4a8d3542ef28eaca22e62cc857a7b08a8ef4269d890d6a013dc948d03cdc4f33`.

```bash
cd ~/Documents/Wifi-BMS
sudo ./deploy/install-omada-controller.sh
```

What it does:

1. installs `openjdk-17-jre-headless` and `jsvc`, and selects Java 17;
2. adds the MongoDB 4.4 repository and installs `mongodb-org-server`;
3. installs the Omada `.deb`;
4. caps the controller's Java heap (`-Xmx512m`) and its own MongoDB cache
   (`--wiredTigerCacheSizeGB 0.25` in `omada.properties`), then **restarts** `tpeap`
   so the running process actually uses them;
5. prints the URL.

### 5.3 First login

1. Browse to **`https://192.168.88.2:8043`** from the laptop (accept the self-signed
   certificate once).
2. Finish the wizard: controller name, admin account, region/timezone.
3. Leave the controller running. It starts at boot.

Check:

```bash
systemctl is-active mongod          # active (package dependency; controller uses 27217)
sudo tpeap status                   # controller is running
ss -ltnp | grep -E ':8043|:8088|:27217'   # UI, HTTP redirect, controller MongoDB
ps -eo args | grep 'OmadaLinuxMain' | grep -o -- '-Xmx[0-9]*m'   # -Xmx512m
grep -o -- '--wiredTigerCacheSizeGB [0-9.]*' \
  /opt/tplink/EAPController/properties/omada.properties  # 0.25
```

If the controller will not start, check `systemctl status mongod` (the system instance)
and `/opt/tplink/EAPController/logs/startup.log` (the controller and its own MongoDB).
`mongod --version` must be 4.4.x on this CPU, not 5/6/7/8.

---

## 6. Router prerequisites (management DHCP + remote hotspot)

The router currently has DHCP **only** on `vlan10`. The EAPs are adopted over the management
LAN, so they need addresses on `192.168.88.0/24`. This also adds the remote hotspot.

Open Winbox → **New Terminal** (or SSH as `admin`) and paste the contents of:

```
deploy/routeros-site2-extra.rsc
```

> **On this build this script has already been imported and verified.** Skip to the
> verification below unless you are rebuilding the router from scratch.

It is guarded, so running it twice is safe. It adds:

* a self-signed certificate and `www-ssl` on 443, so the site agent can use the RouterOS
  REST API (RouterOS will not complete TLS with `certificate=none`);
* `mgmt-pool` `192.168.88.100-199` and `mgmt-dhcp` on `bridge`;
* `ether3` removed from the bridge, with `10.20.0.1/22`;
* `hs-pool-remote`, `hs-dhcp-remote`, `hsprof-remote`, `hotspot-remote`;
* `ip-binding` **bypass** entries for the CPEs and the Archer, so the main LAN can manage
  them (walled-garden only lets clients reach out, not the LAN reach in);
* `ether3` added to the `LAN` interface list — without this the default input firewall
  drops DHCP/DNS from the remote clients;
* customer-isolation rules: no router admin from `ether3`, no remote→management, and no
  traffic between `10.10.0.0/22` and `10.20.0.0/22`.

Verify:

```
/ip dhcp-server print
/ip hotspot print
/ip address print
```

Expected: `mgmt-dhcp` on `bridge`, `hs-dhcp` on `vlan10`, `hs-dhcp-remote` on `ether3`;
`hotspot1` on `vlan10`, `hotspot-remote` on `ether3`.

> The existing NAT rule (`srcnat … masquerade out-interface-list=WAN`) already covers both
> client subnets, so no extra NAT rule is needed for client internet. The router still needs
> a separate `mgmt masq infra` rule so the management LAN can reach the CPEs/Archer;
> `routeros-site2-extra.rsc` adds it together with the `remote-infra` address list and static
> ARP entries.

---

## 7. Configure the two CPE510 radios

The pair is a transparent 5 GHz bridge. Configure them **one at a time**, on the bench,
before mounting.

### 7.1 Bench wiring

1. Plug the CPE's **PoE injector** into mains.
2. Injector **LAN** → laptop (for configuration).
3. Injector **POE** → CPE.
4. Set the laptop's Ethernet to a fixed address **`192.168.0.100/24`**, no gateway.
5. Browse to the radio's default address (commonly **`http://192.168.0.254`**; check the
   label). Log in; the first login forces you to set an admin password.

### 7.2 Hub radio (main site)

Run **Quick Setup** → **Access Point**:

| Setting | Value |
|---|---|
| SSID | `w2l-link-2` |
| Security | WPA2-PSK (AES) |
| PSK | long random password (write it down) |
| Channel width | 20/40 MHz (start with 20 MHz if the link is noisy) |
| Channel | fixed, e.g. **36** (5.180 GHz) |
| LAN IP | `10.20.0.10` |
| Mask | `255.255.252.0` (`/22`) |
| Gateway | `10.20.0.1` |

Then:

* **Network → DHCP Server**: **disable** it (the MikroTik hotspot serves DHCP).
* **Wireless**: set the country/region and the fixed channel above, then set TX power to
  **10 dBm** while the pair is a few metres apart on the bench. Maximum power at that spacing
  overdrives the receiver (RSSI around 0 dBm); raise it only after mounting, aiming for
  roughly -45 to -65 dBm.
* **System → SNMP** (optional, for the Devices page): enable v2c, community other than
  `public`, allow only `192.168.88.2` if the UI permits.

### 7.3 Remote radio (remote workspace)

Set its LAN IP **first**, while it is still on the bench:

* LAN IP `10.20.0.11`, mask `255.255.252.0`, gateway `10.20.0.1`.
* **Network → DHCP Server**: **disable**.

Then **Quick Setup** → **Client**:

* **Survey**, select `w2l-link-2`, enter the same PSK.
* Keep **bridge** behaviour (Client mode is a transparent bridge; do not use “AP Router”
  or “WISP Client Router”, which would NAT and break the hotspot).
* Same channel/width as the hub.

### 7.4 Prove the link on the bench

1. Connect the hub's injector LAN to the MikroTik **ether3**.
2. Connect the remote's injector LAN to the Archer C60's **LAN** port (section 9).
3. From the MikroTik: `/ping 10.20.0.11` and `/ping 10.20.0.2` — 0% loss.
4. On the hub, open the firmware's **Antenna Alignment** / **Wireless Statistics** page and
   aim for **better than -65 dBm**. The platform flags -75 dBm or worse.

> A bench reading around -2 dBm means the radios are too close (or still at high power), not a
> good link. Separate them or lower TX power to 10 dBm before judging the link.

> If the link associates but no client gets an address, check that DHCP is disabled on both
> CPEs and that the remote CPE is in **Client**, not **AP Router**.

---

## 8. Configure the two EAP225-Outdoor APs

### 8.1 Bench wiring

For each EAP:

1. EAP's **24 V PoE injector** → mains.
2. Injector **LAN** → LS1008G switch (or directly to `ether2` for the bench).
3. Injector **POE** → EAP.
4. Power on. The EAP asks for DHCP; the new `mgmt-dhcp` gives it a `192.168.88.x` address.

If you have no DHCP yet, the EAP falls back to `192.168.0.254`; give the laptop
`192.168.0.100/24` and open it there.

### 8.2 Adopt

1. In the Omada controller: **Devices → Pending**.
2. Select each EAP → **Adopt**. Wait for **Connected**.
3. Open each AP → **Config → Network / IP Settings** → **Static**:
   * AP #1: `192.168.88.21`, mask `255.255.255.0`, gateway `192.168.88.1`
   * AP #2: `192.168.88.22`, same mask/gateway
4. Apply and wait for the AP to come back.

### 8.3 Create the paid SSID

**Settings → Wireless Networks → Create New Wireless Network**:

| Setting | Value |
|---|---|
| Name | `Waste2Light AccessPoint` |
| Security | **None** (open) — the MikroTik hotspot does the login |
| VLAN | **10** |
| Client Isolation | **on** (guest isolation) |
| Band | 2.4 GHz + 5 GHz |

Apply to both APs.

### 8.4 Channels (avoid self-interference)

| Radio | Channel |
|---|---|
| MikroTik `wlan1` (2.4 GHz) | fix to **1** |
| EAP #1 2.4 GHz | **6** |
| EAP #2 2.4 GHz | **11** |
| CPE510 link (5 GHz) | **36** |
| EAP #1 5 GHz | **149** |
| EAP #2 5 GHz | **165** |

Set the MikroTik 2.4 GHz channel to 1 so the three 2.4 GHz radios do not overlap:

```
/interface wireless set wlan1 channel=1
```

Lower the EAP transmit power if the two APs are close together. The goal is coverage, not
maximum power.

### 8.5 Controller API for the Devices page

**Settings → Platform Integration → Open API → Add New App**:

* mode **Client**, read-only role;
* copy the **Client ID**, **Client Secret**, **Omada ID**;
* the **site id** is the long code in the browser address while viewing the site.

You will put these in `devices.json` (section 12).

---

## 9. Configure the Archer C60 (remote workspace)

The Archer is a consumer router, so it must be an **access point**, not a router. If it NATs,
remote clients get internet without a voucher and never appear in the hotspot.

1. Connect the **remote CPE's LAN port** to one of the **Archer's LAN ports** (not WAN).
2. Log in to the Archer (default `192.168.0.1` or `tplinkwifi.net`; check the label).
3. Set **LAN IP** to `10.20.0.2`, mask `255.255.252.0`, gateway `10.20.0.1`,
   DNS `10.20.0.1`.
4. **Disable the DHCP server.**
5. Wireless:
   * SSID `Waste2Light AccessPoint` (same name as the main site);
   * security **None** (open);
   * 2.4 GHz channel 1/6/11; 5 GHz a channel away from the CPE link (e.g. 149);
   * disable WPS.
6. If the firmware has an **Operation Mode → Access Point** switch, use it. If not, the
   LAN-to-LAN + DHCP-off setup above is the equivalent.
7. Set a strong admin password.

> **Office extension:** every device behind the Archer (wired or Wi-Fi) lands on the
> `10.20.0.0/22` hotspot and needs a voucher. If office PCs/printers must be free, add them
> later as `ip-binding` bypass entries on `hotspot-remote` (by MAC), or give the office a
> separate SSID/VLAN on managed hardware. Do not put the Archer in router/NAT mode to solve
> this — it bypasses the voucher system entirely.

---

## 10. Prove the whole path on the bench

Do this before mounting.

### 10.1 Main site

1. Phone joins **`Waste2Light AccessPoint`** near an EAP.
2. It should get a **`10.10.x.x`** address and the portal should open.
3. Enter a fresh voucher → internet works.
4. Router: `/ip hotspot active print` shows the session with the EAP as `server=hotspot1`.
5. Admin → **Customers** shows the session.

### 10.2 Remote workspace

1. Phone joins the Archer's **`Waste2Light AccessPoint`**.
2. It should get a **`10.20.x.x`** address and the portal should open.
3. Enter a fresh voucher → internet works.
4. Router: `/ip hotspot active print` shows `server=hotspot-remote`.
5. Admin → **Customers** shows the session (same site-2).

### 10.3 Pre-login walled garden

From a client that has **not** logged in yet, bound to the hotspot interface:

```bash
curl -I http://example.com/                  # 302 -> http://10.20.0.1/login?dst=...
curl -I https://wifi.waste2light.com/        # 200
curl -I https://api.paystack.co/             # 200
curl -I https://api.korapay.com/             # 200
curl -I https://example.com/                 # times out / TLS reset = correctly blocked
```

If the portal or a provider times out, the IP walled garden is stale. Paste
`deploy/routeros-walled-garden-refresh.rsc` (see section 9 of `troubleshooting.md`) and
retest. `device-mode home` blocks host-name entries, so this IP list is what actually works.

### 10.4 RADIUS sanity

```bash
# on the mini-PC
sudo tail -f /var/log/freeradius/radius.log
```

You want `Access-Accept` and `Accounting-Response`, not `bad agent key` or `Access-Reject`.
Each test needs a **fresh** voucher ticket; tickets are single-use.

---

## 11. Mounting and cabling

### 11.1 CPE510 point-to-point

* Mount both units with clear line of sight; aim using the alignment page, not by eye.
* Tighten the mount so wind cannot move the aim; re-check signal after tightening.
* Use outdoor Cat6; seal connectors; drip loop at the radio.
* Label the hub and remote units (they are not interchangeable once configured).
* Record the final signal (dBm) on the address sheet; re-check after a day.

### 11.2 EAP225-Outdoor

* Pole or wall mount with the included bracket; antennas vertical.
* Keep the PoE injector indoors; the cable is the only thing going outside.
* Seal the outdoor connector; drip loop.
* Aim coverage, not power: reduce TX power if the two APs overlap heavily.

### 11.3 Switch and router

* LS1008G indoors, on mains protection (surge strip/UPS if available).
* `ether2` → switch; mini-PC and EAP injectors → switch.
* `ether3` → CPE hub injector (dedicated cable; do not put the CPE hub on the switch).
* Label every port: `router`, `mini-pc`, `AP1`, `AP2`, `CPE-hub`.

### 11.4 Re-test after mounting

Repeat section 10 at the final locations. Mounting changes signal, cable length and
interference; a bench pass does not guarantee a roof pass.

---

## 12. Add the hardware to the Devices page

The agent reads `/etc/wifi-bms/devices.json`. `deploy/routeros-site2-extra.rsc` already
enables the RouterOS REST API on 443 with a self-signed certificate.

**On this build the read-only user is already created** (`agent`, group `readonly-api`) and
its password is in the git-ignored `deploy/devices.site2.local.json`. For a rebuild, create
it with:

```
/user group add name=readonly-api policy=read,api,rest-api
/user add name=agent group=readonly-api password=<long-random-password>
```

Prove it from the mini-PC (the agent accepts the self-signed certificate):

```bash
curl -sk -u agent:<password> https://192.168.88.1/rest/system/resource | head -c 200
```

If that returns JSON, the Devices page can read the router. If it hangs or returns
nothing, check `/ip service print where name=www-ssl` (must have `certificate=w2l-web`).

Start with the router only — `deploy/devices.site2.local.json` already has that collector
and nothing that can fail. Install it now, then add SNMP/Omada once the hardware and
controller exist:

```bash
sudo install -m 640 -o root -g wifibms \
  ~/Documents/Wifi-BMS/deploy/devices.site2.local.json /etc/wifi-bms/devices.json
sudo sed -i 's|^#\?DEVICES_FILE=.*|DEVICES_FILE=/etc/wifi-bms/devices.json|' /etc/wifi-bms/site-agent.env
sudo systemctl restart site-agent
journalctl -u site-agent -n 20 --no-pager
```

When the hardware is up, merge the `ping` entries from `deploy/devices.site2.example.json`
into `/etc/wifi-bms/devices.json` (keep the existing `routeros` block and its password) and
restart the agent. Do **not** copy the example over the live file: it would replace the
router password with the placeholder. Add the Archer and both CPEs by IP; the file is
root-only, so use `sudo` and keep the existing owner/mode.

Check Admin → **Devices**. You should see the router, both CPEs and the Archer. The router's
row also lists the customers the hotspot can see, including devices that have connected but
not signed in yet, and its count covers both the main site and the remote workspace (the
hotspot reads both segments). The Archer and CPEs are marked `bypassed` on the router, so
they are treated as infrastructure and are not counted as customers. An Omada controller is
only needed for per-EAP signal and a per-AP client breakdown; it is not required to see the
clients.

If a source fails, the Error log shows `hardware.collector_failed` with the reason. Remove
example `snmp`/`omada` blocks whose community or IDs still say `REPLACE...`; they would only
fail every minute.

For CPE signal strength, enable SNMP on each CPE and find the signal OID from the mini-PC:

```bash
snmpwalk -v2c -c <community> 10.20.0.10 .1.3.6.1.4.1
```

Put the OID in `metrics.signal_dbm`. If the value is in tenths (e.g. `-600`), set
`"scale": { "signal_dbm": 0.1 }`.

---

## 13. Troubleshooting (site-2 hardware specific)

| Symptom | Likely cause | Fix |
|---|---|---|
| Omada controller won't install | MongoDB 5+ on a non-AVX CPU | Use the installer script; it pins MongoDB 4.4 |
| Controller install fails on Java | Java 25 is the default | Install `openjdk-17-jre-headless`, select Java 17 |
| EAPs never appear in **Pending** | No DHCP on `192.168.88.0/24` | Run `deploy/routeros-site2-extra.rsc`; check `mgmt-dhcp` |
| EAP clients get no address / no portal | SSID VLAN not set to 10 | Set SSID→VLAN 10 in the controller |
| Main EAP clients get `192.168.88.x` instead of `10.10.x` | SSID is untagged or VLAN 10 is not applied | Check the SSID VLAN and that the switch passes tagged frames |
| Remote clients get `192.168.88.x` | Archer is in router mode or CPE hub is on the switch | Archer AP mode, DHCP off; CPE hub on `ether3` |
| Remote clients get no address at all | `ether3` is not in the `LAN` interface list, so the input firewall drops DHCP | Run the router script; `/interface list member print` must show `LAN ether3` |
| Remote clients get `10.20.x` but no portal | Archer is NATing or the hotspot profile address is wrong | AP mode; `hsprof-remote` must have `hotspot-address=10.20.0.1` |
| CPE link associates but no traffic | Remote CPE in AP Router/WISP mode | Use **Client** mode |
| CPE signal worse than -75 dBm | Aim/obstruction | Re-aim, raise the pole, check the alignment page |
| EAP not powering | Wrong injector / non-PoE switch | Use the included 24 V injector; the LS1008G is not PoE |
| CPE not powering | 802.3af port used | Use the CPE's passive 24 V injector only |
| Router date is stale / NTP says `waiting` | No WAN on `ether1`, so NTP cannot sync | Check Starlink→`ether1`; `/ip dhcp-client print` must show a bound lease and a default route. The clock corrects itself once WAN is up. |
| `CoA-NAK` when disconnecting a customer | RouterOS needs `Framed-IP-Address` | Already fixed in the agent; make sure the rebuilt binary is installed |

---

## 14. What to record when done

* Final IP of every device and the switch port it uses.
* CPE link SSID/PSK and the final signal in both directions.
* EAP channels and TX power.
* Omada `Client ID`, `Client Secret`, `Omada ID`, `site id` (in `devices.json`, mode 640).
* A photo of each mounted unit and its cable entry.
* One voucher test at each end, with the session visible in Admin → Customers.
