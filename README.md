# claude-mem-rs

Working name. A Rust rewrite of [claude-mem](https://github.com/thedotmack/claude-mem) (Apache-2.0): persistent memory across coding-agent sessions, fully self-hosted, no account, no subscription, no telemetry.

The binary is `cmr`.

Status: storage, hooks, worker, providers and context injection are built (step 2). Search, the MCP server, the viewer, the importer, plugin packaging and Docker are not built yet. See [docs/DESIGN.md](docs/DESIGN.md).

Providers: by default `cmr` uses your own `claude -p` (your Claude subscription quota) and falls back to the no-model `none` provider when `claude` is not found. Set `chain = ["none"]` in `~/.cmr/config.toml` to use no model at all, or point it at a local OpenAI-compatible server (Ollama, llama.cpp, LM Studio, vLLM). `cmr config init` writes a commented config.

## Build and test

```sh
cargo build
cargo test
```

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE). This project derives from claude-mem by Alex Newman.
