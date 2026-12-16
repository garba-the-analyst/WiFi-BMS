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
# Run it after a portal/CDN/provider IP change, or from an external cron over
# SSH/REST. (RouterOS `scheduler` is also disabled in `home` mode.)
#
# Paste into Winbox -> New Terminal (or SSH) and press Enter. The backslashes
# keep the whole body as one paste-safe command; RouterOS otherwise loses
# `:local` variables between pasted lines. It prints the result at the end.

# Portal, captive-portal detection, Paystack and the web fonts it loads.
:local portalHosts {"wifi.waste2light.com";"api.paystack.co";"checkout.paystack.com";"js.paystack.co";"paystack.com";"challenges.cloudflare.com";"static.cloudflareinsights.com";"fonts.googleapis.com";"fonts.gstatic.com"}; \
:foreach h in=$portalHosts do={ \
  :do { \
    :local ip [:resolve $h]; \
    :if ([:len [/ip hotspot walled-garden ip find where dst-address=$ip]] = 0) do={ \
      /ip hotspot walled-garden ip add action=accept dst-address=$ip comment="w2l-portal"; \
      :put ("  + " . $ip . "  (" . $h . ")"); \
    } else={ \
      :put ("  = " . $ip . "  (" . $h . ")"); \
    } \
  } on-error={ \
    :log warning ("walled-garden: cannot resolve " . $h); \
    :put ("  ! could not resolve " . $h); \
  } \
}

# Korapay/Korahq and Bachs payment pages and the Webflow CDN behind the marketing site.
:local payHosts {"api.korapay.com";"checkout.korapay.com";"dashboard.korapay.com";"korapay.com";"korahq.com";"www.korahq.com";"cdn.webflow.com";"checkout.bachs.io";"sandbox-checkout.bachs.io";"api.bachs.io";"sandbox-api.bachs.io"}; \
:foreach h in=$payHosts do={ \
  :do { \
    :local ip [:resolve $h]; \
    :if ([:len [/ip hotspot walled-garden ip find where dst-address=$ip]] = 0) do={ \
      /ip hotspot walled-garden ip add action=accept dst-address=$ip comment="w2l-pay"; \
      :put ("  + " . $ip . "  (" . $h . ")"); \
    } else={ \
      :put ("  = " . $ip . "  (" . $h . ")"); \
    } \
  } on-error={ \
    :log warning ("walled-garden: cannot resolve " . $h); \
    :put ("  ! could not resolve " . $h); \
  } \
}

:put "walled-garden refresh complete"
:put ("  portal entries: " . [/ip hotspot walled-garden ip print count-only where comment="w2l-portal"])
:put ("  payment entries: " . [/ip hotspot walled-garden ip print count-only where comment="w2l-pay"])
