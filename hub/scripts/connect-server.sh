#!/usr/bin/env bash
# connects a linux server to the hub over WireGuard. run it on a machine in the hub's tunnel (the laptop)
#
#   scripts/connect-server.sh [options] user@server
#
#   --name NAME        what the hub calls it (default: the server's hostname)
#   --endpoint IP      the server's public address, for the hub (default: the one ssh reached)
#   --port PORT        WireGuard port on the server (default: 51820)
#   --iface IFACE      WireGuard interface on the server (default: wg0)
#   --hub URL          the hub (default: http://10.20.0.1:8000)
#   --ssh-option OPT   handed to ssh as -o OPT, more than one is fine (Port=2222, IdentityFile=...)
#
# 1. ssh: install WireGuard on the server if it's missing, make its key       (server-wireguard.sh prepare)
# 2. hub: AddDevice with that key and the endpoint, the hub adds the server
#    as a peer of its wg0 and sends back its public key, endpoint, address   (POST /devices)
# 3. ssh: write the server's wg0 with the hub as the peer, bring it up        (server-wireguard.sh configure)
# 4. wait for the first handshake
set -euo pipefail

name="" endpoint="" port=51820 iface=wg0 hub="http://10.20.0.1:8000" target=""
# one ssh login for every step
ssh_opts=(-o ControlMaster=auto -o "ControlPath=/tmp/hub-connect-%C" -o ControlPersist=120)

say() { echo "[connect] $*"; }
die() { echo "[connect] error: $*" >&2; exit 1; }
usage() { sed -n '3,12p' "$0" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }
valid() { printf '%s' "$2" | grep -Eq "^($1)\$"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --name) name=${2:?--name needs a value}; shift 2 ;;
    --endpoint) endpoint=${2:?--endpoint needs a value}; shift 2 ;;
    --port) port=${2:?--port needs a value}; shift 2 ;;
    --iface) iface=${2:?--iface needs a value}; shift 2 ;;
    --hub) hub=${2:?--hub needs a value}; hub=${hub%/}; shift 2 ;;
    --ssh-option) ssh_opts+=(-o "${2:?--ssh-option needs a value}"); shift 2 ;;
    -h|--help) usage ;;
    -*) die "unknown option $1 (see --help)" ;;
    *) [ -z "$target" ] || die "one server at a time"; target=$1; shift ;;
  esac
done
[ -n "$target" ] || usage 1
valid '[0-9]{1,5}' "$port" || die "bad port '$port'"

here=$(cd "$(dirname "$0")" && pwd)
[ -f "$here/server-wireguard.sh" ] || die "server-wireguard.sh should be next to this script"

curl -fsS --max-time 5 "$hub/ping" >/dev/null || die "can't reach the hub at $hub, is the WireGuard tunnel up?"
say "hub is up at $hub"

# where ssh reached the server, its hostname, whether we're root there
info=$(ssh "${ssh_opts[@]}" "$target" 'echo "$SSH_CONNECTION"; hostname; id -u') || die "ssh to $target failed"
log=$(mktemp)
cleanup() {
  rm -f "$log"
  ssh "${ssh_opts[@]}" "$target" "rm -f /tmp/server-wireguard.sh" >/dev/null 2>&1 || true
  ssh "${ssh_opts[@]}" -O exit "$target" >/dev/null 2>&1 || true
}
trap cleanup EXIT

server_ip=$(echo "$info" | sed -n 1p | awk '{print $3}')
server_host=$(echo "$info" | sed -n 2p)
sudo="sudo -n" tty=()
if [ "$(echo "$info" | sed -n 3p)" = 0 ]; then
  sudo=""
elif [ -t 0 ]; then
  sudo="sudo" tty=(-t) # a terminal, so sudo can ask for the password
fi

[ -n "$name" ] || name=$(printf '%s' "$server_host" | tr -c 'A-Za-z0-9_-' '-' | cut -c1-32)
valid '[A-Za-z0-9_-]{1,32}' "$name" || die "bad name '$name', use --name"
[ -n "$endpoint" ] || endpoint=$server_ip
endpoint=${endpoint#[}
endpoint=${endpoint%]}
case "$endpoint" in
  *:*) endpoint="[$endpoint]:$port" ;; # IPv6
  *) endpoint="$endpoint:$port" ;;
esac

# runs server-wireguard.sh on the server as root, shows its output and keeps it in $log
on_server() {
  ssh "${ssh_opts[@]}" ${tty[@]+"${tty[@]}"} "$target" "$sudo sh /tmp/server-wireguard.sh $*" | tee "$log"
}
from_log() { tr -d '\r' < "$log" | sed -n "s/^$1=//p" | tail -n 1; }

ssh "${ssh_opts[@]}" "$target" "cat > /tmp/server-wireguard.sh" < "$here/server-wireguard.sh"

say "1/4 WireGuard on $target ($server_host)"
on_server prepare "$iface" "$port"
key=$(from_log PUBLIC_KEY)
valid '[A-Za-z0-9+/]{43}=' "$key" || die "didn't get the server's public key"

say "2/4 AddDevice $name, endpoint $endpoint"
sender=$(hostname -s 2>/dev/null | tr -c 'A-Za-z0-9_-' '-')
body=$(printf '{"header":{"kind":"add_device","sender":"%s","id":%s},"name":"%s","public_key":"%s","endpoint":"%s"}' \
  "${sender:-laptop}" "$(date +%s)" "$name" "$key" "$endpoint")
reply=$(curl -sS --max-time 60 -H 'Content-Type: application/json' -d "$body" -w '\n%{http_code}' "$hub/devices") \
  || die "AddDevice didn't get through"
code=$(echo "$reply" | tail -n 1)
reply=$(echo "$reply" | sed '$d')
field() { echo "$reply" | sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
[ "$code" = 200 ] || die "the hub said $code: $(field reason)"
hub_key=$(field hub_public_key)
address=$(field address)
hub_address=$(field hub_address)
hub_endpoint=$(field hub_endpoint)
say "hub's public key: $hub_key"
say "$name is $address, the hub is $hub_address at $hub_endpoint"

say "3/4 $iface on $target, with the hub as its peer"
on_server configure "$iface" "$port" "$address" "'$hub_key'" "$hub_address" "$hub_endpoint"

if [ "$(from_log LINK)" = up ]; then
  say "4/4 done: the hub reaches $name at $address"
else
  say "4/4 $iface is up but there's no handshake with the hub yet. $name keeps knocking every 25 s;"
  say "    check that $target can send UDP to $hub_endpoint (outgoing firewall)"
  exit 2
fi
