#!/bin/sh
# sets up the render server on a linux server that's already linked to the hub (hub/scripts/connect-server.sh).
# runs as root, next to render-server, raytracer, Rocket.toml, render-server.service and render-job.sh;
# scripts/deploy-server.sh copies them over and runs it. safe to run again
#
#   sh setup-server.sh <name> [iface]
#
#   its own address and the hub's come from /etc/wireguard/<iface>.conf (written by server-wireguard.sh)
#   a "render-server" user, the jobs and files in /var/lib/render-server, the config in /etc/render-server
#   the ray tracer in /usr/local/bin/raytracer, Rocket.toml's run_command
#   firewall (if ufw or firewalld is on): the port only from the hub, only on <iface>
set -eu

PORT=7878

say() { echo "[setup] $*"; }
die() { echo "[setup] error: $*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "run me as root (sudo)"
name=${1:-}
iface=${2:-wg0}
printf '%s' "$name" | grep -Eq '^[A-Za-z0-9_-]{1,32}$' || die "usage: setup-server.sh <name> [iface], name is letters, digits, - and _"
printf '%s' "$iface" | grep -Eq '^[A-Za-z0-9_.-]{1,15}$' || die "bad interface name '$iface'"
here=$(cd "$(dirname "$0")" && pwd)
for f in render-server raytracer Rocket.toml render-server.service render-job.sh; do
  [ -f "$here/$f" ] || die "$f should be next to me"
done

conf=/etc/wireguard/$iface.conf
[ -e "$conf" ] || die "no $conf, link this server to the hub first (hub/scripts/connect-server.sh)"
# Address = 10.21.0.5/32 is this server, AllowedIPs = 10.21.0.1/32 is the hub, its one peer
address=$(sed -n 's/^Address *= *\([0-9.]*\).*/\1/p' "$conf" | head -n 1)
hub=$(sed -n 's/^AllowedIPs *= *\([0-9.]*\).*/\1/p' "$conf" | head -n 1)
ip4='^[0-9]{1,3}(\.[0-9]{1,3}){3}$'
printf '%s' "$address" | grep -Eq "$ip4" || die "no Address in $conf"
printf '%s' "$hub" | grep -Eq "$ip4" || die "no AllowedIPs (the hub) in $conf"
say "$iface: this server is $address, the hub is $hub"

say "the render-server user, its folder, the binaries"
# not "render": ubuntu desktops and WSL already have a group by that name, for the GPU
id render-server >/dev/null 2>&1 || useradd --system --home-dir /var/lib/render-server --create-home --shell /usr/sbin/nologin render-server
mkdir -p /var/lib/render-server /etc/render-server
chown render-server: /var/lib/render-server
install -o root -g root -m 755 "$here/render-server" /usr/local/bin/render-server
install -o root -g root -m 755 "$here/raytracer" /usr/local/bin/raytracer
# the stand-in only goes in once, so a ray tracer put in its place stays. run_command is the
# ray tracer now, the stand-in stays for trying the server with ROCKET_RUN_COMMAND
if [ ! -e /usr/local/bin/render-job ]; then
  install -o root -g root -m 755 "$here/render-job.sh" /usr/local/bin/render-job
fi

say "config"
install -o root -g root -m 644 "$here/Rocket.toml" /etc/render-server/Rocket.toml
cat > /etc/render-server/env <<EOF
# made by setup-server.sh: what's different on every server, over Rocket.toml
ROCKET_ADDRESS=$address
ROCKET_HUB_ADDRESS=$hub
ROCKET_SERVER_NAME=$name
EOF

if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "Status: active"; then
  ufw allow in on "$iface" from "$hub" to any port "$PORT" proto tcp comment "render server, the hub only" >/dev/null
  say "ufw: $PORT/tcp open to $hub on $iface"
elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd -q --permanent --add-rich-rule="rule family=ipv4 source address=$hub/32 port port=$PORT protocol=tcp accept"
  firewall-cmd -q --reload
  say "firewalld: $PORT/tcp open to $hub"
fi

say "the service"
sed "s/wg0/$iface/g" "$here/render-server.service" > /etc/systemd/system/render-server.service
systemctl daemon-reload
systemctl enable render-server >/dev/null 2>&1
systemctl restart render-server
sleep 1
systemctl is-active -q render-server || die "render-server didn't start, see journalctl -u render-server"
say "done, $name is listening on $address:$PORT for the hub"
