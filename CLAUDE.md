# claude-mem-rs

A Rust rewrite of [claude-mem](https://github.com/thedotmack/claude-mem)
(Apache-2.0): memory across coding-agent sessions. Read `docs/DESIGN.md`
before changing anything; it has the inventory of the original, every keep,
change and drop decision, and the plan for each step.

## Goals, in order

1. **Self-hosted and free.** No account, subscription, hosted service,
   telemetry, licence key or paid feature. Works offline on one machine. No
   LLM or embedding model is required: the `none` provider and keyword search
   always work.
2. **One Rust binary** (`claude-mem-rs`). No Node, Bun or Python at run time.
3. **Behaves like claude-mem where it matters**: Claude Code hook points,
   stored data, search tools and their formats, an importer for a claude-mem
   database.
4. **Better where it can be**, and every change of behaviour is written in
   `docs/DESIGN.md` with its reason. Never change behaviour silently.

## Invariants

- No telemetry, analytics, auto-update or "phone home" code. The only network
  calls are to an LLM endpoint the user configured, and the model download
  run by `models fetch`.
- Every provider is optional. Providers: `claude-cli` (`claude -p`, the
  default, owner decision in `docs/DESIGN.md` 8.2), `openai-compatible`
  (local servers), `none` (no model). If `claude` is not found, the chain
  falls back to `none` and says so. No hosted API key, account sign-up or
  paid service of this project's own is ever required, and the no-LLM
  fallback always works.
- Keyword search works with no model downloaded. Vectors live in SQLite.
- The worker binds 127.0.0.1 by default. Every HTTP route except
  `GET /api/health` needs the token. A non-loopback bind needs a configured
  token or the worker refuses to start.
- Tags (`<private>` and the rest) are stripped and secrets redacted in the
  hook process, before anything is stored or sent to a provider.
- Every read of memory takes a `ProjectScope`. An empty scope sees nothing.
- A hook never blocks Claude Code: it always prints a valid envelope and
  exits 0.
- The queue is durable and bounded: max attempts, max age, failed items are
  never retried by themselves. A result is stored in the same transaction
  that removes its queue item.
- One worker per data directory (lock file). No long-lived child processes;
  a provider child runs in the worker's process group and is killed with it.
- Schema changes are new numbered migrations in
  `crates/cmr-storage/src/migrations.rs`. Never edit a shipped migration.
  Keep `import_map.rs` and its test in step with the schema.
- No `unsafe` code.

## Rules for work in this repository

- Read the original, do not guess:
  `git clone --depth 1 https://github.com/thedotmack/claude-mem .reference/claude-mem`.
  `.reference/` is ignored; never commit it.
- Never touch the owner's real agent set-up: nothing under `~/.claude`,
  `~/.claude.json`, `~/.claude-mem`, `~/.codex`, `~/.cursor` or similar may be
  read, written or installed into. Tests and trial runs use a temporary
  `HOME`, `CLAUDE_CONFIG_DIR` and data directory. Do not install claude-mem or
  this project as a plugin into the owner's Claude Code.
- No API keys. Tests never call a hosted LLM and never run `claude -p`; use a
  stub HTTP server or a stub script on `PATH`.
- Tests never download model weights; use the fake embedder.
- rust-anything: only `app record` / `app replay` for parity, run inside this
  repository with a temporary `HOME` and `--sandbox`. Never run
  `rust-anything setup`.
- Before every commit: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`. Small commits,
  plain messages.
- Docs: plain English, short sentences, no em dashes.

## Layout

- `crates/cmr-storage`: SQLite schema, migrations, FTS5, typed access
  (`Db`), the work queue, embeddings table, claude-mem import map.
- `crates/cmr-core`: config, data directory, project naming, privacy,
  modes, prompts, parser, context text.
- `crates/cmr-providers`: `claude-cli`, `openai-compatible`, `none`.
- `crates/cmr-hooks`: Claude Code hook handlers and envelopes.
- `crates/cmr-worker`: queue runners, embeddings, HTTP API.
- `crates/cmr-search`: keyword, vector and hybrid search, the local model.
- `crates/cmr-mcp`: the stdio MCP server.
- `crates/cmr-import`: the claude-mem importer (read-only on the source).
- `crates/cmr-viewer`: the web viewer's page and JSON.
- `crates/cmr`: the `cmr` binary; `crates/cmr/plugin/` is the Claude Code
  plugin template. `crates/cmr/tests/e2e.rs` is the end-to-end test
  (`scripts/e2e.sh`).
- `scripts/fixtures/`: builds the importer's fixture with claude-mem's own
  code (needs Bun and the clone in `.reference/`).
- `Dockerfile`, `docker-compose.yml`, `.github/workflows/`: the server
  image, CI and release builds.
- `docs/DESIGN.md`: the design and the plan for steps 2 to 4.
