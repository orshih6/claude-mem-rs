# claude-mem-rs

Working name. A Rust rewrite of [claude-mem](https://github.com/thedotmack/claude-mem) (Apache-2.0): persistent memory across coding-agent sessions, fully self-hosted, no account, no subscription, no telemetry.

The binary is `cmr`.

Status: storage, hooks, worker, providers, context injection (step 2), search, the MCP server and the CLI (step 3) are built. The viewer, the importer, plugin packaging and Docker are not built yet. See [docs/DESIGN.md](docs/DESIGN.md).

Only Claude Code is supported. Integrations for other agents (Codex, Cursor, Gemini CLI and the rest) are not built and are not planned.

Providers: by default `cmr` uses your own `claude -p` (your Claude subscription quota) and falls back to the no-model `none` provider when `claude` is not found. Set `chain = ["none"]` in `~/.cmr/config.toml` to use no model at all, or point it at a local OpenAI-compatible server (Ollama, llama.cpp, LM Studio, vLLM). `cmr config init` writes a commented config.

## Search

Keyword search (SQLite FTS5) works out of the box, with nothing downloaded:

```sh
cmr search login timeout          # the index, as the MCP `search` tool shows it
cmr show 12                       # one record (S12: a summary, P12: a prompt)
cmr timeline 12                   # what happened around it
```

Vector search is optional and local. Fetch the model once:

```sh
cmr models fetch                  # all-MiniLM-L6-v2, Apache-2.0, about 90 MB
```

It downloads from Hugging Face, pinned to one revision and checked against SHA-256 hashes, and runs in-process (no Python, no server). The worker then adds vectors to existing records in the background, and search ranks keyword and vector matches together. Nothing else in `cmr` downloads anything.

Claude Code reaches memory through the MCP server, `cmr mcp`, with claude-mem's tools: `search`, `timeline`, `get_observations`, `get_tool_uses`, `save_memory`, `session_start_context` and `important_workflow`.

Other commands: `cmr status`, `cmr sessions`, `cmr export`, `cmr delete` (a record, a session, a project or everything), `cmr config get|set`, `cmr doctor`, `cmr worker start|stop|restart|status|logs`.

## Build and test

```sh
cargo build
cargo test
```

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE). This project derives from claude-mem by Alex Newman.
