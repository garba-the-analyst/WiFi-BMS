#!/usr/bin/env bash
# Configure FreeRADIUS 3.x (Ubuntu/Debian/Linux Lite) for WiFi-BMS. Safe to run again.
#   sudo bash deploy/install-freeradius.sh <LOCAL_KEY> <ROUTER_IP> <RADIUS_SECRET>
# LOCAL_KEY = the LOCAL_KEY in /etc/wifi-bms/site-agent.env; RADIUS_SECRET = the secret on the router's /radius entry.
# Use letters and digits only (openssl rand -hex 16 is fine). Validated with FreeRADIUS 3.2: config check, accept/reject
# mapping with rate limit, accounting start/interim/stop, and a fail-closed reject when the agent is down.
set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "Run with sudo."; exit 1; }
[ $# = 3 ] || { echo "Usage: sudo bash $0 <LOCAL_KEY> <ROUTER_IP> <RADIUS_SECRET>"; exit 1; }
KEY=$1; ROUTER=$2; SECRET=$3
[[ $KEY =~ ^[A-Za-z0-9]{16,}$ ]] || { echo "LOCAL_KEY: 16+ letters/digits only"; exit 1; }
[[ $SECRET =~ ^[A-Za-z0-9]{8,}$ ]] || { echo "RADIUS_SECRET: 8+ letters/digits only"; exit 1; }
[[ $ROUTER =~ ^[0-9.]+$ ]] || { echo "ROUTER_IP must look like 192.168.88.1"; exit 1; }
HERE=$(cd "$(dirname "$0")" && pwd); D=/etc/freeradius/3.0
[ -d $D ] || { echo "FreeRADIUS 3 not found. Install: sudo apt install -y freeradius freeradius-rest freeradius-utils"; exit 1; }
# Backups of the originals live OUTSIDE sites-enabled (FreeRADIUS would load a copy there as a second server).
B=$D/wifibms-backup; mkdir -p $B
[ -f $B/default.orig ] || cp -L $D/sites-enabled/default $B/default.orig
[ -f $B/clients.conf.orig ] || cp $D/clients.conf $B/clients.conf.orig

install -m 640 -o root -g freerad "$HERE/freeradius-rest.conf" $D/mods-available/rest
ln -sf $D/mods-available/rest $D/mods-enabled/rest
sed "s/CHANGE_ME_LOCAL_KEY/$KEY/" "$HERE/freeradius-wifibms.policy" > $D/policy.d/wifibms
chown root:freerad $D/policy.d/wifibms; chmod 640 $D/policy.d/wifibms

python3 - "$D" "$ROUTER" "$SECRET" <<'PY'
import re, shutil, sys
d, router, secret = sys.argv[1:4]

# --- clients.conf: remove ANY block for this router, whatever it is called ---
# The old name-based regex missed a leftover `client mikrotik` with the same
# IP, so FreeRADIUS refused to start ("Failed to add duplicate client").
c = d + "/clients.conf"
shutil.copy(c, d + "/wifibms-backup/clients.conf.before-install")
lines = open(c).read().splitlines(keepends=True)
ip_re = re.compile(r"ipaddr\s*=\s*" + re.escape(router) + r"\b")
kept, i = [], 0
while i < len(lines):
    m = re.match(r"\s*client\s+([^\s{]+)\s*\{", lines[i])
    if not m:
        kept.append(lines[i]); i += 1; continue
    name = m.group(1)
    depth = lines[i].count("{") - lines[i].count("}")
    block = [lines[i]]; i += 1
    while i < len(lines) and depth > 0:
        block.append(lines[i])
        depth += lines[i].count("{") - lines[i].count("}")
        i += 1
    body = "".join(block)
    if name in ("wifibms-router", "mikrotik") or ip_re.search(body):
        continue  # drop an old/duplicate definition for this router
    kept.extend(block)
t = "".join(kept)
if not t.endswith("\n"):
    t += "\n"
t += "\nclient wifibms-router {\n\tipaddr = %s\n\tsecret = %s\n}\n" % (router, secret)
open(c, "w").write(t)

# --- sites-enabled/default: call the policy once, and trust its accept ---
p = d + "/sites-enabled/default"
shutil.copy(p, d + "/wifibms-backup/default.before-install")
s = open(p).read()

def section(text, name):
    m = re.search(r"(?m)^" + name + r"\s*\{\s*\n", text)
    if not m:
        sys.exit("Unexpected sites-enabled/default layout: no %s section" % name)
    start, depth, i = m.end(), 1, m.end()
    while i < len(text) and depth > 0:
        if text[i] == "{": depth += 1
        elif text[i] == "}": depth -= 1
        i += 1
    return start, i

a_start, a_end = section(s, "authorize")
block = s[a_start:a_end]
if "wifibms_rest" not in block:
    block = "\twifibms_rest\n" + block

# Accept only when the platform answered. An unconditional Auth-Type := Accept
# would let every device online when the voucher check failed or the agent is down.
if "if (ok || updated)" not in block:
    # Remove an older unconditional accept written by a previous version.
    block = re.sub(
        r"(?ms)^[ \t]*update control \{\s*Auth-Type := Accept\s*\}\s*\n",
        "",
        block,
    )
    m = re.search(r"(?m)^([ \t]*)wifibms_rest[ \t]*$", block)
    if m:
        ind = m.group(1)
        gate = "\n".join(ind + line for line in [
            "if (ok || updated) {",
            "\tupdate control {",
            "\t\tAuth-Type := Accept",
            "\t}",
            "}",
        ])
        block = block[:m.end()] + "\n" + gate + block[m.end():]
s = s[:a_start] + block + s[a_end:]

c_start, c_end = section(s, "accounting")
block = s[c_start:c_end]
if "wifibms_rest" not in block:
    s = s[:c_start] + "\twifibms_rest\n" + block + s[c_end:]

open(p, "w").write(s)
PY
echo "Checking the configuration..."
freeradius -XC > /tmp/freeradius-check.log 2>&1 && tail -1 /tmp/freeradius-check.log || { tail -15 /tmp/freeradius-check.log; echo "FAILED: see above"; exit 1; }
systemctl enable freeradius >/dev/null 2>&1 || true
systemctl restart freeradius 2>/dev/null && echo "FreeRADIUS restarted." || echo "(could not restart through systemd here; restart it yourself)"
echo "Done. Expected: 'Configuration appears to be OK' above."
