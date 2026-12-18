#!/usr/bin/env bash
# Print RouterOS commands that let UNLOGGED-IN customers reach a payment page by IP address.
#
# Why: on a router in "home" device-mode the hotspot walled-garden refuses host-name entries
# (`dst-host=*.example.com` shows as inactive, docs/troubleshooting.md section 9), so a hosted
# checkout page (Bachs, Flutterwave, Monnify, Korapay, Paystack) never loads before login. IP entries
# are allowed, so we resolve the names here and print one entry per address.
#
# Usage:   deploy/walled-garden-ips.sh checkout.bachs.io api.bachs.io > /tmp/wg.rsc
#          then paste /tmp/wg.rsc into the router terminal (or upload and `/import`).
# Re-run it now and then: CDN addresses change. Entries are tagged `bms-pay`, and the first line
# removes the old ones, so running it again replaces them instead of piling up.
#
# Safe: read-only on this machine, additive on the router, nothing is deleted except earlier `bms-pay` entries.
set -euo pipefail
[ "$#" -ge 1 ] || { echo "usage: $0 host [host...]" >&2; exit 2; }

echo '/ip hotspot walled-garden ip remove [find comment="bms-pay"]'
for host in "$@"; do
  # Letters, digits, dots and dashes only: the name goes into a command the router will run.
  [[ "$host" =~ ^[A-Za-z0-9.-]+$ ]] || { echo "# skipped unsafe name: $host" >&2; continue; }
  ips=$( { getent ahostsv4 "$host" 2>/dev/null || true; } | awk '{print $1}' | sort -u)
  if [ -z "$ips" ]; then echo "# no address found for $host (typo, or no DNS from here)" >&2; continue; fi
  for ip in $ips; do
    echo "/ip hotspot walled-garden ip add action=accept dst-address=$ip comment=\"bms-pay\" # $host"
  done
done
