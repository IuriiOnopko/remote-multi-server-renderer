#!/bin/sh
# stand-in for the ray tracer, for trying the server without it: run_command gets the file with the
# job's data, the file to put the result in, and the file to write how far it is to as it goes, the
# same JSON the ray tracer writes. what it prints ends up in the job's log
#
#   render-job.sh <data> <output> <progress>
set -eu

data=$1 output=$2 progress=${3:-/dev/null}
total=400
step() { echo "{\"phase\":\"$1\",\"done\":$2,\"total\":$total,\"threads\":1}" > "$progress"; }

step loading 0
echo "render-job: $(wc -c < "$data" | tr -d ' ') bytes in $data"
# pretend to render 4 pixel arrays of 100 pixels, progress after each like the ray tracer would
for done in 100 200 300 400; do
  sleep 0.1
  step rendering $done
  echo "render-job: rendering $done/$total pixels"
done
step writing $total
{
  echo "done by $(hostname) at $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  cat "$data"
} > "$output"
step done $total
echo "render-job: wrote $output"
