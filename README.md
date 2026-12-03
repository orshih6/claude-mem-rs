# claude-mem-rs

Working name. A Rust rewrite of [claude-mem](https://github.com/thedotmack/claude-mem) (Apache-2.0): persistent memory across coding-agent sessions, fully self-hosted, no account, no subscription, no telemetry.

Status: design done, storage layer built. Hooks, worker, search, MCP server and viewer are not built yet. See [docs/DESIGN.md](docs/DESIGN.md).

## Build and test

```sh
cargo build
cargo test
```

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE). This project derives from claude-mem by Alex Newman.
