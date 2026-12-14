#!/bin/sh
# stand-in for hub-link where the hub can't touch WireGuard (the laptop, cargo test):
# same arguments, add prints a made-up hub key (fakehubkey000...0=), nothing changes
case "${1:-}" in
  add) printf 'fakehubkey%033d=\n' 0 ;;
  remove) ;;
  *) echo "usage: fake-hub-link.sh add|remove ..." >&2; exit 2 ;;
esac
