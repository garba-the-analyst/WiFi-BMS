# Site-2 extra router config: management DHCP, remote-workspace hotspot and the
# route/NAT/ARP needed to manage the remote CPEs and Archer from the LAN.
#
# Paste into Winbox -> New Terminal (or SSH) once. Every block is guarded,
# so running it twice is safe.
#
# Why this is needed
# ------------------
# * The router currently has DHCP only on vlan10 (the hotspot). The EAP225
#   access points are adopted over the management LAN, so they need addresses
#   on 192.168.88.0/24. This adds a small management pool.
# * The remote workspace is reached over a CPE510 point-to-point link. The
#   CPE passes frames transparently but cannot untag VLAN 10 for the consumer
#   Archer C60. So the remote site gets its own UNTAGGED hotspot on ether3,
#   with its own 10.20.0.0/22 pool, using the same RADIUS server/profile.
#   Both hotspots are the same site-2, so vouchers work at either end.

# ---------------------------------------------------------------------------
# 0. HTTPS REST API for the site agent (Devices page)
#    RouterOS needs a real certificate for www-ssl; `certificate=none` opens
#    the port but never completes the TLS handshake.
# ---------------------------------------------------------------------------
:if ([:len [/certificate find where name="w2l-ca"]] = 0) do={
  /certificate add name=w2l-ca common-name=w2l-ca key-usage=key-cert-sign,crl-sign
  /certificate sign w2l-ca name=w2l-ca
}
:if ([:len [/certificate find where name="w2l-web"]] = 0) do={
  /certificate add name=w2l-web common-name=192.168.88.1 key-usage=tls-server
  /certificate sign w2l-web ca=w2l-ca name=w2l-web
}
/ip service set www-ssl certificate=w2l-web address=192.168.88.0/24 disabled=no

# ---------------------------------------------------------------------------
# 1. Management DHCP on the bridge (for the EAPs and a laptop)
# ---------------------------------------------------------------------------
:if ([:len [/ip pool find where name="mgmt-pool"]] = 0) do={
  /ip pool add name=mgmt-pool ranges=192.168.88.100-192.168.88.199
}
:if ([:len [/ip dhcp-server find where name="mgmt-dhcp"]] = 0) do={
  /ip dhcp-server add name=mgmt-dhcp interface=bridge address-pool=mgmt-pool \
    lease-time=1h disabled=no
}
:if ([:len [/ip dhcp-server network find where address="192.168.88.0/24"]] = 0) do={
  /ip dhcp-server network add address=192.168.88.0/24 gateway=192.168.88.1 \
    dns-server=1.1.1.1,8.8.8.8
}

# ---------------------------------------------------------------------------
# 2. Take ether3 out of the management bridge (it becomes the remote segment)
# ---------------------------------------------------------------------------
:if ([:len [/interface bridge port find where interface="ether3"]] > 0) do={
  /interface bridge port remove [find where interface="ether3"]
}

# ---------------------------------------------------------------------------
# 3. Address, pool and DHCP for the remote hotspot
# ---------------------------------------------------------------------------
:if ([:len [/ip address find where address="10.20.0.1/22"]] = 0) do={
  /ip address add address=10.20.0.1/22 interface=ether3 comment="remote hotspot"
}
:if ([:len [/ip pool find where name="hs-pool-remote"]] = 0) do={
  /ip pool add name=hs-pool-remote ranges=10.20.0.20-10.20.3.250
}
:if ([:len [/ip dhcp-server find where name="hs-dhcp-remote"]] = 0) do={
  /ip dhcp-server add name=hs-dhcp-remote interface=ether3 \
    address-pool=hs-pool-remote lease-time=30m disabled=no
}
:if ([:len [/ip dhcp-server network find where address="10.20.0.0/22"]] = 0) do={
  /ip dhcp-server network add address=10.20.0.0/22 gateway=10.20.0.1 \
    dns-server=1.1.1.1,8.8.8.8
}

