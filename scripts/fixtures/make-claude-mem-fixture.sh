#!/usr/bin/env bash
# Rebuilds crates/cmr-import/tests/fixtures/claude-mem-v77-seeded.sql (a
# sqlite3 .dump of a database built by claude-mem's own code). Needs bun and sqlite3, and a clone of claude-mem in
# .reference/claude-mem (see CLAUDE.md). Runs under a temporary HOME, so
# nothing outside it is touched; claude-mem's worker and providers are not
# started.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
ref="$root/.reference/claude-mem"
out="$root/crates/cmr-import/tests/fixtures/claude-mem-v77-seeded.sql"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/home"
HOME="$tmp/home" DO_NOT_TRACK=1 CLAUDE_MEM_DATA_DIR="$tmp/home/.claude-mem" \
  bun "$root/scripts/fixtures/claude-mem-seed.ts" "$ref" "$tmp/claude-mem.db"
sqlite3 "$tmp/claude-mem.db" "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE; VACUUM;" >/dev/null
mkdir -p "$(dirname "$out")"
{
  echo "-- A claude-mem database built by claude-mem $(git -C "$ref" rev-parse --short HEAD) (schema v77)"
  echo "-- with its own SessionStore and SessionSearch, seeded by"
  echo "-- scripts/fixtures/claude-mem-seed.ts. Apache-2.0, see NOTICE."
  sqlite3 "$tmp/claude-mem.db" .dump
} > "$out"
echo "wrote $out ($(git -C "$ref" rev-parse --short HEAD))"
