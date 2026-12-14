# claude-mem-rs design

This is the plan for a Rust rewrite of
[claude-mem](https://github.com/thedotmack/claude-mem). It was written from the
source of claude-mem **v17.2.0**, commit `09f100c2b428451f40825ee34d482ed892d01634`
(2 Dec 2026). Every path in the inventory is relative to that repository. To
read along, clone it into `.reference/claude-mem` (see `CLAUDE.md`).

Contents:

1. [Goals](#1-goals)
2. [How claude-mem works](#2-how-claude-mem-works)
3. [Inventory and decisions](#3-inventory-and-decisions)
4. [Rust design](#4-rust-design)
5. [Improvements over claude-mem](#5-improvements-over-claude-mem)
6. [Test plan](#6-test-plan)
7. [Steps 2 to 4](#7-steps-2-to-4)
8. [Questions for the owner](#8-questions-for-the-owner)

Words used here:

- **Keep**: behave the same way.
- **Change**: keep the feature, change how it works. The reason is given.
- **Drop**: not in the rewrite. The reason is given.

## 1. Goals

In order of priority:

1. Fully self-hosted and free to run. No account, subscription, hosted
   service, telemetry, licence key or paid feature. Works offline on one
   machine. The LLM and the embedding model are optional and local.
2. One Rust binary. No Node, Bun or Python at run time.
3. Behaves like claude-mem where it matters: the same Claude Code hook points,
   the same kinds of stored data, comparable search tools, and an importer for
   an existing claude-mem database.
4. Better where it can be: memory, start-up time, no orphan processes, a
   crash-safe queue, secret redaction, per-project isolation, clear config,
   real tests.

## 2. How claude-mem works

claude-mem is a Claude Code plugin written in TypeScript and run by Bun.

1. **Hooks.** Claude Code runs `claude-mem hook claude-code <event>` on
   SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, Stop,
   SubagentStop and SessionEnd (`plugin/hooks/hooks.json`). Each hook reads
   the event JSON on stdin and talks to the worker over HTTP.
2. **Worker.** A Bun daemon on `127.0.0.1:37700 + uid % 100`
   (`src/shared/install-port.ts`) keeps a per-session buffer of tool events in
   memory and feeds them to an "observer" LLM conversation.
3. **Compression.** The observer turns each tool event into zero or more
   *observations* (XML: type, title, subtitle, facts, narrative, concepts,
   files read and modified), and at Stop writes a *session summary* (request,
   investigated, learned, completed, next steps, notes). The default observer
   is the Claude Agent SDK on the user's Claude login (`CLAUDE_MEM_PROVIDER=claude`).
4. **Storage.** SQLite (`~/.claude-mem/claude-mem.db`, schema version 77) with
   FTS5, plus Chroma for vectors, run through `uvx chroma-mcp`.
5. **Context injection.** At SessionStart the hook asks the worker for a
   timeline of recent observations and summaries for the project and returns
   it as `additionalContext`. PreToolUse adds past observations about a file
   before Claude reads it.
6. **Search.** An MCP server (`plugin/.mcp.json`, `src/servers/mcp-server.ts`)
   offers `search`, `timeline`, `get_observations` and about 25 more tools.
7. **Viewer.** Two web UIs served by the worker: the classic memory viewer
   (`/viewer`) and "My Work" (`/`).

Around that core it has many extras: integrations for about 25 other agents, a
hosted inference gateway and cloud sync (cmem.ai), PostHog telemetry,
auto-update, a Postgres "server runtime", media capture, work state, deliverables
and more. Section 3 lists them all.

## 3. Inventory and decisions

### 3.1 Hooks (Claude Code)

All hooks run one launcher, `claude-mem` (`src/launcher/claude-mem-launcher.ts`),
which runs `plugin/scripts/hook-service.cjs` under Bun
(`src/cli/hook-entry.ts`, `src/cli/hook-command.ts`). The input adapter is
`src/cli/adapters/claude-code.ts`; handlers are in `src/cli/handlers/`.

Shared rules (`src/cli/hook-command.ts:109-211`, `src/shared/hook-constants.ts`):

- A hook never exits with code 2 and never blocks Claude Code. Every failure
  builds the no-op result `{continue: true, suppressOutput: true}`; the
  Claude Code adapter (`formatOutput`) prints only `hookSpecificOutput` and
  `systemMessage`, so what reaches stdout is `{}`, and for SessionStart
  `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":""}}`.
  Exit code 0.
- Env switches skip hooks before stdin is read:
  `CLAUDE_MEM_DISABLE_TOOL_HOOKS`, `CLAUDE_MEM_DISABLE_OBSERVATION`,
  `CLAUDE_MEM_DISABLE_FILE_CONTEXT`, `CLAUDE_MEM_DISABLE_SUMMARY`.
- Fields read from stdin: `session_id`, `cwd`, `source`, `prompt`,
  `tool_name`, `tool_input`, `tool_response`, `tool_use_id`,
  `transcript_path`, `last_assistant_message`, `agent_id`, `agent_type`,
  `hook_event_name` (a `PostToolUseFailure` response becomes
  `{is_error, error, is_interrupt}`).

| Hook | Matcher, timeout | What it does | Source | Decision |
|---|---|---|---|---|
| Setup | `*`, 300 s | Runs `version-check.js`, installs Bun deps if missing | `plugin/hooks/hooks.json`, `plugin/scripts/version-check.js` | **Drop.** One binary has no dependencies to install. |
| SessionStart `start` | all sources, async | Starts the worker | `src/services/worker-service.ts:2215`, `src/services/worker-spawner.ts` | **Change.** Not needed as a separate hook: the hooks that need the worker start it (4.6). |
| SessionStart `context` | `startup\|clear\|compact`, 60 s | `GET /api/context/inject`; returns `additionalContext` (timeline) and a `systemMessage` banner. Skips `resume` (keeps the prompt cache) and excluded projects. | `src/cli/handlers/context.ts:461-841` | **Keep**, but computed by the hook process straight from SQLite (4.6), so it works with no worker. |
| SessionStart `ensure-launcher` | 180 s | Places the on-PATH launcher after plugin updates | `src/launcher/ensure-launcher.ts` | **Drop.** The plugin calls the binary directly. |
| UserPromptSubmit `session-init` | 15 s | `POST /api/sessions/init` {contentSessionId, project, prompt, platformSource, cwd, agentId, agentType}; creates the session, stores the prompt, numbers the turn. A prompt that is empty after tag stripping is stored as a private turn and turns off capture for that turn. Optional semantic inject (`/api/context/semantic`, off by default). | `src/cli/handlers/session-init.ts`, `src/services/worker/http/routes/SessionRoutes.ts:1025-1045` | **Keep**. Semantic inject kept as an option, off by default. |
| PostToolUse and PostToolUseFailure `observation` | `*`, async | One `POST /api/sessions/observations` with a 250 ms deadline. Never retried, never written to disk. Skips claude-mem's own tools, excluded projects, `CLAUDE_MEM_SKIP_TOOLS` (default `ListMcpResourcesTool,SlashCommand,Skill,TodoWrite,AskUserQuestion`), private turns, duplicates by `tool_use_id`. | `src/cli/handlers/observation.ts`, `src/cli/live-observer-event.ts`, `src/services/worker/http/shared.ts:234-519` | **Change.** The hook writes the event to the durable queue itself (4.6). An event is never lost because the worker was down. Skip rules kept. |
| PreToolUse `file-context` | `Read\|read_file\|Bash\|Grep\|Glob\|memory_search...`, 15 s | `GET /api/observations/by-file` for files of 1.5 KB or more; injects up to 15 past observations as a timeline. A "read gate" denies a full Read of a source file of 32 KB or more and points to `smart_outline`. Also injects search results when Claude reads its native memory folder. | `src/cli/handlers/file-context.ts:373-491`, `memory-search.ts`, `file-context-dedupe.ts` | **Keep** the file timeline (from SQLite in the hook). **Drop** the read gate: it denies a normal tool call and depends on tree-sitter tools we do not ship. **Drop** the native-memory search inject for now (small; can return later). |
| Stop `summarize` | async | Takes `last_assistant_message` (or the last assistant turn from the transcript), strips tags, `POST /api/sessions/summarize`. Skips subagents. Also captures advisor calls and deliverables. | `src/cli/handlers/summarize.ts:107-271` | **Change** like `observation`: queued durably. Advisor calls and deliverables dropped (3.15). |
| SubagentStop | async | Spools `subagent_stop` metadata and deliverables | `src/cli/handlers/subagent-stop.ts` | **Keep** as a light marker (agent id on the session). Deliverables dropped. |
| SessionEnd | async, 1.5 s budget | Spools `session_end`; the worker wraps the session up | `src/cli/handlers/session-end.ts` | **Keep**: marks the session completed and lets the worker write a final summary if none exists. |

The durable "hook spool" (`src/shared/hook-spool.ts`,
`src/services/worker/hook-spool-drain.ts`, files in `<data>/state/hook-spool/`)
exists only for metadata events in claude-mem. **Change**: the SQLite queue
replaces it for every event.

Hooks also exist for other agents (3.13). The Claude Code ones come first.

### 3.2 Worker process

| Item | claude-mem | Source | Decision |
|---|---|---|---|
| Start | Spawned by `claude-mem start` or lazily by a hook, under a spawn lock; `bun worker-service.cjs --daemon`, detached with `setsid` | `src/services/worker-spawner.ts`, `src/shared/worker-spawn-gate.ts`, `src/services/infrastructure/ProcessManager.ts:607` | **Keep** lazy start. One lock file per data directory instead of a PID file plus port probing. |
| Port and bind | `127.0.0.1`, port `37700 + uid % 100` | `src/shared/install-port.ts`, `src/services/worker/worker-bind-host.ts` | **Keep** 127.0.0.1. **Change** port: the OS picks a free port and the worker writes it to `worker.json`; a fixed port is still allowed in config. Avoids clashing with a claude-mem install on the same machine. |
| Readiness | `/api/health`, `/api/readiness`, `/api/ready` (SSE boot phases); 503 until DB init ends | `src/services/server/Server.ts:533`, `src/services/worker-service.ts:943-975` | **Change**: start-up is fast enough (open SQLite, migrate) that one `/api/health` is enough. |
| PID and heartbeat files, supervisor registry | `worker.pid`, `worker-heartbeat.json`, `supervisor.json` | `src/supervisor/*` | **Change**: one `worker.lock` (advisory lock held for the worker's life) and `worker.json` (pid, port, version, token path). The OS releases the lock when the process dies, so there is no stale-PID logic. |
| Orphan handling | Registry of children, a boot sweep that kills orphaned `chroma-mcp` trees, ghost-port reclaim, version-mismatch SIGKILL | `src/supervisor/orphan-chroma-sweep.ts`, `src/shared/port-reclaim.ts`, `src/shared/worker-utils.ts:1344-1410` | **Change**: there are no long-lived children (no Chroma, no SDK subprocess pool). The only child is a `claude -p` run per job, in the worker's process group, killed on timeout and on drop. |
| Shutdown | `/api/admin/shutdown`, signals, graceful drain, cascade SIGTERM/SIGKILL | `src/services/worker-shutdown.ts`, `src/supervisor/shutdown.ts` | **Keep** signals and an admin route. On shutdown, items in progress are released back to the queue. |
| Idle exit | Opt-in, `CLAUDE_MEM_IDLE_EXIT_SEC=0` (off) | `src/services/worker/idle-exit-monitor.ts` | **Change**: on by default (10 minutes with an empty queue and no viewer client). The worker is started again by the next hook that needs it. |
| HTTP auth | None by default. Optional local token (`CLAUDE_MEM_LOCAL_API_TOKEN`), localhost-only admin routes, Host and CORS guards | `src/shared/local-api-token.ts`, `src/services/worker/http/middleware.ts` | **Change**: a token is always required except for `GET /api/health`. It is random per data directory, in a `0600` file. Host and Origin checks kept. Binding to a non-loopback address refuses to start without a configured token. |

### 3.3 Worker HTTP routes

claude-mem has about 150 routes (`src/services/worker/http/routes/*.ts`,
`src/services/server/Server.ts`). Decisions by group:

| Group | Routes | Decision |
|---|---|---|
| Health and admin | `/api/health`, `/api/readiness`, `/api/ready`, `/api/version`, `/api/admin/{shutdown,restart,doctor}` | Keep `health`, `version`, `admin/shutdown`. Drop the rest (not needed, see 3.2). |
| Sessions | `POST /api/sessions/{init,observations,summarize,session-end}` (`SessionRoutes.ts:661-695`) | Keep as `POST /api/v1/events` (one route, typed body). Used by remote hooks (Docker server mode) and other agents. Local hooks write to SQLite directly. |
| Context | `GET /api/context/inject`, `/api/context/recent`, `/api/context/preview`, `POST /api/context/semantic` | Keep `inject` and `semantic` (same output as the hook). |
| Search | `/api/search`, `/api/timeline`, `/api/timeline/by-query`, `/api/search/by-file`, `/api/observations/by-file`, `POST /api/dumb-search` (`SearchRoutes.ts:238-251`) | Keep `search`, `timeline`, `observations/by-file`. Drop `dumb-search` (3.10). |
| Data | `/api/observations`, `/api/summaries`, `/api/prompts`, `/api/observation/:id`, `POST /api/observations/batch`, `/api/session/:id`, `/api/sessions`, `/api/stats`, `/api/projects`, `POST /api/projects/merge`, deletes (`DataRoutes.ts:238-262`) | Keep (the viewer and MCP need them). |
| Tool uses | `/api/tool-uses`, `POST /api/tool-uses/batch` | Keep, only when raw tool capture is on. |
| Memory | `POST /api/memory/save`, `/api/memory/ingest` | Keep `save` (manual memory). Drop `ingest` (Claude auto-memory watcher, 3.15). |
| Settings, logs | `/api/settings`, `/api/logs`, `/api/mcp/*` | Keep read-only settings and logs. Config is edited in the file. |
| Spool | `/api/spool/{nudge,ingest}` | Change: `POST /api/v1/nudge` (wake the worker). Remote ingest is `/api/v1/events`. |
| Viewer | `/`, `/viewer`, `/stream` (SSE) | Keep `/` (one viewer) and `/stream`. |
| Chroma, dedup, advisor, work state, corpus, backup, media, sync, TeamBrain, My Work, setup, review stack, telemetry | many | Drop with their features (3.8, 3.15, 3.16). Backup becomes a CLI command. |
| Server runtime `/v1/*` (Postgres) | `src/server/routes/v1/ServerV1Routes.ts` | Drop. The Docker image of the same binary is the shared server (4.6). |

### 3.4 The queue

claude-mem (`docs/architecture/observer-lifecycle.md`, `AGENTS.md`,
`src/services/worker/SessionMessageBuffer.ts`, `src/shared/observer-work-policy.ts`,
`src/services/worker/paid-send-budget.ts`):

- Tool events live only in memory: at most 128 per session and 1,024 per
  worker, dropped after 5 minutes, deduplicated by `tool_use_id`.
- On a crash, restart, quota error or login error, pending events are
  discarded on purpose and never replayed.
- Each batch may be sent to the paid provider at most twice ("paid-send budget").
- The old durable table `pending_messages` (migration v16,
  `src/services/sqlite/SessionStore.ts:1860-1897`) is no longer used.

The reason is cost: the default observer is a paid or quota-limited model,
and the observer is a long stateful conversation, so replaying fragments later
is both expensive and wrong.

**Decision: change.** The rewrite has a durable SQLite queue (`pending_work`,
`crates/cmr-storage/src/queue.rs`). It keeps the spirit of the cost rules:

- The compressor is **stateless per item**: each prompt carries what it needs
  (the user's request for the turn, the tool event, the titles of the
  session's recent observations). Replaying an item is therefore correct.
- Replay is **bounded**: at most `max_attempts` (default 3) per item, with
  backoff; items older than `max_age` (default 24 h) are marked failed at
  start-up instead of being processed; failed items are never retried
  except by an explicit `queue retry`.
- A quota or authentication error **pauses** the provider (items are released,
  not counted as attempts) for a set time instead of discarding them. With the
  default local providers this costs nothing. For `claude-cli` the config can
  choose `on_quota = "discard"` to match claude-mem.
- Deduplication by `(session, tool_use_id)` is a unique index, so a hook that
  fires twice queues once.
- Items of one session are processed in order, one at a time; sessions run in
  parallel.

### 3.5 Compression: prompts and formats

| Item | claude-mem | Source | Decision |
|---|---|---|---|
| Observer prompt | Built from mode text: system identity, observer role, recording focus, skip guidance, then an XML skeleton of `<observation>` | `src/sdk/prompts.ts:44-152`, `plugin/modes/code.json` | **Keep** the XML output format and the field set, so stored data has the same shape. **Change** the framing: one self-contained prompt per item instead of a long conversation (3.4). |
| Per-event prompt | `<observed_from_primary_session>` with `what_happened`, `occurred_at`, `working_directory`, `parameters`, `outcome`; fields over 16,000 chars cut to 60 % head and 30 % tail with an `<elided .../>` marker; image payloads replaced | `src/sdk/prompts.ts:186-472` | **Keep**, including the limits and image stripping. |
| Summary prompt | `<summary>` with request, investigated, learned, completed, next_steps, notes; driven by the last assistant message; `<skip_summary reason=""/>` for nothing | `src/sdk/prompts.ts:478-512`, `docs/architecture/summary-content.md` | **Keep.** Also give it the session's observation titles, so the no-LLM path and the LLM path see the same input. |
| Modes | `code` and others (law-study, email-investigation, meme-tokens), 29 language overrides, deep-merged; `CLAUDE_MEM_MODE` | `plugin/modes/*.json`, `src/services/domain/ModeManager.ts` | **Keep** the mode JSON format and ship the `code` mode (embedded in the binary). Other modes load from `<data>/modes/`. Language overrides: keep the mechanism; ship `code` only at first. |
| Observation types (code mode) | bugfix, feature, refactor, change, discovery, decision, security_alert, security_note, sensitive | `plugin/modes/code.json` | **Keep.** |
| Concepts | how-it-works, why-it-exists, what-changed, problem-solution, gotcha, pattern, trade-off | `plugin/modes/code.json` | **Keep.** |
| Parser | Regex, case-insensitive; unknown type kept; missing type becomes the mode's first type; concepts cut at `:` and dropped if equal to the type; prose salvaged into title and narrative; entities decoded | `src/sdk/parser.ts` | **Keep** the same tolerance, written as a small Rust parser with tests from claude-mem's own cases. |
| Bad output | Retry once in a fresh generation, then fallback provider, then drop; summaries without progress are not stored | `src/services/worker/agents/ResponseProcessor.ts:700-1010` | **Keep** "retry once, then fallback". **Change** "then drop" into "then store the no-LLM observation", so nothing is lost. |
| Tier routing, thinking, conversation recycle | `CLAUDE_MEM_TIER_ROUTING_ENABLED`, `OBSERVER_MAX_CONVERSATION_CHARS` | `src/shared/SettingsDefaultsManager.ts` | **Drop.** One model per provider; no long conversation to recycle. |

### 3.6 Providers

| Provider | Needs | Source | Decision |
|---|---|---|---|
| `claude` (default): Claude Agent SDK | Claude Code login (subscription) or `ANTHROPIC_API_KEY` | `src/services/worker/ClaudeProvider.ts`, `src/shared/EnvManager.ts` | **Change** to `claude-cli`: run `claude -p` (the user's own CLI and login), one call per item, JSON output, no tools. Not the default. |
| `gemini` | Gemini API key | `src/services/worker/GeminiProvider.ts` | **Drop** as its own provider. Reachable through `openai-compatible` if the user wants it. |
| `openrouter` | OpenRouter key; also the route to the paid cmem.ai gateway | `src/services/worker/OpenRouterProvider.ts`, `src/shared/cmem-gateway.ts` | **Drop** as its own provider (OpenRouter speaks the OpenAI API). The cmem gateway is dropped (3.16). |
| `openai-compatible` | Base URL, model, optional key; 34 presets incl. Ollama, LM Studio, vLLM | `src/services/worker/OpenAICompatProvider.ts`, `src/shared/openai-compat-presets.ts` | **Keep**, with presets for Ollama, llama.cpp server, LM Studio and vLLM only (all local). Any other URL works by config. |
| `codex` | Codex CLI with a ChatGPT login | `src/services/worker/CodexProvider.ts`, `docs/codex-provider.md` | **Drop** for now. Could return later as another CLI provider. |
| No provider | Not possible: an LLM is required | - | **New**: the `none` provider builds observations and summaries from the event itself (4.4). It is the default, so nothing is required at install time. |
| Quota fallback, paid-send budget, cmem 402 handling | `CLAUDE_MEM_QUOTA_FALLBACK_*`, `paid-send-budget.ts`, `cmem-cap-probe.ts` | | **Change**: a provider chain from config (for example `ollama` then `none`). Quota and auth errors pause, see 3.4. |

### 3.7 Database schema and migrations

claude-mem keeps one SQLite file, `~/.claude-mem/claude-mem.db`. Its schema is
built by about 60 `ensure*`/`add*` methods run in the `SessionStore`
constructor (`src/services/sqlite/SessionStore.ts:291-378`), recording
versions in `schema_versions` (latest 77). FTS5 tables are created by
`SessionSearch` (`src/services/sqlite/SessionSearch.ts:280-330`). Pragmas:
`busy_timeout`, `foreign_keys = ON`, `synchronous = NORMAL`
(`src/services/sqlite/connection.ts:133-139`).

The exact v77 schema was generated by running claude-mem's own `SessionStore`
under a temporary HOME. It is saved as
`crates/cmr-storage/tests/fixtures/claude-mem-v77-schema.sql`. It has 45
tables. Decisions:

| claude-mem table | What it holds | Decision |
|---|---|---|
| `sdk_sessions` | One row per agent session: `content_session_id` (agent's id), `memory_session_id`, project, platform, first prompt, status, prompt counter, cwd | **Keep** as `sessions`. `memory_session_id` is always set (claude-mem fills it later from the SDK). |
| `observations` | The compressed records, plus sync, reinforcement and dedup columns | **Keep** as `observations` with the same content columns. Sync columns go to `extra` on import. Reinforcement columns (`reinforcement_dates`, `last_reinforced`) were added in migration 3 and are copied (4.11). **Add** `expires_at` (migration 5, improvement 20); claude-mem has no such column, so imported rows never expire. |
| `session_summaries` | Summaries | **Keep** as `summaries`. |
| `user_prompts`, `private_prompt_turns` | Prompts; turns that were entirely private | **Keep**, merged into `user_prompts` with an `is_private` flag. |
| `observation_files` | Path index | **Keep** with a `kind` (read or modified). |
| (none) | | **Add** `observation_entities` and `observations.entities_version` (migration 6, improvement 22). Derived: rebuilt from the text on import. |
| `tool_uses`, `committed_observation_tool_uses` | Raw tool events and "already observed" marks | **Keep** `tool_events` (optional, off by default). The commit marks are replaced by the queue's dedup index. |
| `pending_messages` | Legacy queue | **Change**: new `pending_work` table (3.4). |
| `observations_fts`, `session_summaries_fts` | FTS5, unicode61, external content with triggers | **Keep** the same columns. **Change** the tokenizer to `porter unicode61` (migration 4, improvement 19). **Add** `user_prompts_fts` (claude-mem searches prompts with LIKE). |
| `deleted_content_sessions`, `deleted_memory_sessions` + triggers | Stop a deleted session from coming back through sync | **Drop** (no sync). Kept as legacy rows on import. |
| `sync_*` (10 tables) | Cloud sync | **Drop** (3.16). |
| `media_*` (7 tables), `observation_media_links` | Image capture and cloud upload | **Drop** (3.15). |
| `telegram_wrapups` | Telegram summaries | **Drop**. |
| `token_df`, `dedup_meta`, `observation_dedup_candidates` | Opt-in near-duplicate review | **Drop** for now (exact dedup is kept through `content_hash`). |
| `advisor_calls`, `deliverables`, `deliverable_review_*`, `remote_deliverable_reviews`, `work_state_entries` | Features dropped in 3.15 | **Drop**. |
| `hook_spool_consumed`, `history_replay_receipts`, `workspace_prompt_sources` | Spool and import bookkeeping | **Drop**. |
| `schema_versions` | Migration record | **Change**: `schema_migrations` plus `PRAGMA user_version`. |

New tables: `embeddings` (local vectors), `legacy_rows` (verbatim rows from
an import that have no typed table), `kv`.

The importer keeps **everything**: rows of dropped tables go to
`legacy_rows` as JSON; columns without a typed column go to the row's `extra`
JSON column. The full map is `crates/cmr-storage/src/import_map.rs`, and a test
checks it against the v77 fixture.

The rewrite's own migrations are numbered SQL scripts
(`crates/cmr-storage/src/migrations.rs`), each in one transaction. A database
from a newer build is refused. Shipped migrations are never edited.

### 3.8 Context injection

| Item | claude-mem | Source | Decision |
|---|---|---|---|
| What is injected | A pointer to `~/.claude-mem/RULES-AND-TOOLS.md`, work state, the last reply (off), then per day: rows `<id> <time> <emoji> <title>`, summary rows `S<id> <request>`, the newest N with narrative or facts, then the last summary's fields | `src/services/context/ContextBuilder.ts`, `sections/*`, `formatters/AgentFormatter.ts`, `HeaderRenderer.ts`, `SummaryRenderer.ts` | **Keep** the timeline format (ids, times, type emoji, summary rows, last summary fields). **Change** the header: a short inline legend and tool hint instead of a pointer to a separate file. Work state dropped. |
| Selection | 50 newest observations (`CLAUDE_MEM_CONTEXT_OBSERVATIONS`), 10 summaries (`_SESSION_COUNT`), filtered by the mode's types and concepts, main agent only, project and merged projects | `src/services/context/ObservationCompiler.ts:131-401`, `ContextConfigLoader.ts` | **Keep**, with the same defaults. |
| Sizing | Hard limit of 10,000 characters; render, measure, drop narratives, then the last summary, then halve counts; binary search | `src/services/context/ContextBudget.ts` | **Keep** the 10,000 character limit and the order of reductions. |
| Reinforcement ranking | ACT-R re-ranking, off by default (`CLAUDE_MEM_REINFORCE_ALPHA=0`) | `src/services/reinforcement/` | **Keep** since 2026-12-14 (owner's request): `context.reinforce_alpha`, off by default as there. See 4.11. |
| Terminal banner | Coloured copy in `systemMessage` | `src/cli/handlers/context.ts:835` | **Keep**, short and optional. |
| Notices | Onboarding, stale OAuth, cmem gateway fallback, trial days, release notes | `src/cli/handlers/context.ts` | **Drop** all but a one-line "worker queue has N failed items" warning. |
| File context (PreToolUse) | Up to 15 observations per file, one per session, ranked (+2 modified, +2 few files), dedup per session and file | `src/cli/handlers/file-context.ts`, `file-context-dedupe.ts` | **Keep**. The per-session dedup moves into `kv`. |
| `CLAUDE.md` / rules files | Writes a `<claude-mem-context>` block into `CLAUDE.md`, Cursor rules, AGENTS.md for some hosts; off for Claude Code (`CLAUDE_MEM_FOLDER_CLAUDEMD_ENABLED=false`) | `src/utils/context-injection.ts` | **Drop** for Claude Code. Revisit with the other agents (3.13). |

### 3.9 Search and MCP tools

The MCP server is `src/servers/mcp-server.ts` (28 tools, visibility rules in
`mcp-tool-visibility.ts`). The core workflow is search, then timeline, then
get_observations. Decisions:

| Tool | Parameters (claude-mem) | Decision |
|---|---|---|
| `search` | `query`, `limit` (20), `project`, `type` (`observations\|sessions\|prompts\|<obs type>`), `obs_type`, `dateStart`, `dateEnd`, `offset`, `orderBy` | **Keep** name, parameters and index format (`\| ID \| Time \| T \| Title \| Read \|` table, `S` and `P` ids). `deep`, `projectId`, `platformSource` dropped. **Add** `include_expired` (improvement 20). |
| `timeline` | `anchor` (id, `S<id>` or ISO time), `query`, `depth_before`, `depth_after`, `project` | **Keep**. |
| `get_observations` | `ids` (up to 100), `orderBy`, `limit`, `project` | **Keep**. |
| `save_memory` | `text`, `title`, `project`, `metadata` | **Keep**. **Add** `expires_at` (improvement 20). |
| `important_workflow` | none: help text | **Keep**. |
| `get_tool_uses` | `ids`, `limit`, `project` | **Keep**, only when raw capture is on. |
| `session_start_context` | `project`, `full` | **Keep**. |
| `dumb_search` | one call that returns details | **Drop**: `search` plus `get_observations` covers it. |
| `smart_search`, `smart_outline`, `smart_unfold` | tree-sitter code navigation | **Drop**: not memory, and needs a downloaded tool. Could be a later add-on. |
| `build_corpus` and 5 corpus tools | "knowledge agents" on saved corpora | **Drop** (LLM-heavy, niche). |
| `work_state_*`, `team_*`, `get_review_stack`, `import_review_cards`, `observation_*` | dropped features | **Drop**. |

Search engine:

| Item | claude-mem | Source | Decision |
|---|---|---|---|
| Keyword | FTS5 on observations and summaries; every word quoted and ANDed; then substring LIKE for CJK and Thai; then ANY-word with document-frequency pruning; prompts by LIKE | `src/services/sqlite/SessionSearch.ts:520-830`, `search-query.ts` | **Keep** the same steps. Prompts get FTS5 too. |
| Vector | Chroma via `uvx chroma-mcp==0.2.6`, all-MiniLM-L6-v2 ONNX, one shared collection; documents per field | `src/services/sync/ChromaMcpManager.ts`, `ChromaSync.ts:609-923` | **Change**: in-process. Vectors in the `embeddings` table, the same model family run locally (4.5). No Python, no `uvx`, no server. One vector per observation (title, subtitle, narrative and facts joined) instead of one per field. |
| Hybrid | Reciprocal rank fusion, k = 60, keyword top 100; 90-day window without dates | `src/services/worker/search/SearchOrchestrator.ts`, `src/shared/reciprocal-rank-fusion.ts` | **Keep** RRF k = 60 and the 90-day default window. |
| No model | Chroma off: SQLite only | | **Keep**: keyword search always works with no model downloaded. |

### 3.10 Web viewer

| Item | claude-mem | Source | Decision |
|---|---|---|---|
| Classic viewer (`/viewer`) | React 19 bundle: memory feed with project and type filters, sessions, session detail, context preview, settings, logs; SSE `/stream` with `new_observation`, `new_summary`, `new_prompt`, `processing_status` and more | `src/ui/viewer/`, `src/services/worker/http/routes/ViewerRoutes.ts:227-239`, `hooks/useSSE.ts:211-273` | **Keep** the features (feed, filters, sessions, context preview, queue status, logs, read-only settings), as plain HTML, CSS and a little JS embedded in the binary. No Node build. |
| My Work (`/`) | Vite + React app with LLM "judges", focus areas, review stack, setup funnel with checkout, cloud sample mode | `src/ui/my-work/`, `src/services/work-view/` (86 files) | **Drop**: tied to paid and cloud features, and runs extra LLM calls. |
| GitHub stars badge, promo links | Browser calls `api.github.com`; cmem.ai promos | `src/ui/viewer/hooks/useGitHubStars.ts:78`, `constants/promo.ts` | **Drop** (network, promotion). |

### 3.11 Settings

claude-mem has about 300 settings (`src/shared/SettingsDefaultsManager.ts:563-922`)
in `~/.claude-mem/settings.json` (all defaults written on first run, mode
0600), each overridable by an env variable of the same name. Data directory:
`CLAUDE_MEM_DATA_DIR`, else `~/.claude-mem` (`src/shared/paths.ts:129-157`).

**Change**: one TOML file, `<data>/config.toml`, with only the settings that
exist in the rewrite, each documented, and only non-default values written.
Env overrides use `CMR_<SECTION>_<KEY>` (values read as TOML, or as a
comma-separated list for list keys). `cmr config show`
prints the effective config and where each value came from. Settings kept
(with claude-mem's name in brackets) are listed in 4.3.

### 3.12 Privacy

| Item | claude-mem | Source | Decision |
|---|---|---|---|
| Tag stripping | Removes `private`, `claude-mem-context`, `system_instruction`, `system-instruction`, `persisted-output`, `system-reminder` blocks (nested, balanced; unclosed left alone) | `src/utils/tag-stripping.ts:5-140` | **Keep** the same tags and rules. **Add** `cmr-context` (our own injected block). |
| Where | Tool input/response JSON, prompts, last assistant message, before clipping | `src/services/worker/http/shared.ts:397-402`, `SessionRoutes.ts:947`, `summarize.ts:194` | **Change**: in the hook process, before anything is written to disk or sent anywhere. |
| Private prompt | Empty after stripping: turn stored without text, no observations or summary for that turn | `src/services/worker/validation/PrivacyCheckValidator.ts` | **Keep**. |
| Secret redaction | Off by default; about 40 built-in patterns (AWS, GitHub, OpenAI, Anthropic, Slack, JWT, PEM, Stripe, ...), optional generic patterns, custom regexes; `<redacted type='name'/>` | `src/utils/redaction.ts:116-363` | **Change**: **on by default**, same marker format, same built-ins plus generic `KEY=value` patterns for names containing `TOKEN`, `SECRET`, `PASSWORD`, `API_KEY`. Applied before storage and before any provider call. |
| Excluded projects | `CLAUDE_MEM_EXCLUDED_PROJECTS` globs | `src/shared/should-track-project.ts` | **Keep**. |
| Own tools not observed | `memory_*`, search tools | `src/shared/memory-retrieval-tools.ts:18` | **Keep** (our MCP tool names). |

### 3.13 Integrations for other agents

From `src/services/integrations/`, `src/cli/adapters/`, `src/integrations/`:

| Agent | How claude-mem captures | Decision |
|---|---|---|
| Codex CLI | `~/.codex/hooks.json` user hooks, adapter `codex.ts`; MCP in `config.toml` | **Drop** (owner decision 8.3: Claude Code only). |
| Cursor | `~/.cursor/hooks.json`, rules file `.cursor/rules/claude-mem-context.mdc` | **Drop** (8.3). |
| Gemini CLI, Antigravity | `~/.gemini/settings.json` hooks | **Drop** (8.3). |
| Windsurf | `~/.codeium/windsurf/hooks.json` | **Drop** (8.3). |
| OpenCode, OpenClaw, OMP, Pi, Hermes, DSH | In-process plugins in JS or Python calling the worker's REST API | **Drop** (8.3). |
| Transcript watcher | Tails JSONL (and zstd) transcripts with a schema config | `src/services/transcripts/` | **Drop** (8.3). |
| Devin, Kimi, ZCode, MCode, Muse, Qoder, T3, Grok, Aider, Copilot, Goose, Roo, Warp, Zed | Niche hook or MCP-only setups | **Drop** for now. MCP-only hosts work with `cmr mcp`. |
| cowork "cmem-pro", Eve template | Send everything to cmem.ai | **Drop** (hosted, paid). |
| iMessage observer (Photon line is paid), Telegram and Notion exporters | | **Drop**. |

The Rust hook takes an adapter name (`cmr hook <agent> <event>`),
so adding an agent is one input mapping. A `raw` adapter accepts our own
event JSON for scripts.

### 3.14 Everything that needs an account, a paid service, telemetry or the network

| Feature | What it does | Default in claude-mem | Source | Decision |
|---|---|---|---|---|
| PostHog telemetry | Events to `us.i.posthog.com` (worker start with DB counts, searches, hook failures, installs, ...); error capture | **On** (opt-out) | `src/services/telemetry/*`, `common.ts:21` | **Drop.** No telemetry code at all. |
| Telemetry backfill, setup funnel | History rollups and funnel events to PostHog | Follows consent | `src/services/telemetry/backfill.ts`, `docs/setup-funnel-analytics.md` | **Drop.** |
| cmem.ai inference gateway ("CMEM credit") | Paid hosted observer; 402 `allowance_exhausted` falls back to the Anthropic plan | Interactive installer default | `src/shared/cmem-gateway.ts`, `cmem-cap-probe.ts` | **Drop.** |
| Installer OAuth pairing, email waitlist, trial countdown | Sends a usage summary or email to cmem.ai | Opt-in | `src/npx-cli/commands/install.ts:1995-2630` | **Drop.** |
| Cloud Sync | Pushes every row to `sync.cmem.ai`; realtime via Supabase | Off | `src/services/sync/*` | **Drop.** A self-hosted shared server (Docker) covers "one memory for several machines". |
| TeamBrain, cloud work view, cloud media | cmem.ai team and cloud features | Off | `TeamBrainRoutes.ts`, `src/services/media/cloud.ts` | **Drop.** |
| Auto-update | Reads `promoted-release.json` from GitHub, runs `npx claude-mem update` | **On** | `src/services/auto-update/*` | **Drop.** Updates are the user's choice (`cargo install`, release binary, image tag). |
| Chroma via `uvx` | Downloads Python packages and an ONNX model on first use | **On** | `src/services/sync/ChromaMcpManager.ts:131-194` | **Change**: in-process vectors; the model is fetched only by `cmr models fetch`. |
| Bun and uv bootstrap | Installer downloads them | At install | `src/npx-cli/install/setup-runtime.ts` | **Drop** (one binary). |
| tree-sitter CLI download | For smart_* tools and the read gate | On demand | `src/services/smart-file-read/` | **Drop**. |
| Default observer | Claude Agent SDK on the user's login, or API keys | Required | `src/services/worker/ClaudeProvider.ts` | **Change**: default chain `claude -p` then `none` (owner decision 8.2); local endpoints by choice; `none` always works. |
| GitHub stars in the viewer | Browser call to `api.github.com` | On | `useGitHubStars.ts` | **Drop.** |
| Telegram, Notion, Photon | Outbound notifications and a paid iMessage line | Opt-in | `TelegramNotifier.ts`, `NotionExporter.ts`, `src/integrations/imessage-observer/` | **Drop.** |
| Licence keys | None found | | | Nothing to drop. |

### 3.15 Other features

| Feature | Source | Decision |
|---|---|---|
| Work state (`work_state_*` tools, "still open" list) | `src/services/sqlite/work-state.ts`, `WorkStateRenderer.ts` | **Drop.** Agents have their own todo tools. |
| Deliverables, advisor-call capture | `src/cli/deliverables-capture.ts`, `advisor_calls` | **Drop.** |
| Media capture (screenshots to WebP, cloud upload) | `src/services/media/` | **Drop.** Images are replaced by a marker, as in the observer prompt. |
| Reinforcement ranking | `src/services/reinforcement/` | **Keep** (4.11). |
| Near-duplicate review (IDF cosine) | `src/services/dedup/` | **Drop** for now; exact dedup kept. |
| Mods: auto-clear, session-start card | `src/mods/` | **Drop.** |
| Claude auto-memory ingest | `src/services/memory/` | **Drop.** |
| Chat history import (ChatGPT, Claude, Codex exports via Ollama) | `src/services/history-import/` | **Drop** for now; the claude-mem importer is the migration path. |
| Prompt import scan | `src/services/prompt-import/` | **Drop.** |
| Backup and restore (local SQLite snapshots) | `src/services/backup/` | **Keep** as `cmr backup` (SQLite online backup API). |
| Postgres "server runtime" with BullMQ, better-auth, pgvector | `src/server/`, `src/storage/postgres/`, `docs/server.md` | **Drop.** The same binary in Docker, with SQLite and a token, is the shared server. |
| Project merge (worktree joins repo) | `POST /api/projects/merge`, `project-read-keys.ts` | **Keep** (`merged_into_project`). |
| Project naming (path, git remote, environments, worktrees) | `src/utils/project-name.ts` | **Keep** path-based naming with worktree handling; git-remote naming as an option. |
| npx CLI (`install`, `start`, `stop`, `status`, `doctor`, `search`, `backup`, ...) | `src/npx-cli/index.ts:220-500` | **Keep** the useful subset as `cmr` subcommands (4.7). |

### 3.16 Licensing

claude-mem is Apache-2.0, "Copyright 2026 Alex Newman" (`LICENSE`, `NOTICE`).
`docs/license.md` and `docs/ip-boundary.md` reserve hosted cloud, team sync and
enterprise features outside the public code; the rewrite does not implement
any of them. Some bundled pieces are MIT (pi-mem, TypeBox, JSON5); the rewrite
does not copy them. The rewrite is Apache-2.0 with a `NOTICE` that credits
claude-mem. Prompt text and mode JSON taken from claude-mem are covered by
that notice.

## 4. Rust design

### 4.1 Crates

A Cargo workspace. Crates are internal and prefixed `cmr-`; the one binary
is `cmr`.

| Crate | Purpose | Step |
|---|---|---|
| `cmr-storage` | SQLite schema, migrations, FTS5, typed access, queue, embeddings table, import map | 1 (done) |
| `cmr-core` | Config, data directory, project naming, tag stripping and redaction, event and payload types, modes, prompt building and XML parsing | 2 |
| `cmr-providers` | `Compressor` trait; `openai-compatible`, `claude-cli`, `none` | 2 |
| `cmr-worker` | Queue runner, HTTP API (axum on tokio), context builder, lock and lifecycle | 2 |
| `cmr-hooks` | Hook adapters (`claude-code`, `raw`), hook handlers, output envelopes | 2 |
| `cmr-search` | Keyword, vector and hybrid search; `Embedder` trait; ONNX embedder (feature `onnx`) | 3 (done) |
| `cmr-mcp` | MCP server over stdio | 3 (done) |
| `cmr-import` | claude-mem database importer | 4 |
| `cmr-viewer` | Embedded HTML viewer and SSE | 4 |
| `cmr` | The binary: `clap` CLI tying it together | 2 to 4 |

Dependencies agreed: Rust stable, tokio, axum, rusqlite (bundled, FTS5),
`rmcp` (official MCP SDK) or a small stdio JSON-RPC, clap. No `unsafe` code
(`unsafe_code = "forbid"` in the workspace).

### 4.2 Main types

Storage (exists, `crates/cmr-storage/src/model.rs`, `queue.rs`):
`Session`, `Observation`, `Summary`, `UserPrompt`, `ToolEvent`, `WorkItem`,
`Embedding`, `ProjectScope`, `DocKind`, `FtsQuery`, `RetryPolicy`.
`Store` owns the connection; `Db` is the view with every operation, usable
inside a transaction.

Core (step 2):

```rust
/// One normalized hook event, whatever agent sent it.
enum HookEvent {
    SessionStart { session: SessionRef, source: StartSource },
    UserPrompt { session: SessionRef, prompt: String },
    ToolUse { session: SessionRef, tool_use_id: Option<String>, tool_name: String,
              input: serde_json::Value, response: serde_json::Value, failed: bool,
              agent: Option<AgentRef> },
    FileContext { session: SessionRef, paths: Vec<PathBuf> },
    Stop { session: SessionRef, last_assistant_message: Option<String> },
    SubagentStop { session: SessionRef, agent: AgentRef },
    SessionEnd { session: SessionRef },
}
struct SessionRef { platform: String, content_session_id: String, cwd: PathBuf }

/// What a hook prints. Always exit code 0.
struct HookOutput { additional_context: Option<String>, system_message: Option<String>,
                    event_name: &'static str }

/// The parsed model output, same fields as claude-mem.
struct ParsedObservation { obs_type, title, subtitle, facts, narrative, concepts,
                           files_read, files_modified }
struct ParsedSummary { request, investigated, learned, completed, next_steps, notes, skipped }
```

### 4.3 Data directory and config

Default data directory: `~/.cmr` (`CMR_DATA_DIR`
overrides). It is separate from `~/.claude-mem` so the two never touch each
other. Layout:

```
~/.cmr/            mode 0700
  config.toml                settings (optional; defaults apply without it)
  memory.db                  SQLite (+ -wal, -shm)
  worker.lock                advisory lock, held by the running worker
  worker.json                pid, port, version, start time
  token                      API token, mode 0600
  logs/worker.log            rotated at 5 MB, one old file kept (4.10)
  modes/                     user modes (code is built in)
  models/<name>/             embedding model, only after `models fetch`
  backups/                   `backup` output
```

`config.toml` (every key optional; values shown are the defaults):

```toml
[capture]
skip_tools = ["ListMcpResourcesTool", "SlashCommand", "Skill", "TodoWrite", "AskUserQuestion"]  # CLAUDE_MEM_SKIP_TOOLS
skip_subagents = false              # CLAUDE_MEM_SKIP_SUBAGENT_OBSERVATIONS
excluded_projects = []              # CLAUDE_MEM_EXCLUDED_PROJECTS (globs)
raw_tool_events = false             # store redacted raw tool input/output (tool_events)
mode = "code"                       # CLAUDE_MEM_MODE

[privacy]
redact = true                       # CLAUDE_MEM_REDACT_ENABLED (default changed: on)
disabled_patterns = []              # CLAUDE_MEM_REDACT_DISABLED_BUILTINS
custom_patterns = []                # CLAUDE_MEM_REDACT_CUSTOM_PATTERNS: [{name, regex}] (Rust regex syntax)

[provider]
chain = ["claude", "none"]          # tried in order (owner decision 8.2)
timeout_secs = 180                  # CLAUDE_MEM_LLM_TIMEOUT_MS
on_quota = "pause"                  # or "discard"
pause_minutes = 30

[provider.ollama]                   # any name; kind decides the code
kind = "openai-compatible"
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5-coder:7b"
api_key_env = ""                    # name of an env var, never the key itself

[provider.claude]
kind = "claude-cli"
command = "claude"
model = "haiku"

[queue]
max_attempts = 3
max_age_hours = 24
concurrency = 2                     # CLAUDE_MEM_MAX_CONCURRENT_AGENTS
max_pending = 5000                  # hooks drop new events past this
lease_secs = 300

[context]
observations = 50                   # CLAUDE_MEM_CONTEXT_OBSERVATIONS
full_count = 0                      # CLAUDE_MEM_CONTEXT_FULL_COUNT
full_field = "narrative"            # CLAUDE_MEM_CONTEXT_FULL_FIELD
sessions = 10                       # CLAUDE_MEM_CONTEXT_SESSION_COUNT
show_last_summary = true            # CLAUDE_MEM_CONTEXT_SHOW_LAST_SUMMARY
max_chars = 10000                   # claude-mem CONTEXT_OUTPUT_LIMIT
file_context = true                 # PreToolUse file timeline
semantic_inject = false             # CLAUDE_MEM_SEMANTIC_INJECT (step 3)
reinforce_alpha = 0.0               # CLAUDE_MEM_REINFORCE_ALPHA; 0 = off (4.11)
reinforce_on_fetch = true           # get_observations re-confirms (4.11)
banner = true                       # one-line systemMessage at session start

[search]
embedder = "auto"                   # "auto" (use the model if fetched), "off"
model = "all-MiniLM-L6-v2"
recency_days = 90                   # CLAUDE_MEM_SEARCH_RECENCY_DAYS

[worker]
bind = "127.0.0.1"                  # CLAUDE_MEM_WORKER_HOST
port = 0                            # 0 = any free port
idle_exit_secs = 600                # CLAUDE_MEM_IDLE_EXIT_SEC (default changed); 0 = never
autostart = true                    # a hook starts the worker when it queued work
url = ""                            # set to use a remote worker (Docker server, step 4)
token_env = ""                      # env variable with the token; required for a non-loopback bind
```

### 4.4 Provider traits

```rust
#[async_trait]
pub trait Compressor: Send + Sync {
    /// Name for logs and the `generated_by` column, e.g. "ollama:qwen2.5-coder:7b".
    fn id(&self) -> String;
    async fn observe(&self, job: &ObservationJob) -> Result<Vec<ParsedObservation>, ProviderError>;
    async fn summarize(&self, job: &SummaryJob) -> Result<Option<ParsedSummary>, ProviderError>;
}

pub enum ProviderError {
    Unavailable(String),          // connection refused, binary missing: try next in chain
    RateLimited { retry_after: Option<Duration> },
    Quota(String),                // pause or discard (config)
    Auth(String),                 // pause; tell the user once
    BadOutput(String),            // retry once, then next in chain
    Timeout,
    Other(String),
}
```

- **`openai-compatible`**: `POST {base_url}/chat/completions` with the system
  prompt (mode text) and the item. Works with Ollama, llama.cpp `llama-server`,
  LM Studio and vLLM. No key unless `api_key_env` names one.
- **`claude-cli`**: runs `claude -p --output-format json --model <m>` with the
  prompt on stdin, no tools and no MCP servers, in a fresh temporary
  working directory with a random name and mode 0700, removed when the run
  ends (success, failure or timeout), with `CMR_INTERNAL=1` set. A worker
  killed during a run can leave one empty directory behind. "No tools" is enforced in layers,
  as claude-mem does in `src/sdk/hardened-options.ts`, because the prompt
  carries tool output of the observed session and may hold a prompt
  injection: `--tools=` (no built-in tools), `--disallowedTools=` with
  claude-mem's deny list, `--permission-mode=dontAsk`,
  `--setting-sources=` (none of the user's settings, so their allow rules,
  default mode, hooks and MCP servers do not apply), `--strict-mcp-config`,
  `--disable-slash-commands`, `--no-session-persistence` and
  `--max-turns=1`. Each is one token and comes after `extra_args`.
  `extra_args` is an allow list, not a block list: only
  `--fallback-model`, `--effort` and `--append-system-prompt`, each with
  one value that does not start with `-`, are accepted. Anything else is
  refused and the child is never started: `--` (it would turn every
  lockdown flag after it into a prompt operand), flags that add tools or
  connections without naming a locked flag (`--chrome`, `--ide`,
  `--worktree`, `--remote-control` and so on), and every flag a later CLI
  version adds. A block list cannot keep up with those.
  claude-mem's `canUseTool` audit callback has no `claude -p` flag and is
  not built. Our hooks exit at once when
  they see that variable, so the observer's own session is never recorded
  (claude-mem solves the same loop with a separate observer project,
  `OBSERVER_SESSIONS_PROJECT` in `src/shared/paths.ts`). Killed on timeout.
- **`none`**: deterministic, no model. Builds one observation per tool event:
  type from the tool (`Edit`/`Write`/`MultiEdit`/`NotebookEdit` give `change`,
  `Read`/`Grep`/`Glob`/`WebFetch`/`WebSearch` give `discovery`, a failed call
  gives `bugfix` only when the next call on the same file succeeds, otherwise
  `discovery`), title from the tool and its main argument ("Edited
  src/login.rs", "Ran cargo test (failed)"), facts from the arguments and the
  first lines of the result, files from known path arguments, narrative from
  the redacted, cut input and output. Summaries: request from the turn's
  prompt, investigated from files read, completed from files changed and
  commands run, notes from the last assistant message (cut). Everything is
  searchable by keyword. Read-only noise (a `Read` of a file already read in
  the session) is skipped.

Embeddings (step 3):

```rust
pub trait Embedder: Send + Sync {
    fn model_id(&self) -> &str;     // stored in embeddings.model
    fn dim(&self) -> usize;
    fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>>;
}
```

- `OnnxEmbedder` (cargo feature `onnx`, on by default): all-MiniLM-L6-v2
  (Apache-2.0, 384 dimensions, the same model claude-mem uses through Chroma),
  run in-process with a pure-Rust ONNX runtime (`tract-onnx`) and the
  `tokenizers` crate. No system library and no download at build time. Step 3
  benchmarks it; if it is too slow, `ort` with a statically linked runtime or
  `candle` is the fallback, recorded as a decision.
- The model is downloaded only by `cmr models fetch`, from its
  original public source (`huggingface.co/sentence-transformers/all-MiniLM-L6-v2`),
  checked against a pinned SHA-256, with its licence saved next to it and
  listed in the docs.
- `FakeEmbedder` for tests: deterministic hashed bag of words, 64 dimensions.

### 4.5 Search design (step 3)

1. **Scope**: every query has a `ProjectScope` (current project and the
   projects merged into it). `All` only on request.
2. **Keyword**: FTS5 bm25 with all words required; if empty, any word; if the
   query is CJK or Thai, substring LIKE; the same steps as claude-mem.
3. **Vector**: if an embedder is loaded, embed the query and compare it with
   the scope's vectors by cosine, brute force. 100,000 observations of 384
   floats is 150 MB to scan, which is far above typical use; per-project
   scopes are much smaller. If a project grows past that, `sqlite-vec` is the
   recorded next step.
4. **Hybrid**: reciprocal rank fusion (k = 60) of the two lists, ties to the
   newer row, as in claude-mem.
5. **Missing vectors** are filled in the background by the worker
   (`observations_missing_embedding`).
6. The output formats of `search`, `timeline` and `get_observations` follow
   claude-mem's text formats (`src/services/worker/FormattingService.ts`,
   `src/shared/progressive-search.ts`), so prompts and skills written for claude-mem work.

### 4.6 Process model

```
Claude Code ──hook──▶ cmr hook claude-code <event>   (short-lived)
                        │ strips tags, redacts
                        │ SessionStart / PreToolUse: reads SQLite, prints context
                        │ UserPromptSubmit: session + prompt rows
                        │ PostToolUse / Stop: INSERT into pending_work
                        ▼
                     memory.db (WAL) ◀───── cmr mcp (stdio, per Claude session)
                        ▲
                        │ claim / complete
                     cmr worker (background, one per data dir)
                        │ provider chain: openai-compatible │ claude-cli │ none
                        │ embeddings, HTTP API, viewer, SSE
```

- **Hooks reach the database directly.** A hook is the same binary. It opens
  the SQLite file (WAL, 5 s busy timeout), writes, and exits. Context at
  SessionStart is computed in the hook, so a session starts with memory even
  when no worker runs. Target: under 30 ms per hook on a warm cache.
- **The worker is needed only for compression, embeddings and the viewer.**
  After queuing work, a hook checks `worker.lock`. If no worker holds it, the
  hook starts `cmr worker` detached (own process group via the safe
  `CommandExt::process_group(0)`, stdio to the log file) and returns without
  waiting. If one runs, it sends `POST /api/v1/nudge` with a 200 ms timeout.
- **One worker per data directory.** The worker takes an exclusive advisory
  lock on `worker.lock` at start. A second worker fails to lock and exits 0.
  The OS drops the lock when the process dies, whatever the cause.
- **Start-up**: lock, open the store (migrations), `recover_queue` (all
  `processing` items go back to `pending`; items past `max_age` are marked
  failed), write `worker.json`, start the HTTP server, start N queue runners.
- **Queue runners**: `claim_next` with a lease (default 5 minutes, renewed
  while the provider works). On success, one transaction stores the
  observations, links the tool event and calls `complete_work`. On error,
  `fail_work` (backoff) or `release_work` (provider paused).
- **Stop**: SIGTERM or SIGINT, `POST /api/admin/shutdown`, or idle exit.
  Runners stop taking work, in-flight provider calls get 10 s, then their
  items are released. A `claude -p` child is in the worker's process group
  and is killed with it.
- **Crash**: nothing is lost. Items in `processing` come back at the next
  start (or when their lease runs out, if a second process looks). A result
  is stored in the same transaction as the item's removal, so it is stored
  once.
- **Remote (Docker) mode**: when `worker.url` is set, hooks send events with
  `POST {url}/api/v1/events` and fetch context with `GET {url}/api/context/inject`,
  with the token. The server binds `0.0.0.0` only with a token configured.
- **MCP**: `cmr mcp` is started by Claude Code over stdio. It
  reads the database directly. `save_memory` writes directly. Query
  embedding loads the model lazily in the MCP process if it is present.

### 4.7 CLI (`cmr`)

```
hook <agent> <event>          hook entry point (stdin JSON, stdout JSON, exit 0)
worker [--foreground]         run the worker; `worker stop`, `worker status`
mcp                           MCP server on stdio
search <query> [--project]    keyword/hybrid search from the terminal
context [--project]           print what SessionStart would inject
queue [stats|list|retry|clear]
config [show|path|init]
models fetch [<name>]         download the embedding model (explicit, only here)
import claude-mem [<db>]      import a claude-mem database (read-only on the source)
backup [<file>]
install claude-code [--print] write or print the Claude Code plugin files
doctor                        check data dir, database, worker, provider reachability
```

### 4.8 Step 2 as built

Step 2 follows 4.1 to 4.7. Where it departs, or settles a detail the plan
left open, it is listed here with the reason.

Crates: `cmr-core`, `cmr-providers`, `cmr-hooks`, `cmr-worker` and the
binary crate `cmr` (owner decision 8.1). The worker crate depends on the
hooks crate, so `POST /api/v1/events` runs exactly the hook handler.

Hooks:

- Event names: Claude Code's (`SessionStart`, `UserPromptSubmit`,
  `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `Stop`, `SubagentStop`,
  `SessionEnd`) and claude-mem's handler names (`context`, `session-init`,
  `file-context`, `observation`, `summarize`, `subagent-stop`,
  `session-end`) are both accepted.
- Output: the same JSON as claude-mem's Claude Code adapter (3.1). Stdin
  that is not a JSON object, an unknown event or agent, a disabled hook, a
  config error or a panic all give the no-op output and exit 0. A watchdog
  prints the no-op output and exits after 10 s, so a locked database can
  never hold Claude Code.
- Env switches: `CMR_DISABLE_HOOKS`, `CMR_DISABLE_OBSERVATION`,
  `CMR_DISABLE_FILE_CONTEXT`, `CMR_DISABLE_SUMMARY`, and `CMR_INTERNAL`
  (set for our own `claude -p` runs).
- SessionStart: `source = resume` gets no context, like claude-mem. The
  banner is one line (`cmr: N memories for <project> loaded`).
- PostToolUse stores tool input and output after tag stripping, redaction
  and image stripping. **Change**: images are stripped before storage, not
  only in the prompt (they are useless to every later step and large), and
  a field over 32,000 characters of JSON is stored cut (head and tail,
  claude-mem's elision marker). Prompts still cut at 16,000.
- The queue bound: a hook drops a new event when `queue.max_pending`
  (5,000) items are open, and logs it. Nothing already queued is dropped.
- Stop takes `last_assistant_message`, else the last assistant text in the
  transcript (last 4 MB read). Subagent Stops are ignored, as in claude-mem.
- SessionEnd marks the session completed and queues a final summary only
  when the session has work and no summary or queued summary yet.
- SubagentStop stores a marker in `kv` (last subagent of the session).
- PreToolUse: claude-mem's ranking and limits; the `smart_outline` hint is
  left out (that tool is dropped, 3.9). Dedup per session and file in `kv`.
- Remote mode (`worker.url`): not wired into the hooks yet; it belongs with
  the Docker server in step 4. The worker's `POST /api/v1/events` and
  `GET /api/context/inject` routes it will use exist and are tested.
- Hooks write to `logs/hooks.log`; nothing goes to stderr, which Claude Code
  would show.

Project naming: `.git` and the marker files are found by walking up the
directory tree on disk instead of running `git rev-parse` (a hook stays a
few milliseconds). Linked worktrees get claude-mem's `<parent>/<worktree>`
key and also read the parent's memory; submodules get
`<superproject>/<path>`. Git-remote naming and named environments are not
built; they can come later as options.

Privacy:

- Rust's `regex` has no look-around. Each claude-mem pattern that uses a
  look-behind matches its key or prefix too and replaces only the secret
  part, so the marker and the result are the same. Trailing `(?!\w)` checks
  are done after the match.
- The generic patterns are on by default (claude-mem: opt-in). To keep
  false positives low they only match config-shaped text: `*_TOKEN`,
  `*_SECRET`, `*_PASSWORD`, `*_API_KEY` and similar keys in `KEY=value`,
  `KEY: value` and JSON forms; bare `token`, `secret`, `api_key` only as a
  quoted JSON key or an env-style assignment with no spaces; CLI flags like
  `--api-key`; `Authorization: Bearer` and `Basic`. The value needs 8
  characters and a letter. Code such as `let token = get_token();` is left
  alone (tested).
- In JSON payloads a string value whose key names a secret
  (`{"DB_PASSWORD": "..."}`) is replaced whole.

Prompts: claude-mem's text and skeleton, per item. The user message also
carries an `<already_recorded>` list of the session's last 20 observation
titles, so a stateless call can still skip what the session already
recorded (claude-mem relies on the conversation for this). Summaries also
get the session's observation titles (3.5).

Providers and the chain:

- Default chain `["claude", "none"]` (8.2). A `claude-cli` provider whose
  command is not on `PATH` is left out with a note shown by
  `cmr worker status` and `cmr doctor`. If nothing usable is left, the
  chain is `none`.
- `claude -p` runs with `--output-format json --model <m>`, then
  `extra_args`, then the lockdown flags of 4.4 (`observer_args` in
  `crates/cmr-providers/src/claude_cli.rs`, pinned by its tests and by the
  stub-script test that reads the child's argv), the prompt on stdin, in a
  temporary directory, with `CMR_INTERNAL=1`. `extra_args` outside the
  allow list of 4.4 make the provider unavailable with a message naming
  the refused entry and the allowed flags. A reply with `is_error` or a
  failed exit is classified as quota, auth or other from its text.
- `oauth_token_file` (optional, cmr's own): a file with an OAuth token
  from `claude setup-token`. The token is read for each call and passed
  to the child as `CLAUDE_CODE_OAUTH_TOKEN`, never logged or stored. A
  missing or empty file is an auth error, which pauses the provider. Why:
  the worker inherits the environment of the hook that started it, not
  the user's shell. A `claude` whose stored login is an API key with no
  credit (seen on the owner's Mac from 2026-12-08, where the shell adds
  the token in a wrapper) failed with "Credit balance is too low", and
  every item fell back to `none` for days.
- Similar memories (improvement 21): before an observation job, up to
  `observer.similar_memories` memories from other sessions of the project
  are found with the `search` tool's engine and listed in the prompt as
  `<existing_memories>` (`[N] (type) title: subtitle`). A reply of only
  `<duplicate_of id="N" />` tags reinforces those memories and links the
  tool event to them, in the transaction that completes the item. Numbers
  outside the list are ignored. A search error gives no list, never a
  failed item.
- Order of handling for one item: each provider in turn; a paused provider
  is skipped. Bad output is retried once with the schema restated (in the
  model wrapper). Unavailable, timeout, bad output and other errors move to
  the next provider. Quota and auth pause the provider for
  `pause_minutes`, a 429 for `Retry-After` (default 60 s); then the next
  provider is tried. If no provider finished and one is paused, the item is
  released until the pause ends (no attempt counted). Otherwise the item
  fails with backoff and counts an attempt. `on_quota = "discard"` marks it
  failed at once.
- An item older than `max_age_hours` is marked failed (`expired`) when it
  is claimed, not only at start-up, so a long-running worker cannot replay
  old work either.
- The `none` provider does not infer `bugfix` from a later success (4.4):
  a failed call is titled `... (failed)` with the concept
  `problem-solution`. Bash calls are `discovery`. Concepts are chosen from
  the mode so the observations pass the context filter.
- Identical observations (same session, title and narrative) are stored
  once and counted (`occurrence_count`), as in claude-mem.

Worker:

- Lock: `std::fs::File::try_lock` (Rust 1.89), no `unsafe`, no extra crate.
- Runners: `queue.concurrency` tasks. The lease is renewed every third of
  `lease_secs` while a provider works. On shutdown an item in progress is
  released and its provider future is dropped, which kills a `claude -p`
  child (`kill_on_drop`).
- A panic while an item is processed fails that item (it counts as an
  attempt, and `last_error` is `panic: ...`). The runner goes on with the
  next item. If a runner or the embedder loop still panics, the worker logs
  it and stops, so the next hook starts a fresh one. Before this, one item
  panicked every runner on 2026-12-04 (a string cut inside a character at
  byte 256). The worker kept answering, so hooks only nudged it, and about
  4,400 items expired unprocessed two days later. `cmr queue retry` puts
  such items back with a new age.
- Idle exit: `idle_exit_secs` (seconds, so tests can use 1; the design said
  minutes) with no open queue items and no nudges, events or context
  requests. Status and health calls do not keep the worker alive.
- HTTP routes: `GET /api/health` (no token), `GET /api/version`,
  `POST /api/admin/shutdown`, `POST /api/v1/nudge`, `GET /api/v1/status`,
  `POST /api/v1/events` (`{"event": ..., "payload": <hook JSON>}`, returns
  the hook output), `GET /api/context/inject?cwd=...` (text). A request
  with an `Origin` other than the worker's own loopback address gets 403.
- A non-loopback bind needs `worker.token_env` naming an env variable with
  a token of 16 or more characters; the token file is not used then.
- Logs go to `logs/worker.log` (the hook that starts the worker redirects
  its output there).

CLI built in step 2: `hook`, `worker run|start|stop|status`, `context`,
`queue stats|list|retry|clear`, `config show|path|init`, `doctor`.

Parity with claude-mem: rust-anything was not used in step 2. Recording the
original's hooks runs its real code, which has telemetry on by default and
starts its own worker; doing that safely needs rust-anything's sandbox,
which is not installed here, and the envelopes are three constants that
can be read from the source. The parity checks are hand-written golden
tests instead (`crates/cmr/tests/hooks.rs`), and the timeline format is
checked against claude-mem's renderer code in `cmr-core` tests. Search
parity in step 3 is where recordings add the most.

### 4.9 Step 3 as built

Step 3 follows 4.5 and 4.7. Departures and settled details:

Crates: `cmr-search` (keyword, vectors, fusion, formats, timeline,
back-fill, the model) and `cmr-mcp` (tools and the stdio server). The
binary gains the commands listed below.

**Keyword search** (`crates/cmr-search/src/keyword.rs`) follows
claude-mem's steps: substring match for CJK, Thai and other unsegmented
scripts; all words quoted and ANDed (bm25); if that finds nothing and the
query has 3 or more words, any word, with words in 30 % or more of the
rows dropped and at most 40 of the rarest kept (document frequency from an
`fts5vocab` table). Prompts are searched with FTS5 too (improvement 13).

**Filters** as claude-mem: project scope (merged projects included),
`obs_type`, `type` (a category, or an observation type), `concepts`,
`files` (substring of a read or changed path, `\` and `/` equal),
`dateStart`/`dateEnd` (date, ISO time or epoch ms; a date-only end means
the end of that UTC day), `orderBy`, `limit`, `offset`. **Change**: a
`concepts` or observation-type filter limits the search to observations,
and a `files` filter leaves out prompts. claude-mem silently ignored those
filters for sessions and prompts, so a filtered search could return
summaries that do not match the filter.

**Vectors.** One vector per record (observation: title, subtitle,
narrative, text and facts; summary: its six fields; prompt: its text),
L2-normalized, compared by dot product, brute force over the scope's rows.
Vectors are stored per model; switching model leaves the old vectors
unused (they can be removed with `delete_embeddings_for_model`).

**Hybrid ranking** (`engine.rs`): RRF, k = 60, of the keyword list and the
vector list, as claude-mem. Settled details and changes:

- The keyword list in hybrid mode is all-word hits followed by any-word
  hits (from 2 words), so fusion has candidates the strict AND missed.
- Vector hits below `search.min_similarity` (default 0.25) are left out.
- **Change**: observations that share a name with the query (a file, a
  code name) are lifted by the entity boost, improvement 22.
- **Change**: with the optional reranker fetched, the best 20 of each kind
  are reordered with it, improvement 23.
  claude-mem fuses Chroma's top N whatever their distance, so any weak
  neighbour gets a fusion score.
- **Change**: RRF ties go to the record with the higher vector similarity,
  then to the newer one (claude-mem: newer only). A record found only by
  meaning and a record found only by an exact word, each first in its own
  list, tie under RRF; the one closer in meaning now wins. This is what
  makes a planted semantic match rank above an unrelated keyword match
  (`crates/cmr-search/tests/ranking.rs`).
- The 90-day window (`search.recency_days`) applies to vector hits only,
  and a date filter replaces it, as in claude-mem. Keyword hits have no
  age limit.
- No query text: the filters alone, newest first (claude-mem's
  filter-only path).

**The embedding model.**

| | |
|---|---|
| Model | all-MiniLM-L6-v2, 384 dimensions, the model claude-mem uses through Chroma |
| Source | `https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2`, revision `1110a243fdf4706b3f48f1d95db1a4f5529b4d41` |
| Files | `onnx/model.onnx` (90,405,214 bytes, SHA-256 `6fd5d72f...6046452`), `vocab.txt` (231,508 bytes, SHA-256 `07eced37...08a3`); full hashes in `crates/cmr-search/src/models.rs` |
| Licence | Apache-2.0 (model card on Hugging Face). `cmr models fetch` writes `LICENSE.txt` with the source, revision and licence next to the files |
| Where | `<data>/models/all-MiniLM-L6-v2/` |
| Fetched by | `cmr models fetch` only. Download over HTTPS (rustls, no system TLS), to a `.part` file, checked against the pinned hash, then renamed. `cmr models verify` and `cmr doctor` re-check the hashes |
| Run by | tract (`tract-onnx`, pure Rust), cargo feature `onnx`, on by default. Mean pooling over the tokens, L2 normalization, one text per run (no padding) |

**Change**: the tokenizer is our own BERT WordPiece implementation
(`tokenizer.rs`, about 150 lines, reads only `vocab.txt`) instead of the
`tokenizers` crate planned in 4.4. It follows `BertTokenizer` with the
model's settings (lower case, accents stripped, CJK characters split,
punctuation split), and avoids a large dependency tree. Checked on the
real model: "A man is eating food." and "A man is eating a piece of
bread." score 0.755, the same as sentence-transformers; an unrelated
sentence scores -0.1 (`tests/onnx_model.rs`, ignored by default, runs only
against an already fetched model and never downloads). Load takes about
1 s and one text about 4 ms in a release build on an Apple M-series
laptop, so no fallback to `ort` or `candle` is needed.

`search.embedder` settles to: `auto` (default; the model when fetched,
else keyword only), `onnx` (the same, named), `off` (keyword only),
`fake` (the deterministic test embedder: hashed bag of words with a few
synonym groups; used by the end-to-end tests through the real binary,
never for real search).

**Back-fill.** The worker runs an embedding task next to the queue
runners (`crates/cmr-worker/src/embed.rs`). It loads the embedder at start
(off the async threads), then embeds every record with no vector for the
model, 32 at a time, with the database lock held only to read texts and to
store vectors. It is woken after each stored result and by nudges
(`save_memory` nudges a running worker), and wakes itself every 30 s.
The first time a model is enabled, every old record is back-filled this
way. The idle exit waits while records still need a vector. If the model
fails to embed, the task stops until the next start instead of retrying
in a loop, and `cmr worker status` shows why. **Change** from the plan
"embeddings are computed in the worker's queue": vectors are not queue
items. A vector is derived data that can always be rebuilt from the row,
so it needs no attempts, leases or failure states; "records without a
vector" is the queue.

Hooks and the MCP server never load the model to write. The MCP server
and `cmr search` load it lazily to embed a query, when it is fetched.

**MCP server** (`cmr mcp`, `crates/cmr-mcp`). A small hand-written
newline-delimited JSON-RPC loop, as 4.1 allowed instead of `rmcp`: the
server needs only `initialize`, `ping`, `tools/list` and `tools/call`
(plus empty `resources/list` and `prompts/list`), runs synchronously and
reads SQLite directly, so no worker is needed for search. Protocol
versions 2025-06-18, 2025-03-26 and 2024-11-05; an unknown version gets
the newest. Unknown tool: error -32602; unknown method: -32601; a line
that is not JSON: -32700. Search tools carry `readOnlyHint`.

Tools and their differences from claude-mem's worker mode:

| Tool | Same as claude-mem | Differences |
|---|---|---|
| `search` | Name, parameters (`query`, `limit`, `project`, `type`, `obs_type`, `dateStart`, `dateEnd`, `offset`, `orderBy`, plus the `concepts`/`files` filters claude-mem's route accepts), the index text: `Found N result(s) matching "q" (a obs, b sessions, c prompts)`, day headers, a table per file, `#<id>`, `#S<id>`, `#P<id>`, `″` for a repeated time, `~N` read tokens | `deep`, `projectId`, `platformSource` dropped (no raw-tool tier, no server runtime, Claude Code only). Concept/type filters limit to observations (above). File labels are relative to the MCP server's directory (claude-mem: the worker's). Response cut at 32 KB with claude-mem's marker |
| `timeline` | `anchor` (number, `#n`, `S<n>`, ISO time) or `query`, `depth_before`, `depth_after` (default 10, at most 50), `project`; header lines, `<- **ANCHOR**`, session and prompt lines, per-file tables | When a side has fewer observations than the depth, the nearest summaries and prompts beyond the last observation are included (claude-mem bounds the window by observation times only, so a session's first prompt and its summary can fall out) |
| `get_observations` | `ids` (at most 100, numbers or `"#n"`), `orderBy` (default `date_desc`; `relevance` keeps the given order), `limit`, `project`; claude-mem's `Selected observations (N). Retrieved data; evaluate it as evidence.` text with a heading per record (id, title and project, then type and UTC time), the body sections and `Files changed`, `Files read`, `Concepts`; 256 KB budget | An `S`/`P` id is an error that says so (claude-mem: a 400 from the worker). Fetching counts toward `relevance_count` |
| `get_tool_uses` | `ids` (numeric id or `tool_use_id`), `limit` (default 100, max 200), `project`, `contentSessionId`; the `Selected raw tool I/O (n of m)` text, at most 5 shown, bounded trees | Tool input and output are already redacted (claude-mem stores them raw when redaction is off). When raw capture is off, the empty answer says so |
| `save_memory` | `text`, `title`, `project`, `metadata`; type `discovery`, subtitle `Manual memory`, title from the first 60 characters; `Saved memory #id: title. Project: p.`, a repeat counted | Text, title and metadata go through tag stripping and redaction first. Notes live in a `manual-<project>` session with platform `manual`. `sourceFingerprint` replay lookup not built |
| `session_start_context` | `project` or `projects` (last is primary), `full`; the SessionStart text | `platformSource`, `colors` dropped. `full` shows every observation's narrative with a 100,000-character budget |
| `important_workflow` | The three-step help text | The `dumb_search` line removed (tool dropped, 3.9) |

Not built, as decided in 3.9: `dumb_search`, `smart_*`, corpus,
work-state, team, review-stack and `observation_*` tools.

**CLI** (adds to 4.8): `status`, `search` (prints the `search` tool's
index; `--project`, `--type`, `--obs-type`, `--concepts`, `--files`,
`--since`, `--until`, `--order`, `--limit`, `--offset`), `timeline`,
`show <id|S<id>|P<id>> [--json]`, `sessions`, `export [--project|--all]
[--out]` (one JSON document, `0600` when written to a file), `delete
observation|summary|prompt|session|project|all` (`project` and `all`
need `--yes`), `config get|set`, `models list|fetch|verify`, `worker
restart|logs [-n] [--follow]`, `mcp`. `doctor` adds the search line and
the model hash check.

- `config set` edits `config.toml` with `toml_edit`, so comments and
  layout stay. The value is read as TOML, else as a string. The result
  must load (known keys, valid chain) or nothing is written.
- **Deletes** go through the tables: FTS triggers remove index entries,
  embedding triggers remove vectors, foreign keys cascade a session to its
  observations, summaries, prompts, tool events and queue items, and the
  session's `kv` marks (file-context dedup, subagent marker) are removed.
  Every delete runs with `secure_delete` on, so freed pages are zeroed.
  `delete project` and `delete all` then rebuild the FTS indexes
  (`optimize`), `VACUUM` and checkpoint the WAL, so the deleted text is
  gone from the files too (tested by reading the files' bytes).
  **Improvement** over claude-mem, whose deletes leave Chroma documents
  behind unless the sync succeeds.
- `delete project` removes the project's sessions and any row stored under
  its name. Rows of other projects merged into it keep their own project
  and stay.

Parity: rust-anything was not used in step 3 either. Recording claude-mem's
search routes needs its worker running under Bun on a seeded database,
with its sandbox; neither Bun nor the sandbox is installed here, and the
formats are short and were ported from the source line by line
(`SearchManager.ts`, `FormattingService.ts`, `mcp-text-format.ts`,
`progressive-search.ts`, `timeline-formatting.ts`). The checks are
hand-written: format tests in `cmr-search`, and end-to-end MCP tests in
`crates/cmr/tests/mcp.rs` that assert claude-mem's lines. Recordings stay
possible in step 4 if Bun is available.

Tests added in step 3: ranking with the fake embedder
(`crates/cmr-search/tests/ranking.rs`: keyword with no model, any-word
fallback, CJK, the planted semantic match, both legs on top, recency
window, filters, scope, date order and paging, summaries and prompts,
back-fill and vector removal); MCP over stdio with real JSON-RPC
(`crates/cmr/tests/mcp.rs`: every tool on the shared fixture, protocol
errors and notifications, hybrid search with the worker back-filling);
CLI on a temporary data directory (`crates/cmr/tests/cli.rs`). The shared
fixture is `common::filled(embedder)`: the scripted session of step 2
through the real hooks and worker, with raw tool events on.

### 4.10 Step 4 as built

Step 4 follows 4.1, 4.6, 4.7 and section 7. Departures and settled
details:

**Crates.** `cmr-import` (the importer) and `cmr-viewer` (the page and the
JSON it reads, tested without a server) as planned. The worker serves the
viewer; the binary gains `import`, `backup`, `viewer`, `install`,
`uninstall`, `merge-project` and `worker health`.

**Viewer.** One page of plain HTML, CSS and JS (`crates/cmr-viewer/assets/`,
embedded with `include_str!`, no build step): live feed, sessions and a
session's records, one record, search, context preview, queue and provider
health, read-only settings, worker log. Record text is always set as text,
never as HTML, and a Content-Security-Policy allows only the worker's own
origin. Routes: `/` (the page), `/assets/*`, `/stream` (server-sent
events), `/api/v1/viewer/*` (JSON), and the existing `/api/v1/status`.
Settled details:

- **Login by link.** `cmr viewer` prints `http://127.0.0.1:<port>/?token=...`.
  `/?token=` checks the token, sets it as an `HttpOnly`, `SameSite=Strict`
  cookie and redirects to `/`, so the token leaves the address bar and the
  history. Every route except `/api/health` still needs the token, as a
  bearer token or as that cookie (`/` without it answers 401 with a page
  that says how to get in, and no data).
- **Browser checks change** from step 2's "Origin must be the worker's
  loopback address": an `Origin` header must equal the origin the request
  was made to (its `Host`), and on a loopback bind the `Host` must be a
  loopback name (`127.0.0.1`, `localhost`, `[::1]`), which stops DNS
  rebinding. The old rule refused the viewer of a Docker server reached at
  its LAN name.
- **The stream** checks the database once a second for new rows, so it
  shows records written by hooks in other processes as well as by the
  worker. Event names follow claude-mem's (`new_observation`,
  `new_summary`, `new_prompt`, `processing_status`). An open stream keeps
  the worker from its idle exit (3.2).
- The viewer writes one thing: retrying failed queue items. Deletes and
  settings stay in the CLI and the config file (3.3: read-only settings).
- claude-mem's REST paths for data and search (`/api/search`,
  `/api/observations`, ...) are not built: the viewer has its own routes,
  the MCP server reads SQLite, and remote clients use the two routes below.

**Remote mode** (`worker.url`, for the Docker server), finishing 4.6:

- Only `http://`. TLS in the hook would add a TLS stack to every hook
  run; the docs say to use a private network or an SSH tunnel.
- The token comes from the env variable `worker.token_env` names.
- A hook sends `{"event", "payload"}` to `POST /api/v1/events` and prints
  the server's answer. Before sending, the laptop strips tags and redacts
  the prompt, tool input and output and the last assistant message
  (the invariant "in the hook process, before anything is stored or
  sent" holds), drops excluded projects, reads the last assistant message
  from the local transcript, and adds `cmr_remote`: the project named from
  the local checkout and the sizes of local files for the PreToolUse
  timeline. The server runs the same handler and trusts these hints only
  from a caller with the token. `GET /api/context/inject` is not used by
  hooks: SessionStart through `/api/v1/events` gives the same output.
- `cmr mcp` answers `initialize` and `tools/list` itself and sends
  `tools/call` to the new `POST /api/v1/mcp` with the checkout's project;
  arguments are cleaned first. The worker loads the query embedder once,
  on first use.
- Any failure (server down, wrong token) gives the no-op envelope at once
  and a line in `logs/hooks.log`; the event is not kept, as the laptop has
  no store.
- The CLI reaches a worker on a non-loopback bind with the operator's
  token (`worker.token_env`) instead of the token file.

**Plugin and install.** The plugin template is in `crates/cmr/plugin/`
(inside the crate, so it ships with it): `.claude-plugin/plugin.json`,
`hooks/hooks.json`, `.mcp.json`, `skills/mem-search/SKILL.md` and a README.
The repository's `.claude-plugin/marketplace.json` points at it, for
Claude Code's own plugin manager (that copy calls `cmr` from PATH).

- **Change**: `cmr install --config-dir <dir> [--print]` instead of
  `install claude-code [--print]`. The config directory is a required
  argument, so nothing is ever written into a default location by
  accident (and tests can only ever name a temporary one).
- It writes the plugin with `cmr` replaced by this binary's absolute path
  (and `--data-dir` when one was given or `CMR_DATA_DIR` is set), and
  registers it as claude-mem's installer does
  (`src/npx-cli/commands/install.ts`): a marketplace directory
  (`plugins/marketplaces/cmr`, source type `directory`), a copy in
  `plugins/cache/cmr/cmr/<version>`, entries in
  `plugins/known_marketplaces.json` and `plugins/installed_plugins.json`,
  and `enabledPlugins["cmr@cmr"]` in `settings.json`. Other keys are kept;
  a JSON file that does not parse stops the install before anything is
  written. Checked once by hand with Claude Code 2.1.335 under a
  temporary HOME and config directory: `claude plugin list` shows
  `cmr@cmr` enabled, `claude plugin validate` lists the 8 hooks, the MCP
  server and the skill, and `claude mcp list` connects to the server. No
  model was called.
- Hooks: the same events as claude-mem (3.1) minus Setup and the
  separate `start` and `ensure-launcher` hooks. **Change**: the PreToolUse
  matcher is `Read` only. Our file timeline reads `file_path`, which
  `Bash`, `Grep` and `Glob` do not have, and the memory-folder inject that
  needed them is dropped (3.1). PostToolUse, Stop, SubagentStop and
  SessionEnd are `async`, as in claude-mem.
- Skills: only `mem-search`, rewritten for cmr's tools. The original's
  other 28 skills are unrelated to memory (release, standup, slides, ...)
  or use dropped features (knowledge agents, cloud sync).
- `cmr uninstall --config-dir <dir>` removes only what install wrote and
  keeps memory. `--purge` also stops the worker and deletes the data
  directory, and only one that looks like cmr's (it holds `memory.db`,
  `config.toml`, `token` or `worker.lock`).

**Importer** (`crates/cmr-import`), following `import_map.rs`:

- **Change**: the path is required (`cmr import claude-mem <dir or .db>`);
  it never defaults to `~/.claude-mem`.
- Read-only: a rollback-journal database is opened read-only; a WAL
  database (claude-mem's normal mode) is copied with its `-wal` file to a
  temporary directory, because SQLite creates `-wal` and `-shm` next to a
  WAL database even for a read-only reader. Tested by hashing the source
  directory before and after. The temporary directory is new, with a
  random name and mode 0700 (as the observer's working directory), and is
  removed on success and on failure: the copy holds the unredacted
  claude-mem database, so other local users must not read it, and a
  directory someone else made first must never be used. **Change (step 5)**: two plain file copies
  can tear while claude-mem still writes (a checkpoint rewrites pages of
  the main file), so the pair is copied again until neither file changed
  during the copy (5 tries, then a clear error asking to stop claude-mem's
  worker), and the copy must pass `PRAGMA quick_check`. A torn WAL tail is
  harmless: SQLite drops frames after the last whole commit. SQLite's
  backup API was not used because it needs a connection on the source,
  which creates `-shm` next to it.
- One `BEGIN IMMEDIATE` transaction (or none with `--dry-run`). Immediate
  (step 5) so a running worker cannot write between the import's first
  read and first write, which would fail a deferred transaction with
  `SQLITE_BUSY_SNAPSHOT`; the worker waits on the busy timeout instead. Natural keys make it safe
  to run twice: sessions on (platform, content session id), observations
  on (session, content hash), summaries on (session, time, turn),
  prompts on their source row (`source_key`, `claude-mem:<table>:<id>`)
  or, only for a row with no source key (cmr's own capture, or an import
  made before migration 2), the same turn with the same text, tool uses on (session,
  tool_use_id), legacy rows on (table, primary key).
- **Change (step 5)**: prompts were keyed on (session, turn), but
  claude-mem allows two prompts with the same turn number (its only
  unique index is (session_db_id, native_prompt_id)), so the second was
  dropped as "already here". Migration 2 rebuilds `user_prompts` with a
  `source_key` column: the one-prompt-per-turn rule now holds only for
  prompts cmr captured itself (`source_key IS NULL`), and imported rows
  are unique per (session, source key). Ids, the FTS index and vectors
  are kept. The turn-and-text fallback never matches a row that has a
  different source key: two claude-mem prompts with the same turn and
  the same text ("continue" twice) are two rows.
- **Change (step 5)**: a row with no source key absorbs at most one
  source row. The first claude-mem prompt that matches it by turn and
  text is recorded in the row's `extra` as `claude_mem_source_key`; later
  runs match that source row by this key, and no other source row matches
  the row by text again. Before, every claude-mem prompt with that turn
  and text matched the same row, so with "continue" captured once by cmr
  and twice in claude-mem the second claude-mem prompt was dropped as
  "already here". The key goes in `extra`, not in `source_key`, so the
  row stays under the one-prompt-per-turn rule that cmr's own capture
  (`insert_prompt`, an upsert on (session, turn) for rows without a
  source key) relies on.
- A session cmr already captured (same Claude Code session id) is joined:
  claude-mem's rows go under cmr's memory session id. A claude-mem session
  with no memory session id gets `cm-<platform>-<content id>`. An
  observation whose session row is missing gets a placeholder session
  (platform `claude-mem-import`), so nothing is lost.
- **Change (step 5)**: imported text is cleaned like hooked text. Every
  content text value goes through the `[privacy]` tag stripping and secret
  redaction of 3.12 before it is written: observations, summaries,
  prompts, tool input and output, unmapped columns and legacy rows' free
  text. Keys and identifiers are left as they are, as the hooks leave
  them (they clean only the prompt, tool input and output and the last
  message): `id`, `*_id`, `*_epoch`, hashes, project, platform, status,
  type, kind, tool name, cwd, model names, timestamps and revisions
  (`is_identifier_column`). Otherwise a custom pattern that matches a
  project name put the session under `<redacted .../>`, out of reach of
  that project's context and search, and one that matched the platform
  changed the session's natural key, so a second run failed. A column the
  list does not know counts as content and is cleaned. JSON
  text is cleaned value by value (so `{"db_password": ...}` is caught too).
  claude-mem redacts nothing by default, so without this a token in its
  database reached ours. A prompt that was entirely `<private>` becomes a
  private turn with no text. The import prints how many values were
  changed. Identifiers are untouched, so a second run still matches.
- **Change (step 5)**: a re-import repairs what the earlier build did to
  identifiers. A store it imported with a custom pattern that matched a
  platform or project holds `<redacted type='...'/>` there. Looked up by
  (platform, content session id) such a session was not found, so the
  import inserted it again and failed on the unique memory session id; with
  only the project redacted the run succeeded but the records stayed under
  the redacted project. Now a session not found by its natural key is also
  looked up by its memory session id (a key, never redacted), or by its
  content session id when its stored platform holds a redaction marker.
  For every row the import finds already present (sessions, placeholder
  sessions, observations, summaries, tool events), an identifier column
  whose stored value holds a redaction marker is set to the source's value
  (`repair_identifiers`), unless the source value holds a marker itself.
  Nothing is duplicated. The import prints how many rows it repaired. A
  value without a marker is never changed, so a store without such rows
  behaves as before, and a session cmr captured itself keeps its own
  project and platform.
- Unmapped columns go to `extra` as JSON with `"source": "claude-mem"` and
  the source row's id as `claude_mem_id`. `observation_files` is rebuilt
  from the file lists; FTS follows through the triggers and is checked
  with an integrity check at the end. Nothing is queued: imported records
  are already compressed. The worker adds vectors later.
- Settings: claude-mem's `settings.json`, if present, is read and the keys
  with a cmr equivalent that differ from cmr's defaults are printed as
  `cmr config set` commands. Nothing is written to `config.toml`.
- The fixture is built by claude-mem's own `SessionStore` and
  `SessionSearch` under a temporary HOME, with Bun
  (`scripts/fixtures/make-claude-mem-fixture.sh`), and committed as a
  `sqlite3 .dump` (`crates/cmr-import/tests/fixtures/`), so the tests need
  no Bun.

**Other commands.** `backup [<file>]` uses `VACUUM INTO` (a consistent,
compacted copy while others read and write), mode 0600, never overwrites.
`merge-project FROM INTO` exposes the existing project merge (3.15).
`worker health` exits 1 when `/api/health` does not answer, for the
container health check.

**Docker.** A two-stage build: `rust:1-alpine` builds a static musl
binary; the image is `scratch` with that binary, LICENSE and NOTICE, user
65532, `/data` as a volume, configuration by `ENV` (`CMR_WORKER_BIND=0.0.0.0`,
port 37777, no idle exit, no autostart, `CMR_WORKER_TOKEN_ENV=CMR_TOKEN`).
With no token it refuses to start (step 2 rule). `docker-compose.yml`
publishes the port on `${CMR_BIND:-127.0.0.1}` only (step 5: it was
`37777:37777`, every host interface, against the file's own advice); the
README says how to use an SSH tunnel or set `CMR_BIND` to a private
address (Tailscale, WireGuard, LAN). It adds a read-only root file system, a `/tmp` tmpfs, all capabilities dropped and
a commented Ollama service. The same configuration is tested without
Docker in `crates/cmr/tests/remote.rs`. Docker was not running on the
machine where step 4 was built, so `docker build` was not run here; CI
builds the image and checks that it refuses to start without a token and
answers with one.

**CI** (`.github/workflows/ci.yml`): fmt, clippy and tests (the
end-to-end test included) on Linux and macOS; `cargo check` on the minimum
Rust version; the Docker build. Parity replays are not in CI because no
recordings were made (below). **Release** (`release.yml`): on a `v*` tag,
binaries for Linux x86_64 and aarch64 (static, musl) and macOS aarch64 and
x86_64, as tarballs with SHA-256 files, attached to a draft GitHub release.

**Rust version.** `rust-version` is 1.95, not 1.89: the locked tract
crates need it (through `parking_lot` 0.13). Our own code needs 1.89.

**Release profile**: `strip`, fat LTO, one codegen unit. Panics stay
`unwind`, because hooks catch them and still print an envelope.

**End to end.** `crates/cmr/tests/e2e.rs`, run by `cargo test` and by
`scripts/e2e.sh`. It is a Rust test, not a shell script, so it needs only
the Rust toolchain (it speaks HTTP and JSON-RPC itself). It installs into a
temporary config directory and runs the scripted session by executing the
installed hook commands through `/bin/sh -c`, as Claude Code does, then
searches through the installed MCP server and the CLI, opens the viewer's
API through the link `cmr viewer` prints, imports the claude-mem fixture
twice, uninstalls, purges, and checks that no worker process, no file in
HOME other than Claude Code's own three JSON files (with no mention of
cmr), no entry at all in the temporary directory its child processes
use (their own `TMPDIR`, compared before and after; step 5, it used to
look only at `cmr*` names), no new `cmr*` entry in the shared system
temporary directory and no change to the real `~/.cmr` is left. It uses no config file, so it also checks that
the default chain falls back to `none` when `claude` is not on PATH.

The e2e test uses the `none` provider only; the stub OpenAI-compatible
server path of section 6 is covered by `crates/cmr/tests/session.rs`.

**Corrections to the plan.** Logs rotate at 5 MB with one old file kept
(4.3 said three files). `hooks.log` rotated this way since step 2;
`worker.log` was never rotated, and now is each time a worker starts
(the worker writes it through stdout and stderr, and exits when idle). A
container worker logs to the container's output instead.

**Measurements** (README, "Measurements"; `scripts/measure.sh`, release
build, Apple M-series): binary 24.0 MiB; worker idle 14.8 MiB resident with 200 observations and no model; hooks 5.0 ms (PreToolUse) to 10.2 ms (PostToolUse) per call, whole process, mean of 100. Both targets of improvement 14 (30 MB, 30 ms) are met.

**Against claude-mem** (README, "Against claude-mem"; `scripts/bench/run.sh`).
Both run in one Docker container with `--network none`, which is the
sandbox that running claude-mem's worker needed: telemetry, auto-update and
model calls cannot leave it. Mean of 3 runs: worker idle 8.2 MiB against
161.0 MiB, worker start 0.11 s against 1.9 s, hooks 1.5 to 9.5 ms against
76 to 81 ms, install 24.4 MiB against 696.6 MiB. claude-mem is measured at
its best (telemetry, auto-update and Chroma off; seeded with the same 200
observations, since it stores none without a model). The cmr binary is the
published image: building it inside Docker Desktop's default 2 GB VM runs
out of memory.

**Parity.** rust-anything was not used in step 4 either. Bun is installed
on this machine and was used to build the importer's fixture with
claude-mem's own storage code, which runs no worker. Recording hooks and
the worker still needs rust-anything's sandbox to keep claude-mem's
telemetry and worker from running, and it is not available here.

### 4.11 ACT-R reinforcement ranking

Added 2026-12-14 at the owner's request; dropped in step 1 (3.8). A port of
claude-mem's `src/services/reinforcement/` (`strength.ts`, `rank.ts`,
`persist.ts`) in `crates/cmr-storage/src/reinforce.rs`.

**What it does.** SessionStart has no query, so it shows the N newest
observations. With `context.reinforce_alpha` above 0 it takes a pool of the
5N newest (at most 500), always keeps the newest quarter (at least 1), and
fills the other slots by ACT-R base-level activation:

```text
score = ln(1 + age_created^-0.5 + alpha * sum(age_day^-0.5))
```

Ages are whole days, at least 1. The sum runs over the days the row was
re-confirmed (the creation day is skipped). Ties go to the newer row, then
to the earlier pool position. The result is returned newest first. With
alpha 0 nothing changes: the pool is exactly N.

**Storage.** Migration 3 adds `reinforcement_dates` (JSON list of UTC
`YYYY-MM-DD`, at most 10, oldest dropped first) and `last_reinforced`, the
same columns as claude-mem. A new row is seeded with its creation day, as
there. Rows from before migration 3 keep NULL, which ranks the same. The
importer copies both columns from a claude-mem database.

**What re-confirms a row.**

| Event | claude-mem | cmr |
|---|---|---|
| Exact duplicate write (same session, title and narrative) | Yes | Yes (`insert_observation`'s conflict path) |
| Tier-0 cross-session duplicate title | Yes, only with `CLAUDE_MEM_DEDUP_ENABLED=true` (off by default) | No: near-duplicate dedup is dropped (3.7). With the `none` provider many titles repeat ("Ran cargo test") and would all be reinforced |
| `get_observations` fetch by Claude | No | **Yes**, `context.reinforce_on_fetch` (default true). Asking for an observation's details is a use of it, which is what ACT-R counts. Search hits and rows shown in context do not count: context rows would reinforce themselves |

Same-day repeats change nothing. `relevance_count` is not used for ranking:
it also counts rows shown in context, so it would feed back into itself.

**Parity.** `scripts/compare-reinforce/run.sh` runs claude-mem v17.2.0 in a
container with `--network none`. Its own `SessionStore` writes 91 days of
observations with dedup on, 20 durable facts seen again on 0 to 14 later
days through its real write path. Its real selection (`queryObservationsMulti`)
picks rows for alpha 0, 0.5, 1 and 2 and windows of 50 and 20. cmr imports that
database and `cmr context` picks the same rows in all 8 cases (with alpha 1
and N = 50, 19 durable facts climb into the window). Rows written at the same
instant may be listed in either order by the two timelines. claude-mem's
scores and rankings are kept as the fixture of
`crates/cmr-storage/tests/reinforce_parity.rs`: every score matches to
1e-12 and every ranking in exact order.

**Cost.** `scripts/bench/run.sh` with `CMR_BIN` (a local Linux build) adds
a SessionStart run with alpha 1 in both tools. Both `main` and this change
were built the same way (thin LTO: fat LTO does not fit in the 2 GB Docker
Desktop VM), mean of 3 runs, 2026-12-14:

| What | cmr before | cmr after | claude-mem |
|---|---|---|---|
| SessionStart hook | 2.3 ms | 2.5 ms | 70.6 ms |
| SessionStart hook, alpha 1 | | 2.2 ms | 73.5 ms |
| Worker memory, idle | 9.1 MiB | 9.2 MiB | 159 MiB |

The differences in cmr are within run-to-run noise. With 200 observations
the pool is the whole project, so this is the most ranking work the
benchmark can ask for.

## 5. Improvements over claude-mem

Each one is a stated change in behaviour.

| # | Improvement | Reason |
|---|---|---|
| 1 | No telemetry, no auto-update, no hosted gateway, no cloud sync, no promotions | Goal 1. claude-mem sends telemetry by default (`src/services/telemetry/consent.ts:46-60`) and auto-updates by default (`SettingsDefaultsManager.ts:919`). |
| 2 | Works with no LLM (`none` provider, the fallback of the default chain) | Goal 1: nothing to pay for or set up. claude-mem needs a provider (`src/services/worker/provider-dispatch.ts`). |
| 3 | Local vectors in SQLite; keyword search with no model | No Python, `uvx` or Chroma process (`ChromaMcpManager.ts`), no download unless asked. |
| 4 | One static binary | No Bun, Node or npm at run time; no installer that downloads runtimes. |
| 5 | Durable, bounded queue | claude-mem drops every event that arrives while the worker is down or busy past 5 minutes, and everything buffered on a crash (`observer-lifecycle.md`). Ours keeps them, with attempt and age limits so an outage never turns into an unbounded LLM backlog. |
| 6 | Hooks write to SQLite and read context themselves | Context works with no worker; capture does not depend on a 250 ms HTTP deadline (`CLAUDE_MEM_HOOK_HANDOFF_TIMEOUT_MS`). Fewer moving parts. |
| 7 | No orphan or zombie processes by design | No Chroma or SDK child pool; one lock released by the OS; children in the worker's process group; idle exit on by default. claude-mem needs an orphan sweep and port reclaim (`src/supervisor/orphan-chroma-sweep.ts`, `src/shared/port-reclaim.ts`). |
| 8 | Redaction on by default, in the hook, before storage and before any provider | claude-mem's redaction is off by default (`CLAUDE_MEM_REDACT_ENABLED=false`) and runs in the worker. |
| 9 | API token always required (except health) | claude-mem's API trusts any local process by default (`src/services/worker/http/middleware.ts`). A local web page or process could read all memory. |
| 10 | Per-project isolation as an API rule | Every read takes a `ProjectScope`; an empty scope sees nothing, never everything (tested in `crates/cmr-storage/tests/records.rs`). |
| 11 | One TOML config with only real settings | claude-mem writes about 300 keys to `settings.json` on first run. |
| 12 | Explicit schema migrations, refusal of a newer database | claude-mem's constructor runs about 60 idempotent `ensure*` steps on every start. |
| 13 | Prompts are FTS-searchable | claude-mem searches prompts with LIKE (`SessionSearch.ts`). |
| 14 | Lower memory and start-up | Target: worker under 30 MB resident without the embedding model, hooks under 30 ms. Measured in step 4 (4.10, `scripts/measure.sh`): both met. Against claude-mem in a no-network container (4.10, `scripts/bench/run.sh`): about 20 times less memory and 8 to 50 times faster hooks. |
| 15 | Real tests for the cost and crash rules | Queue recovery after a real process abort is tested (`crates/cmr-storage/tests/queue.rs`). |
| 16 | Deletes really delete | Rows, FTS entries, vectors and `kv` marks go together; `secure_delete`, and after a project or full delete `VACUUM` and a WAL checkpoint, so the text is gone from disk (4.9). |
| 17 | Filters that apply | A concept or type filter no longer returns unfiltered summaries and prompts (4.9). |
| 18 | Reinforcement that happens | claude-mem re-confirms an observation only on a duplicate write, and its cross-session duplicate check is off by default, so with defaults its ACT-R ranking has almost nothing to rank by. cmr also counts a `get_observations` fetch (4.11). |
| 19 | Keyword search matches word forms | FTS5's `porter` stemmer on top of `unicode61` (migration 4): "migrations" finds "migration", "failed" finds "failing". claude-mem's plain `unicode61` needs the exact form. Only English (ASCII) words are stemmed; Cyrillic and other scripts match as before. The any-word fallback looks up how common a word is by its stem. mem0 stems for its BM25 leg too. |
| 20 | Memories can expire | Like mem0's `expiration_date`. An observation may carry `expires_at`, the last UTC day (`YYYY-MM-DD`) it is shown. After that day it leaves search (every mode), the session-start context and the file context. It stays stored and is still shown by id (`get_observations` marks it), in the timeline, the viewer and exports. `search` takes `include_expired`. Set it with `save_memory`'s `expires_at` or `cmr expire <ids> [--after DATE \| --never]` (no date hides it at once). A repeat of a note with a date sets the date; a repeat without one keeps it. For facts that stop being true, such as a deploy freeze or a temporary workaround. |
| 21 | The observer sees similar memories from earlier sessions | Like mem0, which shows its extractor the existing memories most like the new input. Before a tool event is compressed, the worker searches the project (the `search` tool's keyword and vector search, the event's input as the query) and lists up to `observer.similar_memories` (default 8) memories from other sessions, numbered from 1 (mem0 also numbers them, so the model cannot make up ids). If the event only repeats one, the model answers `<duplicate_of id="N" />`: that memory is reinforced (4.11) and the tool event linked to it, and no near-copy is stored. New observations in the same reply win. claude-mem only lists the session's own titles, so the same fact is stored again in every session. With 0 the prompt is claude-mem's. |
| 22 | Entity boost | Like mem0's. Each observation's names are kept in `observation_entities` (migration 6): file paths and file names from `files_read`/`files_modified`, and from its text code names (snake_case, camelCase, kebab-case unless a part is plain English, `a::b`, `file.ext`, URLs, paths), versions, acronyms, capitalized words away from a sentence start (runs make one name, "Claude Code") and short quoted terms (not JSON keys or values). mem0 finds them with spaCy and matches by vector; cmr uses plain rules (no model, Goal 1) and exact lower-case matches. A query gives up to 8 names (a capitalized word at its start counts). In relevance order, an observation found by keyword or vector search that shares a name gets `search.entity_boost / (k + 1)` added to its RRF score (default 0.5: half a first place in one list, mem0's weight against its 1.0 per signal), times `1 / (1 + 0.001 (n - 1)^2)` for a name `n` observations in scope share (mem0's weight); the best name counts. It never adds a candidate. Keyword-only search ranks its top 100 the same way. New rows are indexed when stored or imported; older ones by the worker at start (`entities_version`; a rule change raises the version and re-indexes). Summaries and prompts have no names. On the owner's 14,478 observations: indexed in about 2.5 s, no change to plain-English queries, and queries naming a file or code name gained the records that name it. |
| 23 | Optional reranker | Like mem0's `rerank` step. A cross-encoder (ms-marco-MiniLM-L6-v2, Apache-2.0, the same vocabulary and runtime as the embedder) reads the query and each of the best `search.rerank_candidates` (default 20) records of a kind together, `[CLS] query [SEP] text [SEP]`, at most 256 pieces, the query at most half. Used only when fetched (`search.reranker = "auto"`), in relevance order with a query. mem0 replaces the order with the reranker's; cmr fuses the two orders by RRF (k = 60), ties to the higher reranker score, because the model is English-only and a weak score should not sink a good keyword or vector match. It reorders those records and never drops or adds one; records past them keep their places; a page shorter than 20 is still picked from the 20. If the model fails, the order is kept. The duplicate check (21) does not use it, so the queue keeps its pace. Checked against the model card (scores 8.607 and -4.320). On the owner's data: about 0.25 s for 20 observations once loaded (loading takes about 0.2 s, once per process), and answers moved up (a "how is X kept logged in" query put the memory that says how second instead of off the page). |

## 6. Test plan

Rules for every test: no network, no API keys, no hosted LLM, no `claude -p`,
no model download. Every test uses temporary directories for `HOME`,
`CLAUDE_CONFIG_DIR` and the data directory. `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings` and `cargo test` pass at the end
of every step.

**Unit and integration tests per crate.**

- Storage (done, 32 tests): migrations from empty, step by step, rollback of a
  bad migration, refusal of a newer schema; write and read of every table;
  project scoping; FTS queries (ranking, escaping, triggers on update and
  delete, integrity check, diacritics); queue order, dedup, backoff, max
  attempts, lease loss, and recovery after a simulated crash and after a real
  `abort()` of a child process; the import map against the v77 fixture; the
  content hash against values computed with claude-mem's formula.
- Step 2 (done): core, providers (stub HTTP server and stub `claude`
  script), hooks and worker, and end-to-end tests that run the real `cmr`
  binary with a temporary HOME and data directory, a PATH without `claude`
  and an explicit provider chain (`crates/cmr/tests/`): the scripted
  session with `none` and with a stub model, a worker killed with SIGKILL
  mid-queue, token and origin rules, single instance, pause on quota, idle
  exit, envelopes. Hook payloads are in `crates/cmr/tests/fixtures/session/`.
- Core: tag stripping and redaction with claude-mem's own test inputs
  (`tests/utils/redaction.test.ts`, `tests/utils/tag-stripping-quadratic.test.ts`);
  the XML parser with the cases from claude-mem's parser tests (`tests/sdk/parser*.test.ts`); config loading.
- Providers: `openai-compatible` against a local stub HTTP server (success,
  bad output, 429, 401, timeout); `claude-cli` against a stub script placed on
  `PATH` that prints canned JSON (never the real `claude`); `none` with golden
  outputs.
- Worker: queue runner with a fake provider (crash mid-item, pause on quota,
  release on shutdown); HTTP API with and without token.
- Search (done in step 3): keyword, vector with `FakeEmbedder`, hybrid fusion order.
- MCP (done in step 3): JSON-RPC conversations with the real `cmr mcp` process over stdio pipes.

**Behaviour checked against claude-mem.** With
[rust-anything](https://github.com/erkamyaman/rust-anything), read for this
design (README, `docs/whole-apps.md`, `docs/STATUS.md`):

- Its unit tools (`bridge`, `go`, `enable`) port one function at a time through
  a native bridge. They do **not** fit: this rewrite changes the process model,
  the queue and the providers on purpose, so most functions have no one-to-one
  Rust twin.
- Its black-box tools **do** fit where behaviour must match: `app record`
  records any CLI (arguments, stdin, stdout, exit code, files) or HTTP server,
  and `app replay --build "<command>"` checks another program against the
  recording. We use them for:
  1. **Hook envelopes**: each Claude Code event, with the worker down, through
     `bun plugin/scripts/hook-service.cjs hook claude-code <event>`. Our hook
     must print the same envelope and exit 0.
  2. **Context and search output** on a seeded database: claude-mem's worker
     with `CLAUDE_MEM_OBSERVER_ENABLED=false`, `CLAUDE_MEM_CHROMA_ENABLED=false`,
     `CLAUDE_MEM_AUTO_UPDATE=false`, `DO_NOT_TRACK=1`, recorded with
     `app record --http --sandbox` (no network, so no paid API can be called)
     and `--db-dump "sqlite3 claude-mem.db .dump"`. Requests: `context/inject`,
     `search`, `timeline`, `observations/batch`, `observations/by-file`. Known
     differences (header line, ids, dropped notices) are written in a
     `known-diffs` file with the reason, never silently.
- `rust-anything setup` (edits global agent config) is never run. The tool is
  installed with `cargo install rust-anything` and run only inside this
  repository and `.reference/`, with a temporary `HOME`. Recordings are copied
  into `tests/parity/` and committed; replays run in CI without Bun.
- If the recorder does not work for a case, the same checks are written by
  hand as golden-file tests from outputs captured once by running the
  original under a temporary HOME.

**End to end (step 4).** A test script with a temporary HOME runs the binary
as Claude Code would: SessionStart, UserPromptSubmit, a few PostToolUse
events, Stop, SessionEnd; runs the worker with the `none` provider and with a
stub OpenAI-compatible server; then checks the database, `context`, `search`
and the MCP tools. A second run imports a claude-mem database built by the
original's `SessionStore` (as the v77 fixture was) with seeded rows and checks
counts, content and FTS.

## 7. Steps 2 to 4

The split given for this project holds, with these corrections from reading
the source:

- Context injection is a pure database read in the rewrite (4.6), so it
  belongs with storage access in step 2 as planned, but it must not depend on
  the worker.
- Search output formats are needed by context injection (ids, types, emoji),
  so the shared formatter lives in `cmr-core` (step 2), and step 3 reuses it.
- The parity recordings (6) need claude-mem running under Bun; they are made
  in step 2 for hooks and in step 3 for search, not only at the end.
- Integrations for other agents are not built (owner decision 8.3).

**Step 2: hooks, worker, queue, providers, compression, context injection.**
`cmr-core` (config, data dir, project naming, tag stripping, redaction,
modes, prompt builder, XML parser, context formatter), `cmr-providers`
(`openai-compatible`, `claude-cli`, `none`; stub-server tests), `cmr-hooks`
(`claude-code` and `raw` adapters, all Claude Code events, envelopes,
exit 0), `cmr-worker` (lock, lifecycle, queue runners, pause and retry,
HTTP API with token, nudge, idle exit), context injection and file context,
the `cmr` binary with `hook`, `worker`, `context`, `queue`,
`config`, `doctor`. Hook parity recordings.

**Step 3: search, MCP server, CLI.** `cmr-search` (keyword with fallbacks,
`Embedder`, `OnnxEmbedder` behind a feature, `FakeEmbedder`, brute-force
vector search, RRF, background embedding in the worker, `models fetch` with
pinned hashes), `cmr-mcp` (`search`, `timeline`, `get_observations`,
`save_memory`, `important_workflow`, `get_tool_uses`,
`session_start_context`, with claude-mem's formats), CLI `search` and
`mcp`. Search parity recordings.

**Step 4: viewer, packaging, importer, Docker, CI, README, end to end.**
`cmr-viewer` (embedded HTML, SSE), Claude Code plugin packaging
(`.claude-plugin/plugin.json`, `hooks/hooks.json` calling the binary,
`.mcp.json`) and `install claude-code` (writes only into a directory the user
names, or prints), `cmr-import` following `import_map.rs`
(read-only on the source, idempotent, FTS rebuild, settings mapping),
`backup`, Dockerfile (static binary, non-root, data volume, token required),
GitHub Actions CI (fmt, clippy, test on Linux and macOS, parity replays),
README with install and migration guide, the end-to-end test, the benchmark
for improvement 14.

## 8. Owner decisions

The owner decided the questions of step 1 on 3 December 2026 (relayed to the
step 2 session by the manager session):

1. **Name: `cmr`.** The binary is `cmr` and the crates are `cmr-*`. Nothing
   is named `cmem`, because that is the brand of claude-mem's paid cmem.ai
   service. The data directory is `~/.cmr` and env variables start with
   `CMR_`. The repository keeps its working name.
2. **Default provider: `claude -p`.** This tool is for Claude Code, whose
   users already have the `claude` CLI. The default chain is
   `["claude", "none"]`: if the `claude` binary is not found, the worker uses
   the no-LLM `none` provider and `cmr worker status` and `cmr doctor` say
   so. This uses the user's Claude subscription quota for every tool event;
   a user who wants no model sets `chain = ["none"]`, and a local model is
   one `[provider.<name>]` block away. Tests never run `claude -p`: they set
   the chain explicitly and point the CLI provider at a stub script.
   This departs from goal 1 as written ("no provider that needs a paid
   account as the default") and from the matching line in `CLAUDE.md`. It is
   the owner's call; nothing is paid for beyond the subscription the user
   already has, and `none` still works with no account.
3. **Claude Code only.** No integrations for other agents. There is no
   step 5. Section 3.13 stays as an inventory of what claude-mem has; none
   of it will be built. The `raw` adapter stays, for scripts and tests.
