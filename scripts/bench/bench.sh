#!/usr/bin/env bash
# Runs inside the benchmark container (see Dockerfile and run.sh), with no
# network. `bench.sh cmr` or `bench.sh claude-mem` measures one tool, the
# same steps for both (they follow scripts/measure.sh):
#   1. disk: what the install puts on disk
#   2. worker start time
#   3. 200 tool events in one session, then idle memory of the background
#      processes
#   4. each hook N times, wall time per call (start, stdin, work, exit)
#   5. SessionStart again N times with ACT-R reinforcement ranking on
#      (alpha 1: cmr context.reinforce_alpha, claude-mem
#      CLAUDE_MEM_REINFORCE_ALPHA)
# Prints `key value` lines.
set -euo pipefail
tool=${1:?usage: bench.sh cmr|claude-mem}
n=${N:-100}
cd /root
mkdir -p shop/src && git -C shop init -q
for i in $(seq 1 300); do echo "// line $i"; done > shop/src/login.rs
cd shop
cwd=$PWD

case $tool in
  cmr)
    export CMR_DATA_DIR=/root/.cmr
    mkdir -p "$CMR_DATA_DIR"
    printf '[provider]\nchain = ["none"]\n[worker]\nidle_exit_secs = 0\n' > "$CMR_DATA_DIR/config.toml"
    hook() { cmr hook claude-code "$1"; }
    ev_start=SessionStart ev_prompt=UserPromptSubmit ev_pre=PreToolUse ev_post=PostToolUse
    start_worker() { cmr worker start >/dev/null; }
    procs() { pgrep -x cmr || true; }
    data=/root/.cmr
    echo "install_bytes $(stat -c %s /usr/local/bin/cmr)"
    ;;
  claude-mem)
    # The model-free, update-free, telemetry-free best case. The network
    # is off anyway; these keep claude-mem from trying.
    export DO_NOT_TRACK=1 CLAUDE_MEM_AUTO_UPDATE=false
    plugin=/root/.claude/plugins/marketplaces/thedotmack/plugin
    hook() { claude-mem hook claude-code "$1"; }
    ev_start=context ev_prompt=session-init ev_pre=file-context ev_post=observation
    start_worker() { claude-mem start >/dev/null; }
    procs() { pgrep -x bun || true; }
    data=/root/.claude-mem
    bun /bench/seed-claude-mem.ts /claude-mem-src 200 >/dev/null
    echo "install_bytes $(( $(du -sb "$plugin" | cut -f1) + $(stat -c %s /usr/local/bin/bun) + $(stat -c %s /root/.local/bin/claude-mem) ))"
    ;;
  *) echo "unknown tool $tool" >&2; exit 2 ;;
esac

ms() { awk -v a="$1" -v b="$2" 'BEGIN{printf "%.1f", (b-a)*1000}'; }

t=$EPOCHREALTIME; start_worker; echo "worker_start_ms $(ms "$t" "$EPOCHREALTIME")"

prompt='{"hook_event_name":"UserPromptSubmit","session_id":"m1","cwd":"'$cwd'","prompt":"Fix the login timeout"}'
echo "$prompt" | hook "$ev_prompt" >/dev/null
for i in $(seq 1 200); do
  echo '{"hook_event_name":"PostToolUse","session_id":"m1","cwd":"'$cwd'","tool_name":"Bash","tool_use_id":"t'$i'","tool_input":{"command":"cargo test step '$i'"},"tool_response":{"stdout":"ok '$i'"}}' \
    | hook "$ev_post" >/dev/null
done

sleep 10
rss=0; count=0
for p in $(procs); do rss=$((rss + $(ps -o rss= -p "$p"))); count=$((count + 1)); done
echo "idle_rss_kib $rss"
echo "idle_processes $count"
ps -o pid=,rss=,args= -p "$(procs | paste -sd, -)" | sed 's/^/# /'

timeit() { # name, event, stdin template (%i is the run number)
  local all=() i t
  for i in $(seq 1 "$n"); do
    local input=${3//%i/$i}
    t=$EPOCHREALTIME
    echo "$input" | hook "$2" >/dev/null 2>&1
    all+=("$(ms "$t" "$EPOCHREALTIME")")
  done
  printf '%s\n' "${all[@]}" | sort -n | awk -v k="$1" '
    {v[NR]=$1; s+=$1}
    END{printf "hook_%s_ms mean %.1f p50 %.1f p95 %.1f\n", k, s/NR, v[int(NR*0.5)+1], v[int(NR*0.95)]}'
}
timeit SessionStart "$ev_start" '{"hook_event_name":"SessionStart","session_id":"s%i","source":"startup","cwd":"'$cwd'"}'
timeit UserPromptSubmit "$ev_prompt" '{"hook_event_name":"UserPromptSubmit","session_id":"p%i","cwd":"'$cwd'","prompt":"Fix the login timeout"}'
timeit PreToolUse "$ev_pre" '{"hook_event_name":"PreToolUse","session_id":"r%i","cwd":"'$cwd'","tool_name":"Read","tool_input":{"file_path":"'$cwd'/src/login.rs"}}'
timeit PostToolUse "$ev_post" '{"hook_event_name":"PostToolUse","session_id":"m1","cwd":"'$cwd'","tool_name":"Bash","tool_use_id":"x%i","tool_input":{"command":"ls"},"tool_response":{"stdout":"a b"}}'

# Reinforcement ranking on: a 5x wider pool, scored and re-ranked.
case $tool in
  cmr) export CMR_CONTEXT_REINFORCE_ALPHA=1 ;;
  claude-mem)
    bun -e 'const fs = require("fs"); const f = process.env.HOME + "/.claude-mem/settings.json";
      let s = {}; try { s = JSON.parse(fs.readFileSync(f, "utf8")); } catch {}
      s.CLAUDE_MEM_REINFORCE_ALPHA = "1"; fs.writeFileSync(f, JSON.stringify(s, null, 2));' ;;
esac
timeit SessionStartRanked "$ev_start" '{"hook_event_name":"SessionStart","session_id":"k%i","source":"startup","cwd":"'$cwd'"}'

sleep 5
rss=0
for p in $(procs); do rss=$((rss + $(ps -o rss= -p "$p"))); done
echo "after_hooks_rss_kib $rss"
echo "data_bytes $(du -sb "$data" | cut -f1)"
