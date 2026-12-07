# RouterOS v7 hotspot + RADIUS. Adjust interface names and addresses.
/radius add service=hotspot address=192.168.88.2 secret="radius-shared-secret" timeout=3s
/radius incoming set accept=yes port=3799
# The Hotspot Setup wizard names its profile hsprof1. Check with: /ip hotspot profile print
/ip hotspot profile set [find name=hsprof1] use-radius=yes radius-accounting=yes radius-interim-update=1m login-by=http-pap
# Walled garden: portal, Paystack checkout and its assets
/ip hotspot walled-garden add dst-host=wifi.waste2light.com
/ip hotspot walled-garden add dst-host=*.paystack.com
/ip hotspot walled-garden add dst-host=*.paystack.co
# Hosted card pages of the other providers (only used when a customer pays by card through them; bank transfer
# stays on our own page and needs none of these). Safe to leave out the providers you do not use.
/ip hotspot walled-garden add dst-host=*.flutterwave.com
/ip hotspot walled-garden add dst-host=*.monnify.com
/ip hotspot walled-garden add dst-host=*.korapay.com
/ip hotspot walled-garden add dst-host=*.bachs.io
# Enable REST for DHCP hints (optional): /ip service enable www-ssl

# FastTrack makes packets skip the hotspot counters AND the speed-limit queues, so per-customer usage is
# badly under-counted and plans are not enforced (docs/troubleshooting.md section 11). Reversible:
#   /ip firewall filter enable [find action=fasttrack-connection]
/ip firewall filter disable [find action=fasttrack-connection]
