#!/usr/bin/env bash
# Turn on per-request FreeRADIUS logging for troubleshooting.
#
#   sudo ./deploy/enable-radius-logging.sh
#
# What it changes
# ---------------
# * radiusd.conf  log { auth = yes }
#     Writes one line per Access-Request / Access-Accept / Access-Reject to
#     /var/log/freeradius/radius.log.
# * radiusd.conf  auth_badpass = no, auth_goodpass = no
#     Keeps the actual password out of the log. Do not turn these on.
# * sites-enabled/default  accounting { detail }
#     Writes one detail file per NAS per day under
#     /var/log/freeradius/radacct/<nas-ip>/, so Start/Interim/Stop are visible.
#
# The script backs up both files, runs `freeradius -XC`, and only restarts
# the service if the configuration validates.
set -euo pipefail

CONF=/etc/freeradius/3.0/radiusd.conf
SITE=/etc/freeradius/3.0/sites-enabled/default
BACKUP_DIR=/var/backups/freeradius
STAMP=$(date +%Y%m%d%H%M%S)

if [ "$(id -u)" -ne 0 ]; then
  echo "Run this with sudo:  sudo $0" >&2
  exit 1
fi

say() { printf '\n\033[1;36m==> %s\033[0m\n' "$*"; }

# Backups must live outside sites-enabled/ and mods-enabled/, otherwise
# FreeRADIUS loads the .bak files too and dies with "Duplicate virtual server".
mkdir -p "$BACKUP_DIR"

say "Moving stray backup files out of the loaded directories"
find /etc/freeradius/3.0/sites-enabled /etc/freeradius/3.0/mods-enabled \
     -maxdepth 1 -type f -name '*.bak.*' -print -exec mv -t "$BACKUP_DIR" {} + 2>/dev/null || true

say "Backing up the FreeRADIUS config"
cp -a "$CONF" "$BACKUP_DIR/radiusd.conf.bak.$STAMP"
cp -a "$SITE" "$BACKUP_DIR/default.bak.$STAMP"
echo "  $BACKUP_DIR/radiusd.conf.bak.$STAMP"
echo "  $BACKUP_DIR/default.bak.$STAMP"

say "Enabling auth logging inside log { }"
# Handle both "auth = no" and a commented "# auth = no".
sed -i -E '/^log \{/,/^\}/ s/^([[:space:]]*)#?[[:space:]]*auth([[:space:]]*)=[[:space:]]*no/\1auth\2= yes/' "$CONF"
# If the block has no auth directive at all, add one.
if ! awk '/^log \{/,/^\}/' "$CONF" | grep -qE '^[[:space:]]*auth[[:space:]]*='; then
  sed -i '/^log {/a\	auth = yes' "$CONF"
fi
# Never log the password itself.
sed -i -E '/^log \{/,/^\}/ s/^([[:space:]]*)auth_badpass([[:space:]]*)=[[:space:]]*yes/\1auth_badpass\2= no/' "$CONF"
sed -i -E '/^log \{/,/^\}/ s/^([[:space:]]*)auth_goodpass([[:space:]]*)=[[:space:]]*yes/\1auth_goodpass\2= no/' "$CONF"

say "Enabling accounting detail files"
if ! awk '/^[[:space:]]*accounting[[:space:]]*\{/,/^[[:space:]]*\}/' "$SITE" \
     | grep -qE '^[[:space:]]*detail([[:space:]]|$)'; then
  sed -i -E '/^[[:space:]]*accounting[[:space:]]*\{/a\	detail' "$SITE"
fi

say "Checking the configuration"
if ! freeradius -XC >/tmp/freeradius-check.log 2>&1; then
  echo "Configuration check FAILED; restoring the previous files." >&2
  tail -30 /tmp/freeradius-check.log >&2
  cp -a "$BACKUP_DIR/radiusd.conf.bak.$STAMP" "$CONF"
  cp -a "$BACKUP_DIR/default.bak.$STAMP" "$SITE"
  echo "Restored both files; FreeRADIUS was not restarted." >&2
  exit 1
fi
echo "  configuration OK"

say "Restarting FreeRADIUS"
systemctl restart freeradius
sleep 1
systemctl is-active freeradius

say "Result"
echo "--- log { } ---"
awk '/^log \{/,/^\}/' "$CONF"
echo "--- accounting { } ---"
awk '/^[[:space:]]*accounting[[:space:]]*\{/,/^[[:space:]]*\}/' "$SITE"
echo
echo "Now log in with a voucher, then watch:"
echo "  sudo tail -f /var/log/freeradius/radius.log"
echo "  sudo tail -f /var/log/freeradius/radacct/192.168.88.1/detail-*"
