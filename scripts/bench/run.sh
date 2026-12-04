#!/usr/bin/env bash
# Benchmarks cmr against claude-mem in one Docker container per run, with
# the network off (--network none), so claude-mem's telemetry, auto-update
# and model calls cannot reach anything and nothing on this machine outside
# Docker is touched. Needs Docker. Writes scripts/bench/results.txt.
#
#   scripts/bench/run.sh            # 3 runs of each, 100 calls per hook
#   RUNS=1 N=20 scripts/bench/run.sh
set -euo pipefail
cd "$(dirname "$0")/../.."
version=v17.2.0
ref=.reference/claude-mem
runs=${RUNS:-3}
n=${N:-100}
if [ ! -d "$ref" ]; then
  git clone -q --depth 1 --branch "$version" https://github.com/thedotmack/claude-mem "$ref"
fi
docker buildx build -q --build-context claudemem="$ref" -f scripts/bench/Dockerfile -t cmr-bench --load . >/dev/null

out=scripts/bench/results.txt
{
  echo "# cmr vs claude-mem $version ($(git -C "$ref" rev-parse --short HEAD)), $(date -u +%Y-%m-%dT%H:%MZ)"
  echo "# docker $(docker info --format '{{.ServerVersion}}, {{.OSType}}/{{.Architecture}}, {{.NCPU}} CPUs, {{.MemTotal}} bytes'), N=$n"
  for r in $(seq 1 "$runs"); do
    for tool in cmr claude-mem; do
      echo "## run $r $tool"
      docker run --rm --network none -e N="$n" cmr-bench "$tool" 2>/dev/null
    done
  done
} | tee "$out"
