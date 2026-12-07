# RouterOS v7 hotspot + RADIUS. Adjust interface names and addresses.
# Replace __PUBLIC_HOST__ before importing. The same file serves every site.
/radius add service=hotspot address=192.168.88.2 secret="radius-shared-secret" timeout=3s
/radius incoming set accept=yes port=3799
# The Hotspot Setup wizard names its profile hsprof1. Check with: /ip hotspot profile print
/ip hotspot profile set [find name=hsprof1] use-radius=yes radius-accounting=yes radius-interim-update=1m login-by=http-pap
# Walled garden: the portal (and its API), Paystack checkout and its assets.
# Customers must reach these BEFORE they have a working login.
/ip hotspot walled-garden add dst-host=__PUBLIC_HOST__
/ip hotspot walled-garden add dst-host=*.paystack.com
/ip hotspot walled-garden add dst-host=*.paystack.co
/ip hotspot walled-garden add dst-host=js.paystack.co
/ip hotspot walled-garden add dst-host=checkout.paystack.com
# Hosted card pages of the other providers (only used when a customer pays by card through them; bank transfer
# stays on our own page and needs none of these). Safe to leave out the providers you do not use.
/ip hotspot walled-garden add dst-host=*.flutterwave.com
/ip hotspot walled-garden add dst-host=*.monnify.com
/ip hotspot walled-garden add dst-host=*.korapay.com
/ip hotspot walled-garden add dst-host=*.bachs.io
# RouterOS 7 "home" device mode marks these host entries "inactivated, not allowed by device-mode".
# If that happens, the separate address list still works:
#   /ip hotspot walled-garden ip add dst-address=<resolved-ip> comment=w2l-pay
# Keep the portal and card-provider addresses there until the router is switched to advanced
# device mode (physical reset), which activates the host entries and follows DNS changes.
# See docs/troubleshooting.md section 9.
# The router's built-in hotspot login page (hotspot/login.html) handles the
# operating system's captive-portal check. That is what opens the portal on a
# phone; no per-phone DNS, VPN or mobile-data change is needed.
# Enable REST for DHCP hints (optional): /ip service enable www-ssl

# FastTrack makes packets skip the hotspot counters AND the speed-limit queues, so per-customer usage is
# badly under-counted and plans are not enforced (docs/troubleshooting.md section 11). Reversible:
#   /ip firewall filter enable [find action=fasttrack-connection]
/ip firewall filter disable [find action=fasttrack-connection]
