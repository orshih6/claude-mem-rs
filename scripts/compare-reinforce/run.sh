#!/usr/bin/env bash
# Compares cmr's ACT-R reinforcement ranking with claude-mem's.
#
# 1. claude-mem v17.2.0 runs in a Docker container with --network none
#    (claude-mem-side.ts): its own SessionStore writes 91 days of work with
#    dedup on, so repeats are re-confirmed by claude-mem's real write path;
#    its real SessionStart selection picks observations for each alpha.
# 2. cmr imports that database (`cmr import claude-mem`, in a temporary data
#    directory and HOME) and `cmr context` picks observations for the same
#    alphas and counts. The two lists must be equal.
# 3. claude-mem's scores and rankings are saved as the fixture of the Rust
#    test `reinforce_parity`, which checks cmr's math against them.
#
# Needs Docker and a built cmr (cargo build). Writes
# crates/cmr-storage/tests/fixtures/reinforce-claude-mem.json (the fixture of
# the parity test) and prints the selection comparison.
#
#   scripts/compare-reinforce/run.sh
#   REF=/path/to/claude-mem scripts/compare-reinforce/run.sh
set -euo pipefail
cd "$(dirname "$0")/../.."
version=v17.2.0
ref=${REF:-.reference/claude-mem}
if [ ! -d "$ref" ]; then
  git clone -q --depth 1 --branch "$version" https://github.com/thedotmack/claude-mem "$ref"
fi
cmr=${CMR:-target/debug/cmr}
[ -x "$cmr" ] || cargo build -q -p cmr

docker buildx build -q --build-context claudemem="$ref" -f scripts/compare-reinforce/Dockerfile \
  -t cmr-compare-reinforce --load scripts/compare-reinforce >/dev/null

# Under target/: Docker Desktop shares the project folder, not $TMPDIR.
work=$PWD/target/compare-reinforce
rm -rf "$work" && mkdir -p "$work/out"
docker run --rm --network none -v "$work/out:/out" cmr-compare-reinforce
cp "$work/out/result.json" crates/cmr-storage/tests/fixtures/reinforce-claude-mem.json

# cmr side: import claude-mem's database into a fresh data directory, then
# ask cmr's SessionStart context for each alpha and count, from a directory
# named like claude-mem's project. HOME is temporary: nothing real is touched.
export HOME="$work/home" CMR_DATA_DIR="$work/cmr"
# The project folder is outside any git repo, so cmr names it "shop" too.
shop=$(mktemp -d)/shop
trap 'rm -rf "$(dirname "$shop")"' EXIT
mkdir -p "$HOME" "$CMR_DATA_DIR" "$shop"
printf '[provider]\nchain = ["none"]\n' > "$CMR_DATA_DIR/config.toml"
"$cmr" import claude-mem "$work/out/claude-mem.db" >/dev/null
python3 - "$work" "$cmr" "$shop" <<'PY'
import json, os, re, subprocess, sys
work, cmr, shop = sys.argv[1], sys.argv[2], sys.argv[3]
res = json.load(open(f"{work}/out/result.json"))
ok = True
for a in res["alphas"]:
    for c in res["counts"]:
        key = f"alpha={a},count={c}"
        env = dict(os.environ, CMR_CONTEXT_REINFORCE_ALPHA=str(a), CMR_CONTEXT_OBSERVATIONS=str(c),
                   CMR_CONTEXT_MAX_CHARS="1000000")
        out = subprocess.run([cmr, "context", "--cwd", shop], env=env,
                             capture_output=True, text=True, check=True).stdout
        # cmr's timeline is oldest first; claude-mem's list is newest first.
        mine = re.findall(r"^\d+ \S+ \S+ (.+)$", out, re.M)[::-1]
        theirs = res["selected"][key]
        # The same rows, and both lists newest first. Rows written at the same
        # instant (one storeObservations call) may be listed in either order
        # by the timeline; the exact ranking order is checked by the Rust test.
        when = {r["title"]: r["created_at_epoch"] for r in res["rows"]}
        newest_first = lambda xs: all(when[x] >= when[y] for x, y in zip(xs, xs[1:]))
        same = sorted(mine) == sorted(theirs) and len(mine) == len(theirs) \
            and newest_first(mine) and newest_first(theirs)
        ok &= same
        moved = sorted(set(theirs) - set(res["selected"][f"alpha=0,count={c}"]))
        print(f"{key:20} claude-mem {len(theirs):3}  cmr {len(mine):3}  {'same' if same else 'DIFFERENT'}"
              f"  climbed in: {len(moved)}")
        if not same:
            print("  only claude-mem:", sorted(set(theirs) - set(mine))[:8])
            print("  only cmr:      ", sorted(set(mine) - set(theirs))[:8])
print("selection: all same" if ok else "selection: DIFFERENCES")
sys.exit(0 if ok else 1)
PY
