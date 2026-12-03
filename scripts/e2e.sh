#!/usr/bin/env bash
# The end-to-end test: install into a temporary Claude Code config
# directory, run a scripted session through the installed hooks, search
# through MCP and the CLI, open the viewer's API, import a claude-mem
# database, uninstall, and check nothing is left outside the temporary
# directories. Everything runs under a temporary HOME. Needs only the Rust
# toolchain. See crates/cmr/tests/e2e.rs for the steps.
set -euo pipefail
cd "$(dirname "$0")/.."
exec cargo test --locked -p cmr --test e2e -- --nocapture "$@"
