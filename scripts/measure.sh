#!/usr/bin/env bash
# Measures what the README states: binary size, the worker's idle memory
# and hook latency. Uses a release build, a temporary HOME and data
# directory, the `none` provider and no embedding model. Prints the numbers.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --locked -p cmr >/dev/null 2>&1
bin="$PWD/target/release/cmr"
tmp=$(mktemp -d)
trap 'kill "$(cat "$tmp/pid" 2>/dev/null)" 2>/dev/null || true; rm -rf "$tmp"' EXIT
export HOME="$tmp/home" CMR_DATA_DIR="$tmp/data" PATH=/usr/bin:/bin
mkdir -p "$HOME" "$CMR_DATA_DIR" "$tmp/shop/.git" "$tmp/shop/src"
printf '[provider]\nchain = ["none"]\n[worker]\nidle_exit_secs = 0\n' > "$CMR_DATA_DIR/config.toml"
for i in $(seq 1 300); do echo "// line $i"; done > "$tmp/shop/src/login.rs"
cd "$tmp/shop"

mib() { awk -v b="$1" 'BEGIN{printf "%.1f MiB", b/1048576}'; }
size=$(wc -c < "$bin" | tr -d ' ')
echo "binary: $(mib "$size") ($size bytes, the release profile strips it)"

# Some memory first: 200 tool events in one session.
start='{"hook_event_name":"SessionStart","session_id":"m1","source":"startup","cwd":"'"$tmp"'/shop"}'
prompt='{"hook_event_name":"UserPromptSubmit","session_id":"m1","cwd":"'"$tmp"'/shop","prompt":"Fix the login timeout"}'
echo "$prompt" | "$bin" hook claude-code UserPromptSubmit >/dev/null
for i in $(seq 1 200); do
  echo '{"hook_event_name":"PostToolUse","session_id":"m1","cwd":"'"$tmp"'/shop","tool_name":"Bash","tool_use_id":"t'"$i"'","tool_input":{"command":"cargo test step '"$i"'"},"tool_response":{"stdout":"ok '"$i"'"}}' \
    | "$bin" hook claude-code PostToolUse >/dev/null
done
"$bin" worker start >/dev/null
for _ in $(seq 1 100); do
  [ "$("$bin" queue stats | awk '/pending/{print $2}')" = 0 ] && break
  sleep 0.2
done
pid=$(sed -n 's/.*"pid": *\([0-9]*\).*/\1/p' "$CMR_DATA_DIR/worker.json")
echo "$pid" > "$tmp/pid"
sleep 3
rss=$(ps -o rss= -p "$pid" | tr -d ' ')
echo "worker idle RSS: $(mib $((rss * 1024))) ($rss KiB), $("$bin" status | awk '/^memory:/{print $4; exit}') observations stored"

n=100
timeit() { # name, stdin, event
  local TIMEFORMAT=%R
  local secs
  secs=$( { time (for _ in $(seq 1 $n); do echo "$2" | "$bin" hook claude-code "$3" >/dev/null; done) ; } 2>&1 )
  echo "hook $1: $(awk -v s="$secs" -v n=$n 'BEGIN{printf "%.1f", s*1000/n}') ms per call (mean of $n, worker running)"
}
timeit SessionStart "$start" SessionStart
timeit UserPromptSubmit "$prompt" UserPromptSubmit
read_ev='{"hook_event_name":"PreToolUse","session_id":"m2","cwd":"'"$tmp"'/shop","tool_name":"Read","tool_input":{"file_path":"'"$tmp"'/shop/src/login.rs"}}'
timeit PreToolUse "$read_ev" PreToolUse
post='{"hook_event_name":"PostToolUse","session_id":"m3","cwd":"'"$tmp"'/shop","tool_name":"Bash","tool_input":{"command":"ls"},"tool_response":{"stdout":"a b"}}'
timeit PostToolUse "$post" PostToolUse
"$bin" worker stop >/dev/null
