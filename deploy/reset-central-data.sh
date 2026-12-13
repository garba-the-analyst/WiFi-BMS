#!/usr/bin/env bash
# Clear voucher, analytics and log data from the central database, keeping
# tenants, sites, plans, staff, gateway settings and ORDER/PAYMENT history.
#
# Run ON the VPS from the wifi-bms repo root:
#   CONFIRM_RESET=yes bash deploy/reset-central-data.sh
#
# What it does, in order:
#   1. pg_dump backup to ~/backups/wifibms-pre-reset-<timestamp>.sql.gz (aborts if empty)
#   2. Prints row counts before
#   3. Deletes, children first (FK-safe):
#        usage_ledger, tethering_flags, sessions, device_bindings, connect_tickets,
#        consents, entitlements, access_codes, devices,
#        net_clients, net_device_samples, net_devices, net_flows, metrics,
#        wan_usage, wan_counters, gateway_events, error_events, audit_log,
#        otp_codes, admin_challenges
#      Orders are KEPT: their access_code_id link is severed (set NULL) first so
#      payment history survives without the voucher codes.
#      usage_ledger/audit_log are append-only by trigger; the deletes run under
#      session_replication_role=replica (the docker 'owner' role is the
#      container superuser, and this whole script is destructive by design).
#   4. Prints row counts after (cleared tables at 0, orders unchanged)
#
# Kept intact: tenants, sites, plans, plan_sites, accounts, wallet_ledger,
# orders, payments, refunds, complaints, admin_users/sessions, member_sessions,
# nodes, node_tokens, tenant_secrets, tenant_gateways(+settings).
# Device snapshots (net_devices etc.) repopulate from the site agent within
# a minute; wan_counters from its next WAN report.
set -euo pipefail

if [ "${CONFIRM_RESET:-}" != "yes" ]; then
  echo "Refusing to run without confirmation. Re-run as:"
  echo "  CONFIRM_RESET=yes bash deploy/reset-central-data.sh"
  exit 1
fi

cd "$(dirname "$0")/.."
mkdir -p "$HOME/backups"
BACKUP="$HOME/backups/wifibms-pre-reset-$(date +%F-%H%M%S).sql.gz"

echo "==> backup: $BACKUP"
docker compose exec -T db sh -c 'pg_dump -U "$POSTGRES_USER" -d "$POSTGRES_DB"' | gzip > "$BACKUP"
[ -s "$BACKUP" ] || { echo "ERROR: backup is empty; aborting before any delete"; exit 1; }
ls -lh "$BACKUP"

COUNT_SQL="
SELECT 'access_codes',      count(*) FROM access_codes
UNION ALL SELECT 'entitlements',    count(*) FROM entitlements
UNION ALL SELECT 'sessions',        count(*) FROM sessions
UNION ALL SELECT 'usage_ledger',    count(*) FROM usage_ledger
UNION ALL SELECT 'connect_tickets', count(*) FROM connect_tickets
UNION ALL SELECT 'devices',         count(*) FROM devices
UNION ALL SELECT 'net_flows',       count(*) FROM net_flows
UNION ALL SELECT 'metrics',         count(*) FROM metrics
UNION ALL SELECT 'wan_usage',       count(*) FROM wan_usage
UNION ALL SELECT 'gateway_events',  count(*) FROM gateway_events
UNION ALL SELECT 'error_events',    count(*) FROM error_events
UNION ALL SELECT 'audit_log',       count(*) FROM audit_log
UNION ALL SELECT 'orders (kept)',   count(*) FROM orders
UNION ALL SELECT 'payments (kept)', count(*) FROM payments;"

echo "==> counts BEFORE"
docker compose exec -T db psql -U owner -d wifibms -At -c "$COUNT_SQL"

echo "==> clearing voucher + analytics + log data"
docker compose exec -T db psql -U owner -d wifibms -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
SET LOCAL session_replication_role = replica;
DELETE FROM usage_ledger;
DELETE FROM tethering_flags;
DELETE FROM sessions;
DELETE FROM device_bindings;
DELETE FROM connect_tickets;
DELETE FROM consents;
DELETE FROM entitlements;
UPDATE orders SET access_code_id = NULL WHERE access_code_id IS NOT NULL;
DELETE FROM access_codes;
DELETE FROM devices;
DELETE FROM net_clients;
DELETE FROM net_device_samples;
DELETE FROM net_devices;
DELETE FROM net_flows;
DELETE FROM metrics;
DELETE FROM wan_usage;
DELETE FROM wan_counters;
DELETE FROM gateway_events;
DELETE FROM error_events;
DELETE FROM audit_log;
DELETE FROM otp_codes;
DELETE FROM admin_challenges;
COMMIT;
SQL

echo "==> counts AFTER (cleared tables must be 0; orders/payments unchanged)"
docker compose exec -T db psql -U owner -d wifibms -At -c "$COUNT_SQL"

echo "Done. Backup kept at: $BACKUP"
echo "Restore if ever needed: gunzip -c $BACKUP | docker compose exec -T db psql -U owner -d wifibms"
