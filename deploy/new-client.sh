#!/usr/bin/env bash
# Set up the platform for a NEW business (a "client"): their name, their first site, their first system admin.
#
# Usage (run from the repository root, on the machine that runs the central stack):
#   deploy/new-client.sh <client-slug> "<Business name>" <first-site-slug> "<First site name>" <admin-email> [support-phone]
# Example:
#   deploy/new-client.sh sunrise "Sunrise Wi-Fi" market "Central Market" owner@sunrise.example 08030000000
#
# It will ask for the admin's password (not echoed, never put on the command line), create the business
# and its first site, create the system admin, and write the web config for that business to
# deploy/clients/<client-slug>/config.json. Nothing is deleted or overwritten: it refuses if the client exists.
set -euo pipefail

if [ "$#" -lt 5 ]; then
  sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
  exit 2
fi
SLUG="$1"; NAME="$2"; SITE="$3"; SITE_NAME="$4"; EMAIL="$5"; PHONE="${6:-}"

case "$SLUG" in *[!a-z0-9-]*|"") echo "client-slug: lowercase letters, digits and dashes only" >&2; exit 2;; esac
OUT="deploy/clients/$SLUG"
[ -e "$OUT/config.json" ] && { echo "$OUT/config.json already exists; refusing to overwrite" >&2; exit 1; }

read -r -s -p "Password for $EMAIL (12+ characters): " PW; echo
[ "${#PW}" -ge 12 ] || { echo "password too short" >&2; exit 1; }

docker compose run --rm api create-tenant "$SLUG" "$NAME" "$SITE" "$SITE_NAME"
ADMIN_PASSWORD="$PW" docker compose run --rm -e ADMIN_PASSWORD api create-admin "$SLUG" "$EMAIL" system_admin
unset PW

mkdir -p "$OUT"
# JSON-escape the two free-text values.
esc() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
cat > "$OUT/config.json" <<JSON
{
  "tenant": "$SLUG",
  "site": "$SITE",
  "brand": "$(esc "$NAME")",
  "supportPhone": "$(esc "$PHONE")",
  "hotspotHosts": []
}
JSON
cat <<DONE

Done. $NAME is set up with its first site "$SITE_NAME".
Next:
  1. Serve it: mount $OUT/config.json as /srv/config.json on the web container of the client's own deployment
     (or on a second web host of this server). See docs/multi-site.md, "Taking this to another business".
  2. Sign in at /admin as $EMAIL, enrol 2-step verification, add the Paystack key (Settings), create plans.
  3. Sites page -> New site for each extra location; Settings -> Site agent keys -> one key per site.
DONE
