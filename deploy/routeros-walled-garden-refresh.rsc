# Refresh the hotspot pre-login walled garden for the central portal.
#
# Why this exists
# ---------------
# RouterOS `home` device-mode refuses DNS-name walled-garden entries
# (`/ip hotspot walled-garden` shows them "inactivated, not allowed by
# device-mode"). The hotspot then cannot tell that a pre-login HTTPS request is
# for the portal and redirects/blocks it, so the voucher page never loads.
#
# IP-based entries (`/ip hotspot walled-garden ip`) are allowed in `home` mode.
# This script resolves the portal, payment-provider and web-font hostnames on
# the router and keeps the IP entries up to date. It is idempotent: existing
# entries are left alone and only newly resolved addresses are added.
#
# IMPORTANT (2026-12-29): `:resolve` returns only ONE address per hostname, but
# Cloudflare-backed hosts (Bachs, OPay, …) rotate between several IPv4 addresses.
# A phone whose DNS answer is the other address still fails TLS pre-login — this
# is exactly the "page loaded, then secure-connection error" symptom. So this
# script does NOT rely on `:resolve` alone: it walks the router DNS cache and
# adds EVERY cached A record for each hostname, then resolves once more (which
# populates the cache) and re-walks. Re-run it after any provider/CDN change.
#
# Run it after a portal/CDN/provider IP change, or from an external cron over
# SSH/REST. (RouterOS `scheduler` is also disabled in `home` mode.)
#
# Paste into Winbox -> New Terminal (or SSH) and press Enter. The backslashes
# keep the whole body as one paste-safe command; RouterOS otherwise loses
# `:local` variables between pasted lines. It prints the result at the end.

# Portal, captive-portal detection, Paystack and the web fonts it loads.
# For each host: resolve once (populates the DNS cache with all A records the
# resolver returns), then add EVERY cached A record for that name — not just
# the single address `:resolve` hands back.
:local portalHosts {"wifi.waste2light.com";"api.paystack.co";"checkout.paystack.com";"js.paystack.co";"paystack.com";"challenges.cloudflare.com";"static.cloudflareinsights.com";"fonts.googleapis.com";"fonts.gstatic.com"}; \
:foreach h in=$portalHosts do={ \
  :do { :local one [:resolve $h]; } on-error={ :log warning ("walled-garden: cannot resolve " . $h); :put ("  ! could not resolve " . $h); }; \
  :foreach rec in=[/ip dns cache find where name=$h type=A] do={ \
    :local ip [/ip dns cache get $rec data]; \
    :if ([:len [/ip hotspot walled-garden ip find where dst-address=$ip]] = 0) do={ \
      /ip hotspot walled-garden ip add action=accept dst-address=$ip comment="w2l-portal"; \
      :put ("  + " . $ip . "  (" . $h . ")"); \
    } \
  } \
}

# Korapay/Korahq, Bachs, OPay (Korapay's "Pay with OPay" page lives on opaycheckout.com), Flutterwave and Monnify
# payment pages, and the Webflow CDN behind the marketing site. A name that does not exist is only logged, never fatal.
# A phone's captive-portal sheet can reach ONLY addresses listed here: a payment page that works in the normal
# browser (over mobile data) but fails inside the Wi-Fi login sheet is missing a host. Find it with
# deploy/routeros-walled-garden-learn.rsc and add the name to the list below.
:local payHosts {"api.korapay.com";"checkout.korapay.com";"dashboard.korapay.com";"korapay.com";"korahq.com";"www.korahq.com";"cdn.webflow.com";"checkout.bachs.io";"sandbox-checkout.bachs.io";"api.bachs.io";"sandbox-api.bachs.io";"bachs.io";"www.bachs.io";"cdn.bachs.io";"assets.bachs.io";"static.korapay.com";"merchant-api.korapay.com";"express.opaycheckout.com";"opaycheckout.com";"www.opaycheckout.com";"checkout.opaycheckout.com";"cashierapi.operapay.com";"operapay.com";"api.flutterwave.com";"checkout.flutterwave.com";"checkout.monnify.com";"api.monnify.com";"secure.flutterwave.com";"www.flutterwave.com";"flutterwave.com";"monnify.com";"www.monnify.com";"checkout.korapay.com";"paystack.com";"www.paystack.com";"standard.paystack.co";"checkout.paystack.co";"api.paystack.com";"js.paystack.com";"images.bachs.io";"pay.bachs.io"}; \
:foreach h in=$payHosts do={ \
  :do { :local one [:resolve $h]; } on-error={ :log warning ("walled-garden: cannot resolve " . $h); :put ("  ! could not resolve " . $h); }; \
  :foreach rec in=[/ip dns cache find where name=$h type=A] do={ \
    :local ip [/ip dns cache get $rec data]; \
    :if ([:len [/ip hotspot walled-garden ip find where dst-address=$ip]] = 0) do={ \
      /ip hotspot walled-garden ip add action=accept dst-address=$ip comment="w2l-pay"; \
      :put ("  + " . $ip . "  (" . $h . ")"); \
    } \
  } \
}

:put "walled-garden refresh complete"
:put ("  portal entries: " . [/ip hotspot walled-garden ip print count-only where comment="w2l-portal"])
:put ("  payment entries: " . [/ip hotspot walled-garden ip print count-only where comment="w2l-pay"])
