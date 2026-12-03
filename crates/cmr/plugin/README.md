# cmr plugin for Claude Code

cmr gives Claude Code memory across sessions. Its hooks record what each
session does, a background worker compresses that into short observations
and session summaries, and the next session in the same project starts with
the most useful of them. The `cmr` MCP server lets Claude search past work
(`search`, `timeline`, `get_observations`), and the `mem-search` skill
explains how.

Everything runs on your machine. There is no account, subscription or
telemetry. By default summaries are written by your own `claude -p`; with no
`claude` on PATH, or with `chain = ["none"]`, cmr stores useful records
without any model.

This plugin needs the `cmr` binary on PATH. `cmr install --config-dir
~/.claude` writes a copy of this plugin that calls the binary by its full
path instead. See the project README for install, configuration, privacy
and uninstall.
