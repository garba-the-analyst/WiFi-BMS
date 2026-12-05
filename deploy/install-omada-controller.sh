#!/usr/bin/env bash
# Install the TP-Link Omada Software Controller on the site mini-PC.
#
# Run with sudo:
#   sudo ./deploy/install-omada-controller.sh [path-to-omada.deb]
#
# Why MongoDB 4.4 and NOT 8.0:
#   This site PC (Intel Core i5 M 460, Arrandale) has no AVX instruction
#   support. MongoDB 5.0+ requires AVX and dies with "Illegal instruction"
#   on this CPU. MongoDB 4.4 is the newest release that runs here, and the
#   Omada package accepts any mongodb-org-server >= 3.0.0 and < 8.1.0.
#
# Why Java 17:
#   The Omada package declares java17-runtime-headless and its pre-install
#   script refuses anything older. Java 25 is installed on this machine but
#   is too new for this controller; install 17 and make it the default java.
#
# The controller listens on:
#   https://<mini-pc>:8043   (web UI)
#   http://<mini-pc>:8088    (redirects to 8043)
set -euo pipefail

DEB="${1:-}"
if [ -z "$DEB" ]; then
  for p in \
    "/home/${SUDO_USER:-$(id -un)}/Downloads/omada/Omada_Network_Application_v6.2.10.17_linux_x64.deb" \
    /tmp/opencode/omada/Omada_Network_Application_v6.2.10.17_linux_x64.deb
  do
    if [ -f "$p" ]; then DEB="$p"; break; fi
  done
fi

if [ "$(id -u)" -ne 0 ]; then
  echo "Run this with sudo:  sudo $0 ${1:-}" >&2
  exit 1
fi

say() { printf '\n\033[1;36m==> %s\033[0m\n' "$*"; }

say "1/5  Installing Java 17 and jsvc"
apt-get update
apt-get install -y openjdk-17-jre-headless jsvc curl gnupg ca-certificates

# Make Java 17 the default so jsvc/`which java` in the controller use it.
JAVA17=/usr/lib/jvm/java-17-openjdk-amd64/bin/java
if [ -x "$JAVA17" ]; then
  update-alternatives --set java "$JAVA17" 2>/dev/null \
    || update-alternatives --install /usr/bin/java java "$JAVA17" 1711
fi
java -version

say "2/5  Installing MongoDB 4.4 (non-AVX build)"
install -d -m 0755 /usr/share/keyrings
curl -fsSL https://www.mongodb.org/static/pgp/server-4.4.asc \
  | gpg --dearmor --yes -o /usr/share/keyrings/mongodb-server-4.4.gpg
echo "deb [ signed-by=/usr/share/keyrings/mongodb-server-4.4.gpg ] https://repo.mongodb.org/apt/ubuntu focal/mongodb-org/4.4 multiverse" \
  > /etc/apt/sources.list.d/mongodb-org-4.4.list
apt-get update
apt-get install -y mongodb-org-server

# This mini-PC has 3.7 GB RAM. The system mongod is only a package
# dependency; the controller actually starts its own mongod on port 27217.
# Cap the system one here and the controller's one after the .deb is in.
if ! grep -q 'cacheSizeGB' /etc/mongod.conf; then
  sed -i '/^storage:/a\  wiredTiger:\n    engineConfig:\n      cacheSizeGB: 0.25' /etc/mongod.conf
fi

systemctl enable --now mongod
sleep 2
if ! systemctl is-active --quiet mongod; then
  echo "ERROR: mongod did not start. Run: systemctl status mongod" >&2
  exit 1
fi
mongod --version | head -1

say "3/5  Installing the Omada controller package"
if [ ! -f "$DEB" ]; then
  echo "ERROR: package not found: $DEB" >&2
  echo "Download it from https://support.omadanetworks.com/en/product/omada-software-controller?resourceType=download" >&2
  exit 1
fi
dpkg -i "$DEB" || { apt-get -f install -y; dpkg -i "$DEB"; }

# Cap the controller heap for this 3.7 GB machine. The package hardcodes
# JAVA_OPTS without -Xmx, so the JVM would default to a quarter of RAM.
CONTROL=/opt/tplink/EAPController/bin/control.sh
if [ -f "$CONTROL" ] && ! grep -q -- '-Xmx512m' "$CONTROL"; then
  sed -i 's|^JAVA_OPTS="-server|JAVA_OPTS="-server -Xms128m -Xmx512m|' "$CONTROL"
fi

# The controller runs its own mongod on 127.0.0.1:27217; cap that one too.
OMP=/opt/tplink/EAPController/properties/omada.properties
if [ -f "$OMP" ] && ! grep -q 'wiredTigerCacheSizeGB' "$OMP"; then
  sed -i '/^eap.mongod.args=/ s|$| --wiredTigerCacheSizeGB 0.25|' "$OMP"
fi

say "4/5  Starting the controller"
# restart, not start: the package's postinst already started it with the
# old heap and MongoDB defaults.
tpeap restart || tpeap start || true
sleep 5
tpeap status || true
systemctl enable tpeap >/dev/null 2>&1 || true

say "5/5  Done"
IP=$(hostname -I | awk '{print $1}')
echo "Open the controller:  https://${IP:-<mini-pc-ip>}:8043"
echo "If the browser warns about the self-signed certificate, accept it once."
