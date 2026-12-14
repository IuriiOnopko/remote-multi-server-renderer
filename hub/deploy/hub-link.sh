#!/bin/sh
# hub-link: adds or drops a render server as a peer of the hub's wg0, both live and in wg0.conf.
# installed as /usr/local/sbin/hub-link by setup-server.sh, the hub runs it through sudo
#
#   hub-link add <server key> <server address> <endpoint> <name>   prints the hub's public key
#   hub-link remove <server key> <name>
set -eu

IFACE=wg0
CONF=/etc/wireguard/$IFACE.conf

die() { echo "hub-link: $*" >&2; exit 1; }

nl='
'
# is <regex> <value>: the whole value matches, and no newline sneaks a second line into the conf
is() {
  case "$2" in *"$nl"*) return 1 ;; esac
  printf '%s' "$2" | grep -Eq "^($1)\$"
}

IP4='[0-9]{1,3}(\.[0-9]{1,3}){3}'
KEY='[A-Za-z0-9+/]{43}='
NAME='[A-Za-z0-9_-]{1,32}'

case "${1:-}" in
add)
  [ $# -eq 5 ] || die "add takes 4 arguments, got $(($# - 1))"
  key=$2 address=$3 endpoint=$4 name=$5
  # the hub checked all of this already, but this runs as root
  is "$KEY" "$key" || die "bad server key"
  is "$IP4" "$address" || die "bad server address '$address'"
  is "$IP4:[0-9]{1,5}|\[[0-9A-Fa-f:.]+\]:[0-9]{1,5}" "$endpoint" || die "bad endpoint '$endpoint'"
  is "$NAME" "$name" || die "bad name '$name'"
  ! grep -qxF "# hub device: $name" "$CONF" || die "$name is already in $CONF"

  wg set "$IFACE" peer "$key" allowed-ips "$address/32" endpoint "$endpoint"
  cat >> "$CONF" <<EOF

# hub device: $name
[Peer]
PublicKey = $key
AllowedIPs = $address/32
Endpoint = $endpoint
# end hub device: $name
EOF
  wg show "$IFACE" public-key
  ;;
remove)
  [ $# -eq 3 ] || die "remove takes 2 arguments, got $(($# - 1))"
  key=$2 name=$3
  is "$KEY" "$key" || die "bad server key"
  is "$NAME" "$name" || die "bad name '$name'"
  wg set "$IFACE" peer "$key" remove
  sed -i "/^# hub device: $name\$/,/^# end hub device: $name\$/d" "$CONF"
  ;;
*)
  die "usage: hub-link add <server key> <server address> <endpoint> <name> | remove <server key> <name>"
  ;;
esac
