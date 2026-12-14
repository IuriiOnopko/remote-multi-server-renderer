#!/usr/bin/env bash
# the hub and a render server on this machine, sent work through the hub the way your devices do it
# over WireGuard. no tunnel needed: both listen on 127.0.0.1
#
#   scripts/try-local.sh                 a file and one job by hand (curl), the stand-in (deploy/render-job.sh)
#                                        gets made-up data, its output comes back through the hub
#   scripts/try-local.sh --raytracer [N] the ray tracer's render farm (../raytracer) through the hub: a probe,
#                                        then final scene N (7 if left out) rendered on the render server
#
# the hub is told about one device, "local", whose render server is 127.0.0.1:7878
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
hub_dir="$here/../hub"
raytracer_dir="$here/../raytracer"
use_raytracer=false
[ "${1:-}" = "--raytracer" ] && use_raytracer=true
scene=${2:-7}
tmp=$(mktemp -d)
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
}
trap cleanup EXIT

say() { echo; echo "[try] $*"; }
packet() { printf '{"header": {"kind": "%s", "sender": "laptop", "id": %s}, %s}' "$1" "$2" "$3"; }

say "building"
(cd "$here" && cargo build -q)
(cd "$hub_dir" && cargo build -q)
run_command=()
raytracer="$raytracer_dir/target/release/raytracer"
if $use_raytracer; then
  (cd "$raytracer_dir" && cargo build -q --release)
  run_command=(ROCKET_RUN_COMMAND="[\"$raytracer\", \"job\"]") # what a render server's Rocket.toml has
fi

cat > "$tmp/devices.json" <<EOF
[{"name": "local", "id": 2, "public_key": "localAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
  "endpoint": "127.0.0.1:51820", "address": "127.0.0.1", "hub_address": "127.0.0.1",
  "hub_public_key": "fakehubkey000000000000000000000000000000000=", "added": 0}]
EOF

say "render server on 127.0.0.1:7878, jobs in $tmp/jobs, files in $tmp/files"
(cd "$here" && exec env "${run_command[@]}" ROCKET_SERVER_NAME=local ROCKET_JOBS_DIR="$tmp/jobs" ROCKET_FILES_DIR="$tmp/files" \
  target/debug/render-server) > "$tmp/server.log" 2>&1 &
pids+=($!)
say "hub on 127.0.0.1:8000"
(cd "$hub_dir" && ROCKET_DEVICES_FILE="$tmp/devices.json" ROCKET_SERVERS_FILE="$tmp/servers.json" exec target/debug/hub) > "$tmp/hub.log" 2>&1 &
pids+=($!)

for url in http://127.0.0.1:7878/ping http://127.0.0.1:8000/ping; do
  for _ in $(seq 50); do curl -fs "$url" >/dev/null && break; sleep 0.2; done
  curl -fsS "$url"
done
hub=http://127.0.0.1:8000

if $use_raytracer; then
  say "the farm's sample task on local, through the hub (ping is every call a task makes through it)"
  (cd "$raytracer_dir" && "$raytracer" probe --hub 127.0.0.1:8000)
  say "scene $scene, every pixel rendered on local: the scene goes up once as a file, each task is a job there"
  (cd "$raytracer_dir" && "$raytracer" render "$scene" --hub 127.0.0.1:8000 --no-local --out "$tmp/image$scene.png")
  file "$tmp/image$scene.png"
  say "what local kept: the scene file, and no jobs (each one is removed once its pixels are back)"
  curl -sS "$hub/servers/local/files"; echo
  ls "$tmp/jobs"
  exit 0
fi

model="$raytracer_dir/models/vase.obj"
say "vase.obj ($(wc -c < "$model" | tr -d ' ') bytes, checksum the hub checks) -> hub -> local"
curl -sS -X PUT "$hub/servers/local/files/vase.obj" -H 'X-Packet-Id: 9' --data-binary "@$model"
say "the files local has"
curl -sS "$hub/servers/local/files"
say "job_data -> hub -> local"
curl -sS "$hub/servers/local/jobs" -H 'Content-Type: application/json' \
  -d "$(packet job_data 1 '"job": "frame-1", "data": "pretend this is a scene"')"
say "run_job -> hub -> local"
curl -sS "$hub/servers/local/run" -H 'Content-Type: application/json' -d "$(packet run_job 2 '"job": "frame-1"')"
say "while it runs (progress and the log so far)"
for _ in $(seq 120); do
  sleep 0.5
  report=$(curl -sS "$hub/servers/local/jobs/frame-1")
  echo "$report" | grep -o '"phase":"[a-z]*"\|"percent":[0-9.]*\|"eta":[0-9.a-z]*' | tr '\n' ' '; echo
  echo "$report" | grep -q '"state":"running"' || break
done
say "how frame-1 went"
curl -sS "$hub/servers/local/jobs/frame-1"
say "what the job wrote, back through the hub (its checksum in X-Checksum)"
curl -sS -D "$tmp/output.headers" "$hub/servers/local/jobs/frame-1/output"; echo
grep -i '^x-' "$tmp/output.headers"
say "GET /servers, and what the hub wrote down ($tmp/servers.json)"
curl -sS "$hub/servers" >/dev/null
cat "$tmp/servers.json"