# ---------------------------------------------------------------------------
# 4. Hotspot profile + server for the remote segment
#    (copy of hsprof1, but with its own hotspot address)
# ---------------------------------------------------------------------------
:if ([:len [/ip hotspot profile find where name="hsprof-remote"]] = 0) do={
  /ip hotspot profile add name=hsprof-remote hotspot-address=10.20.0.1 \
    html-directory=hotspot login-by=http-pap use-radius=yes \
    radius-accounting=yes radius-interim-update=1m \
    nas-port-type=wireless-802.11 radius-mac-format=XX:XX:XX:XX:XX:XX
}
:if ([:len [/ip hotspot find where name="hotspot-remote"]] = 0) do={
  /ip hotspot add name=hotspot-remote interface=ether3 \
    address-pool=hs-pool-remote profile=hsprof-remote \
    idle-timeout=5m addresses-per-mac=2 disabled=no
}

# ---------------------------------------------------------------------------
# 5. Exempt the CPEs and the Archer C60 from the hotspot.
#    `bypassed` lets the main LAN reach them for web UI, ping and SNMP;
#    walled-garden only allows traffic FROM clients TO those addresses.
# ---------------------------------------------------------------------------
:if ([:len [/ip hotspot ip-binding find where address="10.20.0.2"]] = 0) do={
  /ip hotspot ip-binding add address=10.20.0.2 type=bypassed comment="Archer C60"
}
:if ([:len [/ip hotspot ip-binding find where address="10.20.0.10"]] = 0) do={
  /ip hotspot ip-binding add address=10.20.0.10 type=bypassed comment="CPE hub"
}
:if ([:len [/ip hotspot ip-binding find where address="10.20.0.11"]] = 0) do={
  /ip hotspot ip-binding add address=10.20.0.11 type=bypassed comment="CPE remote"
}

# 5a. MAC bypasses are the fallback when the hotspot sees a CPE/Archer frame
#     before it has matched the IP binding. They also keep the management path
#     stable while a device is rebooting.
:if ([:len [/ip hotspot ip-binding find where mac-address="C0:3A:55:FD:A9:E8" and server="hotspot-remote"]] = 0) do={
  /ip hotspot ip-binding add server=hotspot-remote mac-address=C0:3A:55:FD:A9:E8 \
    type=bypassed comment="CPE hub mac (A6:40)"
}
:if ([:len [/ip hotspot ip-binding find where mac-address="C0:3A:55:FD:A6:40" and server="hotspot-remote"]] = 0) do={
  /ip hotspot ip-binding add server=hotspot-remote mac-address=C0:3A:55:FD:A6:40 \
    type=bypassed comment="CPE remote mac (A9:E8)"
}
:if ([:len [/ip hotspot ip-binding find where mac-address="60:83:E7:C8:4D:EA" and server="hotspot-remote"]] = 0) do={
  /ip hotspot ip-binding add server=hotspot-remote mac-address=60:83:E7:C8:4D:EA \
    type=bypassed comment="Archer lan mac"
}

# ---------------------------------------------------------------------------
# 5b. The management LAN must reach the CPEs/Archer on the untagged remote
#     segment, and their replies must come back. Without the address list and
#     source-NAT the hotspot treats the replies as unauthenticated and drops
#     them, which makes .2/.10/.11 flap. Static ARP removes the remaining
#     first-packet/learning delays.
#
#     The accepts are appended before the customer-isolation drops in 5c, so
#     they keep working on a rebuild. No :local is used across lines here:
#     RouterOS drops `:local` variables between separately pasted lines.
# ---------------------------------------------------------------------------
:if ([:len [/ip firewall address-list find where list="remote-infra" and address="10.20.0.2"]] = 0) do={
  /ip firewall address-list add list=remote-infra address=10.20.0.2 comment="Archer C60"
}
:if ([:len [/ip firewall address-list find where list="remote-infra" and address="10.20.0.10"]] = 0) do={
  /ip firewall address-list add list=remote-infra address=10.20.0.10 comment="CPE-A"
}
:if ([:len [/ip firewall address-list find where list="remote-infra" and address="10.20.0.11"]] = 0) do={
  /ip firewall address-list add list=remote-infra address=10.20.0.11 comment="CPE-B"
}
:if ([:len [/ip firewall filter find where comment="remote infra to mgmt"]] = 0) do={
  /ip firewall filter add chain=forward action=accept src-address-list=remote-infra \
    dst-address=192.168.88.0/24 comment="remote infra to mgmt"
}
:if ([:len [/ip firewall filter find where comment="mgmt to remote infra"]] = 0) do={
  /ip firewall filter add chain=forward action=accept src-address=192.168.88.0/24 \
    dst-address-list=remote-infra comment="mgmt to remote infra"
}
:if ([:len [/ip firewall nat find where comment="mgmt masq infra"]] = 0) do={
  /ip firewall nat add chain=srcnat action=masquerade src-address=192.168.88.0/24 \
    dst-address-list=remote-infra comment="mgmt masq infra"
}

