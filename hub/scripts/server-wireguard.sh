#!/bin/sh
# the server's side of a link to the hub. runs on the linux server as root; connect-server.sh copies it
# over ssh and runs it twice, before and after AddDevice. works by hand too:
#
#   sh server-wireguard.sh prepare <iface> <port>
#       install WireGuard if it's missing, make this server's key, print its public key
#   sh server-wireguard.sh configure <iface> <port> <address> <hub key> <hub address> <hub endpoint>
#       write /etc/wireguard/<iface>.conf with the hub as its peer, open the port, bring it up,
#       wait for the first handshake with the hub. run again with the same values, it changes nothing
set -eu

MARK="# made by server-wireguard.sh"

say() { echo "[server] $*"; }
die() { echo "[server] error: $*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "run me as root (sudo)"

cmd=${1:-}
iface=${2:-wg0}
port=${3:-51820}
conf=/etc/wireguard/$iface.conf
keyfile=/etc/wireguard/$iface.key

printf '%s' "$iface" | grep -Eq '^[A-Za-z0-9_.-]{1,15}$' || die "bad interface name '$iface'"
printf '%s' "$port" | grep -Eq '^[0-9]{1,5}$' || die "bad port '$port'"

# a wg0 that something else made is left alone
check_conf_is_mine() {
  if [ -e "$conf" ] && ! head -n 1 "$conf" | grep -qF "$MARK"; then
    die "$conf is already there and wasn't made by this script, pick another interface (--iface)"
  fi
}

install_wireguard() {
  if command -v apt-get >/dev/null 2>&1; then
    apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq wireguard-tools iproute2 >/dev/null
  elif command -v dnf >/dev/null 2>&1; then dnf install -y -q wireguard-tools
  elif command -v yum >/dev/null 2>&1; then yum install -y -q wireguard-tools
  elif command -v pacman >/dev/null 2>&1; then pacman -Sy --noconfirm --needed wireguard-tools
  elif command -v zypper >/dev/null 2>&1; then zypper --non-interactive install wireguard-tools
  elif command -v apk >/dev/null 2>&1; then apk add -q wireguard-tools
  else die "no package manager I know (apt, dnf, yum, pacman, zypper, apk), install wireguard-tools by hand"
  fi
}

prepare() {
  if command -v wg >/dev/null 2>&1 && command -v wg-quick >/dev/null 2>&1; then
    say "WireGuard is installed"
  else
    say "installing WireGuard"
    install_wireguard
    command -v wg-quick >/dev/null 2>&1 || die "installed, but there's still no wg-quick"
  fi

  # the tools are no use without the kernel part (built in since Linux 5.6)
  ip link del dev hubwgcheck >/dev/null 2>&1 || true
  ip link add dev hubwgcheck type wireguard 2>/dev/null || die "this kernel ($(uname -r)) can't make WireGuard interfaces"
  ip link del dev hubwgcheck

  check_conf_is_mine
  mkdir -p /etc/wireguard
  chmod 700 /etc/wireguard
  if [ -s "$keyfile" ]; then
    say "using the key from last time ($keyfile)"
  else
    (umask 077 && wg genkey > "$keyfile")
    say "made a key ($keyfile)"
  fi
  echo "PUBLIC_KEY=$(wg pubkey < "$keyfile")"
}

open_port() {
  if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "Status: active"; then
    ufw allow "$port/udp" comment "hub wireguard" >/dev/null
    say "ufw: opened $port/udp"
  elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
    firewall-cmd -q --permanent --add-port="$port/udp" && firewall-cmd -q --reload
    say "firewalld: opened $port/udp"
  fi
}

# we knock on the hub right away and then every 25 s (PersistentKeepalive)
wait_for_hub() {
  say "waiting for the hub (up to 40 s)"
  i=0
  while [ $i -lt 40 ]; do
    last=$(wg show "$iface" latest-handshakes | awk '{print $2}')
    if [ -n "$last" ] && [ "$last" != 0 ]; then
      say "handshake with the hub"
      echo "LINK=up"
      return
    fi
    sleep 1
    i=$((i + 1))
  done
  say "no handshake with the hub after 40 s"
  echo "LINK=down"
}

configure() {
  address=${4:-} hub_key=${5:-} hub_address=${6:-} hub_endpoint=${7:-}
  ip4='[0-9]{1,3}(\.[0-9]{1,3}){3}'
  printf '%s' "$address" | grep -Eq "^$ip4\$" || die "bad address '$address'"
  printf '%s' "$hub_address" | grep -Eq "^$ip4\$" || die "bad hub address '$hub_address'"
  printf '%s' "$hub_endpoint" | grep -Eq "^$ip4:[0-9]{1,5}\$" || die "bad hub endpoint '$hub_endpoint'"
  printf '%s' "$hub_key" | grep -Eq '^[A-Za-z0-9+/]{43}=$' || die "bad hub key '$hub_key'"
  [ -s "$keyfile" ] || die "no key yet, run prepare first"
  check_conf_is_mine

  new="$conf.new"
  (umask 077 && cat > "$new" <<EOF
$MARK, link to the hub
[Interface]
Address = $address/32
ListenPort = $port
PrivateKey = $(cat "$keyfile")

[Peer]
# the hub
PublicKey = $hub_key
Endpoint = $hub_endpoint
AllowedIPs = $hub_address/32
PersistentKeepalive = 25
EOF
  )
  # same as before and up: a restart would only drop the live session
  if [ -e "$conf" ] && [ "$(cat "$new")" = "$(cat "$conf")" ] && ip link show "$iface" >/dev/null 2>&1; then
    rm -f "$new"
    say "$conf hasn't changed and $iface is up, leaving it alone"
  else
    mv "$new" "$conf"
    say "wrote $conf"
    open_port
    if [ -d /run/systemd/system ]; then
      systemctl enable "wg-quick@$iface" >/dev/null 2>&1
      systemctl restart "wg-quick@$iface"
    else
      wg-quick down "$iface" >/dev/null 2>&1 || true
      wg-quick up "$iface" >/dev/null 2>&1
    fi
    say "$iface is up: $address, the hub is $hub_address at $hub_endpoint"
  fi
  wait_for_hub
}

case "$cmd" in
  prepare) prepare ;;
  configure) configure "$@" ;;
  *) die "usage: server-wireguard.sh prepare <iface> <port> | configure <iface> <port> <address> <hub key> <hub address> <hub endpoint>" ;;
esac
