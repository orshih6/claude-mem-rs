# claude-mem-rs (`cmr`)

Memory across Claude Code sessions, in one Rust binary. Hooks record what a
session does, a background worker compresses it into short observations and
session summaries, and the next session in the same project starts with the
most useful of them. Claude can search past work through an MCP server, and
you can browse it in a local web viewer.

It is a rewrite of [claude-mem](https://github.com/thedotmack/claude-mem) by
Alex Newman (Apache-2.0), made to be **fully self-hosted and free**: no
account, no subscription, no hosted service, no telemetry, no licence key,
no paid feature. It works offline on one machine. A model is optional:
without one, cmr still stores useful, searchable records.

The binary is `cmr`. Only Claude Code is supported.

- [How it differs from claude-mem](#how-it-differs-from-claude-mem)
- [Install](#install)
- [Quick start](#quick-start)
- [Configuration](#configuration)
- [Providers](#providers)
- [Search](#search)
- [The viewer](#the-viewer)
- [Import from claude-mem](#import-from-claude-mem)
- [Self-hosting a shared server](#self-hosting-a-shared-server)
- [Privacy](#privacy)
- [Uninstall](#uninstall)
- [Measurements](#measurements)
- [Not built](#not-built)
- [Development](#development)
- [Credit and licence](#credit-and-licence)

## How it differs from claude-mem

Compared with claude-mem v17.2.0. The full inventory, with the source file
behind every decision, is in [docs/DESIGN.md](docs/DESIGN.md).

| | What | Why |
|---|---|---|
| **Kept** | The Claude Code hook points: SessionStart (startup, clear, compact), UserPromptSubmit, PreToolUse file context, PostToolUse and PostToolUseFailure, Stop, SubagentStop, SessionEnd, with the same output envelopes | Claude Code sees the same plugin behaviour |
| **Kept** | The stored data: sessions, observations (type, title, subtitle, narrative, facts, concepts, files), session summaries, prompts, raw tool uses; claude-mem's column names | So a claude-mem database imports one to one |
| **Kept** | The `code` mode, the observer prompts and the XML output format | Same quality of observations from the same models |
| **Kept** | MCP tools `search`, `timeline`, `get_observations`, `get_tool_uses`, `save_memory`, `session_start_context`, `important_workflow`, with claude-mem's text formats; the `mem-search` skill | Prompts and habits written for claude-mem keep working |
| **Kept** | Hybrid ranking: SQLite FTS5 keyword search plus vectors, reciprocal rank fusion with k = 60, the 90-day vector window | Same search behaviour |
| **Kept** | ACT-R reinforcement ranking of the session-start context (`context.reinforce_alpha`, off by default as in claude-mem); picks the same rows as claude-mem on the same data | Older observations that keep being re-confirmed can stay in the context |
| **Kept** | Tag stripping (`<private>` and the rest), excluded projects, project naming with worktrees | Same privacy controls and project keys |
| **Changed** | One static Rust binary instead of TypeScript on Bun, with an installer that downloads Bun and uv | Nothing to install at run time; small and fast |
| **Changed** | Summaries come from your own `claude -p` by default (owner decision), a local OpenAI-compatible server, or no model (`none`) | No account or hosted API of ours; works with no model at all |
| **Changed** | Vectors live in SQLite and the model (all-MiniLM-L6-v2) runs in-process, instead of a Chroma server started through `uvx` | No Python, no extra process, no download unless you run `cmr models fetch` |
| **Changed** | Hooks write to SQLite and read context themselves, instead of HTTP calls to the worker with a 250 ms deadline | Context works with no worker; an event is never lost because the worker was busy |
| **Changed** | A durable, bounded queue instead of in-memory buffers that drop events on a crash or restart | Nothing is lost; attempts and age are limited so an outage never becomes an unbounded model bill |
| **Changed** | One `config.toml` with only real settings, instead of about 300 keys in `settings.json` | Easier to read and to check |
| **Changed** | The viewer is plain HTML, CSS and JS embedded in the binary, instead of a React bundle | No Node to build or run |
| **Changed** | Data in `~/.cmr`, the worker on a free port | Never clashes with a claude-mem install on the same machine |
| **Dropped** | Telemetry (on by default in claude-mem), auto-update (on by default), the cmem.ai gateway, cloud sync, TeamBrain, promotions, GitHub stars in the viewer | Goal 1: no phoning home, nothing paid |
| **Dropped** | Integrations for Codex, Cursor, Gemini CLI, OpenCode and other agents; the transcript watcher | Owner decision: Claude Code only |
| **Dropped** | The read gate and `smart_*` tools (tree-sitter), `dumb_search`, work state, deliverables, media capture, the Postgres server runtime, the "My Work" app, skills unrelated to memory | Paid or cloud features, extra downloads, or out of scope |
| **Improved** | Secrets are redacted by default, in the hook, before anything is stored or sent to a model (claude-mem: off by default, in the worker) | A token in a tool output never reaches the database |
| **Improved** | Every API route except health needs a token; the viewer uses an HttpOnly cookie; Origin and Host are checked | claude-mem's API trusts any local process or web page |
| **Improved** | Per-project isolation is an API rule: every read takes a project scope, and an empty scope sees nothing | No accidental cross-project leaks |
| **Improved** | Keyword search stems English words (FTS5 `porter`): "migrations" finds "migration" | Fewer misses on a different word form; other scripts match as before |
| **Improved** | A repeat from an earlier session re-confirms the old memory instead of saving a near-copy (`observer.similar_memories`) | Less noise in search and context; claude-mem stores the same fact again every session |
| **Improved** | Search lifts memories that name the same file, code name or proper name as the query (mem0's entity boost, `search.entity_boost`) | "prompts.rs panic" finds the edit to `prompts.rs`; plain questions rank as before |
| **Added** | An optional local reranker (`cmr models fetch ms-marco-MiniLM-L6-v2`) rereads the best 20 results with the query, as mem0's reranker | Answers move up: "how is the linkedin session kept logged in" puts the memory that says how first |
| **Added** | Memories can expire: `save_memory`'s `expires_at` or `cmr expire`; after that day a memory leaves search and context but stays stored | For facts that stop being true, such as a deploy freeze |
| **Improved** | Deletes remove rows, index entries and vectors, then compact the file | Deleted text is gone from disk |
| **Improved** | No orphan or zombie processes: one lock per data directory, no long-lived children, idle exit on by default | claude-mem needs an orphan sweep and port reclaim |
| **Improved** | Prompts are full-text searchable; concept and type filters really filter | claude-mem searched prompts with LIKE and ignored some filters for summaries |
| **Improved** | The importer is read-only on the source and safe to run twice | Switching is risk-free |

## Install

cmr needs nothing at run time. To build it you need Rust 1.95 or newer.

From a checkout of this repository:

```sh
cargo install --locked --path crates/cmr
```

Release binaries for Linux (x86_64, aarch64, static) and macOS (aarch64,
x86_64) are built by `.github/workflows/release.yml` for every `v*` tag.
Unpack one and put `cmr` on your PATH.

For a shared server there is a Docker image; see
[Self-hosting](#self-hosting-a-shared-server).

## Quick start

```sh
cmr install --config-dir ~/.claude   # or "$CLAUDE_CONFIG_DIR" if you set it
```

Restart Claude Code. That is all: the next session records what it does,
and the one after starts with that memory. Check the set-up with:

```sh
cmr doctor
cmr status
```

`cmr install` writes a plugin into the config directory you name and
nothing else: hooks and the MCP server call the `cmr` binary by its full
path. It registers the plugin as Claude Code's plugin manager would
(`plugins/known_marketplaces.json`, `plugins/installed_plugins.json` and
`enabledPlugins` in `settings.json`), keeping every other setting.
`cmr install --config-dir ~/.claude --print` shows the files without
writing them.

You can also use Claude Code's own plugin manager with this repository as
a marketplace (`.claude-plugin/marketplace.json`). That copy of the plugin
calls `cmr` from PATH.

## Configuration

Settings live in `~/.cmr/config.toml` (or `$CMR_DATA_DIR/config.toml`).
Every key is optional; without the file the defaults apply.

```sh
cmr config init                      # write a commented config.toml
cmr config show                      # the effective settings and where they came from
cmr config get provider.chain
cmr config set context.observations 30
```

Each setting can be overridden by an environment variable named
`CMR_<SECTION>_<KEY>`, for example `CMR_WORKER_IDLE_EXIT_SECS=0`.

The data directory holds the database (`memory.db`), the worker's token
(`token`, mode 0600), logs, and the embedding model if you fetch it. Use
`--data-dir` or `CMR_DATA_DIR` to put it elsewhere.

### Reinforcement ranking

At session start cmr shows the newest observations (`context.observations`,
50). With `context.reinforce_alpha` above 0 it ranks a wider pool instead,
the way claude-mem does with `CLAUDE_MEM_REINFORCE_ALPHA`: the newest
quarter always stays, and the other slots go to observations by ACT-R
activation, so an old observation that keeps being re-confirmed can take the
place of a newer one that was never seen again.

```sh
cmr config set context.reinforce_alpha 1     # 0 turns it off
```

An observation is re-confirmed when the same one is written again, and when
Claude fetches it with `get_observations` (`context.reinforce_on_fetch`,
default on; claude-mem counts only repeats). At most one re-confirmation a
day counts, and the last ten days are kept. Details in
[docs/DESIGN.md](docs/DESIGN.md) 4.11.

### Duplicate check

Before a tool call is turned into an observation, cmr finds the memories
from earlier sessions that look most like it and shows them to the model,
as mem0 does. If the call only repeats one of them, the model says so, and
cmr re-confirms that memory instead of saving a near-copy. Something new is
still saved.

```toml
[observer]
similar_memories = 8   # how many to show; 0 turns the check off
```

### Entity boost

cmr notes the names each memory is about: file paths and file names, code
names (`oauth_token_file`, `SearchRequest`, `cmr_search::Searcher`),
acronyms, versions, proper names and short quoted terms. When a query names
one of them, the memories that name it move up, as mem0 does. A name that
many memories share lifts each of them less. It only reorders what search
found; it never adds a result. Plain rules find the names, so no model is
needed.

```toml
[search]
entity_boost = 0.5   # 0 turns it off, 1 is the most
```

Older memories are indexed by the worker the first time it starts (about
15,000 memories in under 5 seconds).

## Providers

A provider turns tool events into observations and writes session
summaries. They are tried in the order of `provider.chain`.

| Provider | What it is |
|---|---|
| `claude` (default) | Your own `claude -p`, so it uses your Claude subscription. If `claude` is not on PATH it is skipped and `cmr doctor` says so |
| `none` | No model. One observation per tool event (title, facts, files, a cut of the input and output) and a summary from the prompt and what changed. Always works, costs nothing |
| any `openai-compatible` | A local server: Ollama, llama.cpp `llama-server`, LM Studio, vLLM |

If your `claude` login comes from a token (`claude setup-token`) that your
shell passes in, the worker does not see it. Point cmr at the file:

```toml
[provider.claude]
oauth_token_file = "~/.config/claude-cli/oauth-token"
```

`cmr worker status` shows `paused: claude` when the provider fails on
quota or login, and the `generated_by` of new observations is `none`.

Default chain: `["claude", "none"]`. To use no model at all:

```toml
[provider]
chain = ["none"]
```

### Ollama

```sh
ollama pull qwen2.5-coder:7b
```

```toml
[provider]
chain = ["ollama", "none"]

[provider.ollama]
kind = "openai-compatible"
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5-coder:7b"
```

Then `cmr worker restart`. `llamacpp`, `lmstudio` and `vllm` are presets
too: put the name in `chain` and set `model` in its block. An API key is
never stored in the file: `api_key_env` names an environment variable that
holds it.

A provider that hits a quota or login error is paused (`pause_minutes`) and
the work waits; nothing is dropped. `cmr worker status` and the viewer show
the queue and any pause.

## Search

Keyword search (SQLite FTS5) works out of the box, with nothing
downloaded. English words match in any form ("failing" finds "failed"):

```sh
cmr search login timeout             # the index, as the MCP search tool shows it
cmr show 12                          # one record (S12: a summary, P12: a prompt)
cmr timeline 12                      # what happened around it
cmr sessions
```

Vector search is optional and local. Fetch the model once:

```sh
cmr models fetch                     # all-MiniLM-L6-v2, Apache-2.0, about 90 MB
```

It is downloaded from its original source on Hugging Face, pinned to one
revision and checked against SHA-256 hashes, and runs in-process. The
worker adds vectors to existing records in the background, and search
then ranks keyword and vector matches together. This is the only command
that downloads anything.

A second model, a reranker, is optional too. It reads your query together
with each of the 20 best results and moves the ones that answer it up, as
mem0's reranker does. It never adds or drops a result.

```sh
cmr models fetch ms-marco-MiniLM-L6-v2   # Apache-2.0, about 90 MB
```

Search uses it from then on (restart the worker with `cmr worker restart`).
It adds about 0.25 s to a search of observations and about 0.6 s to a search
of every kind, once loaded. It was trained on English; its order is blended
with the usual one, so other languages are not pushed down. To stop using
it, set `search.reranker = "off"`; `search.rerank_candidates` sets how many
results it reads.

In Claude Code, the MCP server `cmr mcp` offers the tools `search`,
`timeline`, `get_observations`, `get_tool_uses`, `save_memory`,
`session_start_context` and `important_workflow`, and the `mem-search`
skill tells Claude to search in three steps.

A memory can have a last day. After it, the memory is left out of search
and of the session-start context, but it is kept and still shown by id:

```sh
cmr expire 12 --after 2026-12-31     # shown until the end of that UTC day
cmr expire 12                        # hidden from now on
cmr expire 12 --never                # shown again, without end
cmr search freeze --include-expired  # find expired memories too
```

`save_memory` takes the same date as `expires_at`.

## The viewer

```sh
cmr viewer
```

It starts the worker if needed, prints a link and opens it. The link holds
the worker's token once; the page swaps it for an HttpOnly cookie and drops
it from the address bar. The viewer is reachable only as the worker is:
127.0.0.1 by default, and always behind the token.

Pages: a live feed of new observations, summaries and prompts; sessions
and their records; search; the context a new session would get; queue and
provider health (with retry for failed items); settings (read-only); the
worker log. Filter every page by project. It works with the keyboard
(`1` to `7` for pages, `/` search, `j`/`k` to move, `Enter` to open, `Esc`
to close, `t` for light or dark) and follows the system's light or dark
theme. It loads nothing from the internet.

## Import from claude-mem

```sh
cmr import claude-mem ~/.claude-mem --dry-run   # what would be imported
cmr import claude-mem ~/.claude-mem
```

The path is claude-mem's data directory (with `claude-mem.db`) or the
database file. The import:

- never changes the source: a WAL database is copied to a new private
  temporary directory first (owner only, removed afterwards), so not even
  `-wal` or `-shm` files appear next to it;
- copies sessions, observations, summaries, prompts (private turns too) and
  raw tool uses; columns cmr has no place for are kept with each row, and
  tables of features cmr does not have are kept as rows;
- removes `<private>` blocks and redacts secrets in the content it copies
  (prompts, tool input and output, observations, summaries), as the hooks
  do, and says how many values it changed; identifiers such as the
  project, platform, status and type are kept as they are (a store
  imported by an earlier build that redacted them is repaired: those
  values are restored from the source, and the import says how many rows
  it repaired);
- is one transaction, and safe to run twice: rows already present are
  recognized and skipped;
- prints `cmr config set` commands for the claude-mem settings that have a
  cmr equivalent and differ from cmr's defaults.

Then `cmr install` as above, and disable claude-mem in Claude Code so the
two do not both record.

## Self-hosting a shared server

One server can hold the memory of several machines. The Docker image runs
the same binary as a worker:

```sh
echo "CMR_TOKEN=$(openssl rand -hex 32)" > .env
docker compose up -d
```

or without compose:

```sh
docker build -t cmr .
docker run -d --name cmr -p 127.0.0.1:37777:37777 -v cmr-data:/data \
  -e CMR_TOKEN="$(openssl rand -hex 32)" cmr
```

Compiling the image needs about 6 GB of memory, more than Docker Desktop
gives by default. A built image for amd64 and arm64 is on the GitHub
Container Registry (the `Image` workflow builds it on GitHub's machines):

```sh
docker pull ghcr.io/orshih6/claude-mem-rs:latest
docker run -d --name cmr -p 127.0.0.1:37777:37777 -v cmr-data:/data \
  -e CMR_TOKEN="$(openssl rand -hex 32)" ghcr.io/orshih6/claude-mem-rs:latest
```

The image holds one static binary, runs as an unprivileged user and keeps
everything in the `/data` volume. Because it listens on all interfaces
inside the container it refuses to start without a token of 16 or more
characters. The API is plain HTTP, so the port is published on the host's
127.0.0.1 only. To reach it from other machines, choose one:

- an SSH tunnel from each laptop: `ssh -N -L 37777:127.0.0.1:37777 server`,
  then `url = "http://127.0.0.1:37777"` below;
- a private address of the server: put `CMR_BIND=<address>` in `.env` (for
  example its Tailscale `100.x` address, a WireGuard address, or a LAN
  address you trust) and run `docker compose up -d` again; with
  `docker run`, use `-p <address>:37777:37777`.

Never publish it on `0.0.0.0` on a host with a public address.

On each laptop, install the plugin as usual and point it at the server in
`~/.cmr/config.toml`:

```toml
[worker]
url = "http://mem.example.lan:37777"
token_env = "CMR_SERVER_TOKEN"
```

and export the token in the environment Claude Code starts from (for
example in your shell profile):

```sh
export CMR_SERVER_TOKEN=...          # the server's CMR_TOKEN
```

With `worker.url` set, hooks send their events to the server and print
its answer, and `cmr mcp` sends tool calls there. Before anything leaves
the laptop, tags are stripped, secrets redacted and excluded projects
dropped, and the project is named from the local checkout. The laptop
keeps no memory of its own. `cmr viewer` prints the server's viewer link.
If the server cannot be reached, hooks still answer at once (with no
context) and say why in `~/.cmr/logs/hooks.log`.

Summaries on the server use its own provider chain. With no `claude` in
the image it falls back to `none`; `docker-compose.yml` has a commented
Ollama service for a local model.

## Privacy

- **No telemetry, analytics or auto-update.** The only network calls are
  to a model endpoint you configured, the model download you start with
  `cmr models fetch`, and a remote worker you set with `worker.url`.
- **Redaction is on by default** and happens in the hook process, before
  anything is stored or sent to a model: about 40 known secret shapes
  (cloud keys, GitHub, Slack, Stripe, JWTs, private keys, ...) and
  `*_TOKEN`, `*_SECRET`, `*_PASSWORD`, `*_API_KEY` style assignments become
  `<redacted type='...'/>`. Add patterns with `privacy.custom_patterns`.
- **`<private>...</private>`** in a prompt keeps that part out of memory;
  for a prompt that is all private, only the turn number is kept and
  nothing in that turn is observed.
- **`capture.excluded_projects`** (globs) turns recording off per project.
- **Raw tool input and output** are not kept unless you set
  `capture.raw_tool_events = true` (and then only after redaction).
- The worker listens on 127.0.0.1, and every route except `/api/health`
  needs the token in `~/.cmr/token` (mode 0600).
- `cmr delete` removes a record, a session, a project or everything,
  including index entries and vectors; project and full deletes also
  compact the file so the text is gone from disk. `cmr export` writes your
  memory as JSON.

## Uninstall

```sh
cmr uninstall --config-dir ~/.claude          # remove the plugin, keep memory
cmr uninstall --config-dir ~/.claude --purge  # also stop the worker and delete ~/.cmr
cargo uninstall cmr
```

Uninstall removes only what `cmr install` wrote and keeps your other
Claude Code settings. Without `--purge` your memory stays in `~/.cmr`.

## Measurements

Measured on an Apple M-series laptop (macOS 26, arm64) with the release
build, by `scripts/measure.sh` (temporary HOME and data directory, the
`none` provider, no embedding model, 200 observations stored):

| What | Result |
|---|---|
| Binary size (release, stripped) | 24.0 MiB (25,121,600 bytes) |
| Worker resident memory, idle | 14.8 MiB (15,136 KiB) |
| SessionStart hook (context from SQLite) | 5.6 ms |
| UserPromptSubmit hook | 9.3 ms |
| PreToolUse hook (file timeline) | 5.0 ms |
| PostToolUse hook (redact, queue) | 10.2 ms |

Hook times are the wall time of the whole process (start, read stdin,
SQLite, print), the mean of 100 runs. Most of the binary is the in-process
ONNX runtime for vector search.

### Against claude-mem

`scripts/bench/run.sh` runs both in the same Linux container with the
network off (`--network none`), so claude-mem's telemetry, auto-update and
model calls cannot reach anything, and nothing outside Docker is touched.
claude-mem v17.2.0 is installed the way its installer does it (same
`bun install` flags, compiled `claude-mem` launcher on PATH); cmr is the
published image. Same steps for both: start the worker, 200 tool events in
one session, then each hook 100 times. Neither has a model. claude-mem
stores nothing without one, so its database is seeded with 200
observations by its own `SessionStore` first, and both context hooks return
200 observations. Results are the mean of 3 runs (`scripts/bench/results.txt`;
Docker Desktop on an Apple M-series laptop, linux/arm64, 8 CPUs, 2 GB):

| What | cmr | claude-mem |
|---|---|---|
| On disk after install | 24.4 MiB (one binary) | 696.6 MiB (Bun, launcher, `node_modules`) |
| Worker start | 0.11 s | 1.9 s |
| Worker memory, idle after 200 events | 8.2 MiB | 161.0 MiB |
| Worker memory after 400 more hook calls | 8.2 MiB | 177.6 MiB |
| SessionStart hook (context) | 2.8 ms | 78.0 ms |
| UserPromptSubmit hook | 9.2 ms | 80.6 ms |
| PreToolUse hook (file context) | 1.5 ms | 79.2 ms |
| PostToolUse hook (async in both) | 9.5 ms | 76.3 ms |

Hook times are whole-process wall time per call, mean of 100 (p95 is in
the results file). This is claude-mem's best case: telemetry and
auto-update are turned off, and its Chroma vector sync cannot start without
Python and the network, so the extra process it runs in a normal install is
not counted. Its PostToolUse is async, so Claude Code does not wait for it;
the other three hooks are waited for at every session start, prompt and
file read.

## Not built

Promised in [docs/DESIGN.md](docs/DESIGN.md) but not built, with the
reason:

| What | Why |
|---|---|
| Parity recordings with rust-anything (`tests/parity/`, replayed in CI) | Recording claude-mem's hooks and worker runs its real code, which has telemetry on by default and starts its worker; doing that safely needs rust-anything's sandbox, which is not available here. The formats are short and were ported line by line; the checks are hand-written golden tests instead. The importer's fixture is built by claude-mem's own code (`scripts/fixtures/`) |
| Semantic context at UserPromptSubmit (`context.semantic_inject`, off by default in claude-mem too) and `POST /api/context/semantic` | It needs the embedding model in a short-lived hook (about 1 s to load). The setting is accepted and does nothing yet |
| claude-mem's REST paths for data and search (`/api/search`, `/api/timeline`, `/api/observations`, ...) | Nothing calls them: the MCP server reads SQLite directly, the viewer has its own `/api/v1/viewer/*` routes, and remote clients use `/api/v1/events` and `/api/v1/mcp` |
| Git-remote project naming and named environments | Path-based naming covers the common case; they can be added as options |
| HTTPS in the hook client for `worker.url` | It would add a TLS stack to every hook; use a private network or an SSH tunnel |
| Integrations for agents other than Claude Code | Owner decision: Claude Code only |

## Development

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test                            # unit, integration and end-to-end tests
scripts/e2e.sh                        # the end-to-end test alone, with its output
scripts/measure.sh                    # the numbers above
scripts/bench/run.sh                  # cmr against claude-mem, in Docker with no network
```

No test uses the network, an API key, `claude -p` or a model download;
every test runs under temporary directories. Read
[docs/DESIGN.md](docs/DESIGN.md) and [CLAUDE.md](CLAUDE.md) before
changing anything.

## Credit and licence

cmr is a rewrite of [claude-mem](https://github.com/thedotmack/claude-mem)
by Alex Newman, and derives from it: the design, the observer prompts and
mode text, the output formats and the `mem-search` skill. Thank you.

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