:if ([:len [/ip arp find where address="10.20.0.2" and dynamic=no]] = 0) do={
  /ip arp remove [find where address="10.20.0.2"]
  /ip arp add address=10.20.0.2 mac-address=60:83:E7:C8:4D:EA interface=ether3 \
    comment="Archer C60"
}
:if ([:len [/ip arp find where address="10.20.0.10" and dynamic=no]] = 0) do={
  /ip arp remove [find where address="10.20.0.10"]
  /ip arp add address=10.20.0.10 mac-address=C0:3A:55:FD:A6:40 interface=ether3 \
    comment="CPE-A"
}
:if ([:len [/ip arp find where address="10.20.0.11" and dynamic=no]] = 0) do={
  /ip arp remove [find where address="10.20.0.11"]
  /ip arp add address=10.20.0.11 mac-address=C0:3A:55:FD:A9:E8 interface=ether3 \
    comment="CPE-B"
}

# ---------------------------------------------------------------------------
# 5c. Remote segment must be in LAN, or the default input firewall drops
#     DHCP/DNS from the remote clients. Then mirror the main site's rules:
#     no router admin from customers, no customer -> management, and no
#     traffic between the two customer subnets. Keep these drops after 5b.
# ---------------------------------------------------------------------------
:if ([:len [/interface list member find where list="LAN" interface="ether3"]] = 0) do={
  /interface list member add list=LAN interface=ether3
}
:if ([:len [/ip firewall filter find where comment="no admin from remote customers"]] = 0) do={
  /ip firewall filter add chain=input action=drop protocol=tcp in-interface=ether3 \
    dst-port=22,23,8291,8728,8729 comment="no admin from remote customers"
}
:if ([:len [/ip firewall filter find where comment="remote customers cannot reach management"]] = 0) do={
  /ip firewall filter add chain=forward action=drop src-address=10.20.0.0/22 \
    dst-address=192.168.88.0/24 comment="remote customers cannot reach management"
}
:if ([:len [/ip firewall filter find where comment="no main-to-remote customer access"]] = 0) do={
  /ip firewall filter add chain=forward action=drop src-address=10.10.0.0/22 \
    dst-address=10.20.0.0/22 comment="no main-to-remote customer access"
}
:if ([:len [/ip firewall filter find where comment="no remote-to-main customer access"]] = 0) do={
  /ip firewall filter add chain=forward action=drop src-address=10.20.0.0/22 \
    dst-address=10.10.0.0/22 comment="no remote-to-main customer access"
}

# ---------------------------------------------------------------------------
# 7. Walled garden (pre-login portal + payments)
#    `home` device-mode blocks host-name entries, so this script does not add
#    them. Run deploy/routeros-walled-garden-refresh.rsc after this script and
#    again whenever a portal/payment IP changes.
# ---------------------------------------------------------------------------

# ---------------------------------------------------------------------------
# 8. Show the result
# ---------------------------------------------------------------------------
:put "---- management DHCP ----"
/ip dhcp-server print
:put "---- remote hotspot ----"
/ip hotspot print
