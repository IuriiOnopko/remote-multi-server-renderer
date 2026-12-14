#!/bin/sh
# sets up the hub's server (ubuntu / debian, as root). safe to run again
#   WireGuard wg0: the hub is 10.20.0.1 for your devices and 10.21.0.1 for render servers
#   firewall: ssh and WireGuard from anywhere, the hub (8000) only from your devices,
#             forwarding only from your devices to the Pi
#   the hub: its own user, hub-link as the one thing it may sudo, a systemd service
#
#   sh setup-server.sh     (next to hub-link.sh and hub.service)
#
# after it: /usr/local/bin/hub, /etc/hub/Rocket.toml, your devices as [Peer]s in wg0.conf (see README)
set -eu

PORT=51820
DEVICES=10.20.0 # your devices: .2 Mac, .3 iPhone, .4 Pi
SERVERS=10.21.0 # render servers, hub-link adds them
PI=$DEVICES.4   # your devices may reach it through the hub

here=$(cd "$(dirname "$0")" && pwd)
say() { echo "[setup] $*"; }
[ "$(id -u)" -eq 0 ] || { echo "run me as root" >&2; exit 1; }

say "packages"
apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq wireguard-tools ufw >/dev/null

if [ ! -e /etc/wireguard/wg0.conf ]; then
  say "wg0, with a new key"
  mkdir -p /etc/wireguard
  chmod 700 /etc/wireguard
  (umask 077 && cat > /etc/wireguard/wg0.conf <<EOF
# the hub: your devices on $DEVICES.0/24, render servers on $SERVERS.0/24
# render servers come and go through hub-link (the "# hub device" blocks)
[Interface]
Address = $DEVICES.1/24, $SERVERS.1/24
ListenPort = $PORT
PrivateKey = $(wg genkey)
EOF
  )
fi

say "forwarding on, ufw decides what may pass"
echo "net.ipv4.ip_forward = 1" > /etc/sysctl.d/90-hub.conf
sysctl -q -p /etc/sysctl.d/90-hub.conf

say "firewall"
ufw allow 22/tcp comment "ssh" >/dev/null
ufw allow "$PORT/udp" comment "wireguard" >/dev/null
ufw allow in on wg0 from "$DEVICES.0/24" to any port 8000 proto tcp comment "hub, your devices only" >/dev/null
ufw route allow in on wg0 out on wg0 from "$DEVICES.0/24" to "$PI" comment "your devices -> pi" >/dev/null
ufw --force enable >/dev/null

say "wg0 up"
systemctl enable wg-quick@wg0 >/dev/null 2>&1
systemctl is-active -q wg-quick@wg0 || systemctl start wg-quick@wg0

say "the hub's user, hub-link, the service"
id hub >/dev/null 2>&1 || useradd --system --home-dir /var/lib/hub --create-home --shell /usr/sbin/nologin hub
mkdir -p /etc/hub
install -o root -g root -m 755 "$here/hub-link.sh" /usr/local/sbin/hub-link
# a file with a dot in its name is skipped by sudo, so the check happens before it counts
echo "hub ALL=(root) NOPASSWD: /usr/local/sbin/hub-link" > /etc/sudoers.d/hub-link.new
chmod 440 /etc/sudoers.d/hub-link.new
visudo -cqf /etc/sudoers.d/hub-link.new
mv /etc/sudoers.d/hub-link.new /etc/sudoers.d/hub-link
install -o root -g root -m 644 "$here/hub.service" /etc/systemd/system/hub.service
systemctl daemon-reload
systemctl enable hub >/dev/null 2>&1
if [ -x /usr/local/bin/hub ] && [ -e /etc/hub/Rocket.toml ]; then
  systemctl restart hub
fi

say "done, the hub's public key: $(wg show wg0 public-key)"
