# Find which hosts a payment page needs before login (for the hotspot walled garden).
#
# Symptom this solves: a payment page opens fine over MOBILE DATA but, inside the phone's Wi-Fi login sheet
# ("Captive Wi-Fi"), it half-loads and says "could not establish a secure connection". The sheet can only reach
# addresses in the walled garden, so one host the page needs is missing.
#
# Steps (RouterOS terminal; nothing here changes customers' access):
#   1. Paste PART A. It logs every HTTPS connection that a hotspot client makes (before the hotspot blocks it).
#   2. On a phone: join the Wi-Fi, do NOT log in, open the portal, pick a plan, tap the payment button that fails.
#      Wait for the page to fail.
#   3. Paste PART B. It prints each address that was tried, with the name the router's DNS gave it, and the exact
#      command to allow it. Re-run deploy/routeros-walled-garden-refresh.rsc after adding the NAME to its list
#      (so the address stays current), or paste the printed `walled-garden ip add` line for a quick test.
#   4. Paste PART C to switch the logging off. Do not leave it on: it fills the router's log.
#
# Set HOTSPOT-IF to the hotspot's interface (Site 2: vlan10; main site: your hotspot bridge). Check with
# `/ip hotspot print`.

# ---- PART A: start logging ----
/ip firewall mangle add chain=prerouting in-interface=HOTSPOT-IF protocol=tcp dst-port=443 connection-state=new action=log log-prefix="WGLEARN " passthrough=yes comment="bms-wglearn"

# ---- PART B: show what was tried ----
:foreach l in=[/log find where message~"WGLEARN"] do={ \
  :local m [/log get $l message]; \
  :local at [:find $m "->"]; \
  :if ($at > 0) do={ \
    :local rest [:pick $m ($at + 2) [:len $m]]; \
    :local colon [:find $rest ":"]; \
    :local ip [:pick $rest 0 $colon]; \
    :if ([:len [/ip hotspot walled-garden ip find where dst-address=$ip]] = 0) do={ \
      :local name "?"; \
      :do { :set name [/ip dns cache get [find where data=$ip] name] } on-error={}; \
      :put ("NOT ALLOWED: " . $ip . "  name=" . $name . "   /ip hotspot walled-garden ip add action=accept dst-address=" . $ip . " comment=w2l-pay"); \
    } \
  } \
}

# ---- PART C: stop logging ----
/ip firewall mangle remove [find comment="bms-wglearn"]
