#!/usr/bin/env bash
# Deploy the Bachs payment fix (and everything up to this commit) to the VPS
# and enable Bachs on the customer portal.
#
# Run this ON the VPS, from inside the wifi-bms checkout (or after unpacking
# the deploy bundle tarball there):
#
#   bash deploy/deploy-vps.sh [repo-dir] [tenant-slug] [public-host]
#
# Defaults: ~/wifi-bms  waste2light  wifi.waste2light.com
#
# It assumes the checkout already contains the new code: either `git pull`
# first (set AUTO_PULL=1 to let this script do it), or unpack the bundle
# tarball over the existing checkout. Nothing secret is in the bundle; the
# Bachs keys already saved in Admin -> Payment gateways stay in the database.
set -euo pipefail

REPO="${1:-$HOME/wifi-bms}"
SLUG="${2:-waste2light}"
HOST="${3:-wifi.waste2light.com}"
cd "$REPO"

if [ "${AUTO_PULL:-0}" = "1" ]; then
  echo "==> git pull --ff-only"
  git pull --ff-only
fi

echo "==> backing up the database"
mkdir -p "$HOME/backups"
docker compose exec -T db sh -c 'pg_dump -U "$POSTGRES_USER" -d "$POSTGRES_DB"' \
  | gzip > "$HOME/backups/wifibms-pre-bachs-$(date +%F-%H%M).sql.gz"
ls -lh "$HOME/backups"/wifibms-pre-bachs-*.sql.gz | tail -1

echo "==> building api + web"
docker compose build api caddy

echo "==> applying migrations (0012 drops the speed profiles)"
docker compose --profile tools run --rm migrate

echo "==> restarting api + caddy"
docker compose up -d api caddy

echo "==> waiting for https://$HOST/healthz"
for i in $(seq 1 30); do
  if curl -fsS -m 5 "https://$HOST/healthz" >/dev/null 2>&1; then
    echo "    healthy after ${i} tries"
    break
  fi
  sleep 4
  [ "$i" = "30" ] && { echo "ERROR: site did not become healthy; check: docker compose logs api caddy"; exit 1; }
done

echo "==> enabling Bachs for tenant '$SLUG' (first in order, keys already saved)"
docker compose exec -T db psql -U owner -d wifibms -v ON_ERROR_STOP=1 <<SQL
SELECT set_config('app.tenant_id',
  (SELECT id::text FROM tenants WHERE slug = '$SLUG'), false);
UPDATE tenant_gateways SET priority = LEAST(priority + 10, 99), updated_at = now()
 WHERE provider <> 'bachs';
UPDATE tenant_gateways SET enabled = true, priority = 1, updated_at = now()
 WHERE provider = 'bachs' AND creds_enc <> '';
SELECT provider, enabled, priority, (creds_enc <> '') AS configured
  FROM tenant_gateways ORDER BY priority;
SQL

echo
echo "Deployed. Now verify in Admin -> Payment gateways:"
echo "  1. Bachs shows On, priority 1, and 'Test keys' passes."
echo "  2. Buy the cheapest plan from a phone on the hotspot and pay with Bachs."
echo "  3. The order provisions and Admin -> Orders shows paid_with = bachs."
