#!/usr/bin/env bash
# puts the render server on a linux server that's already linked to the hub (hub/scripts/connect-server.sh).
# run it on the laptop, with the hub tunnel up
#
#   scripts/deploy-server.sh [options] user@server
#
#   --name NAME        what the server calls itself, use the one the hub knows it by
#                      (default: its hostname, same as connect-server.sh)
#   --target TRIPLE    what to build for (default: x86_64-unknown-linux-musl, a Pi: aarch64-unknown-linux-musl)
#   --iface IFACE      its WireGuard interface (default: wg0)
#   --hub URL          the hub (default: http://10.20.0.1:8000)
#   --ssh-option OPT   handed to ssh and scp as -o OPT, more than one is fine
#
# 1. builds the server and ../raytracer for linux, a static binary each
# 2. copies them over with Rocket.toml, the service and render-job.sh
# 3. ssh: setup-server.sh, which reads the server's and the hub's address off its wg0 and starts the service
# 4. asks the hub for the servers' status, the hub calls it over wg0
set -euo pipefail

name="" target=x86_64-unknown-linux-musl iface=wg0 hub="http://10.20.0.1:8000" server=""
ssh_opts=(-o ControlMaster=auto -o "ControlPath=/tmp/render-deploy-%C" -o ControlPersist=120)

say() { echo "[deploy] $*"; }
die() { echo "[deploy] error: $*" >&2; exit 1; }
usage() { sed -n '3,14p' "$0" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --name) name=${2:?--name needs a value}; shift 2 ;;
    --target) target=${2:?--target needs a value}; shift 2 ;;
    --iface) iface=${2:?--iface needs a value}; shift 2 ;;
    --hub) hub=${2:?--hub needs a value}; hub=${hub%/}; shift 2 ;;
    --ssh-option) ssh_opts+=(-o "${2:?--ssh-option needs a value}"); shift 2 ;;
    -h|--help) usage ;;
    -*) die "unknown option $1 (see --help)" ;;
    *) [ -z "$server" ] || die "one server at a time"; server=$1; shift ;;
  esac
done
[ -n "$server" ] || usage 1

here=$(cd "$(dirname "$0")/.." && pwd)
remote=/tmp/render-server-deploy

say "building for $target"
linker_var="CARGO_TARGET_$(printf '%s' "$target" | tr 'a-z-' 'A-Z_')_LINKER"
(cd "$here" && env "$linker_var=rust-lld" cargo build --release --target "$target")
bin="$here/target/$target/release/render-server"
[ -x "$bin" ] || die "no $bin after the build"
# what run_command runs on the server
tracer_dir=$(cd "$here/../raytracer" && pwd) || die "no ../raytracer next to the server"
(cd "$tracer_dir" && env "$linker_var=rust-lld" cargo build --release --target "$target" --no-default-features) # no preview window on a server
tracer="$tracer_dir/target/$target/release/raytracer"
[ -x "$tracer" ] || die "no $tracer after the build"

info=$(ssh "${ssh_opts[@]}" "$server" 'hostname; id -u') || die "ssh to $server failed"
cleanup() {
  ssh "${ssh_opts[@]}" "$server" "rm -rf $remote" >/dev/null 2>&1 || true
  ssh "${ssh_opts[@]}" -O exit "$server" >/dev/null 2>&1 || true
}
trap cleanup EXIT
[ -n "$name" ] || name=$(echo "$info" | sed -n 1p | tr -c 'A-Za-z0-9_-' '-' | cut -c1-32)
sudo="sudo" tty=()
[ "$(echo "$info" | sed -n 2p)" = 0 ] && sudo=""
[ -n "$sudo" ] && [ -t 0 ] && tty=(-t) # a terminal, so sudo can ask for the password

say "copying to $server:$remote"
ssh "${ssh_opts[@]}" "$server" "rm -rf $remote && mkdir -p $remote"
scp -q "${ssh_opts[@]}" "$bin" "$tracer" "$here/Rocket.toml" "$here/deploy/render-server.service" \
  "$here/deploy/render-job.sh" "$here/deploy/setup-server.sh" "$server:$remote/"

say "setting up $name"
ssh "${ssh_opts[@]}" "${tty[@]}" "$server" "$sudo sh $remote/setup-server.sh '$name' '$iface'"

if curl -fsS --max-time 15 "$hub/servers" -o /tmp/render-deploy-servers.json 2>/dev/null; then
  say "the hub's view (GET $hub/servers):"
  cat /tmp/render-deploy-servers.json
  echo
  rm -f /tmp/render-deploy-servers.json
else
  say "couldn't ask the hub at $hub, is the tunnel up? the server itself is set up"
fi
