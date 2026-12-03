---
name: mem-search
description: Search memory from past Claude Code sessions in three steps (search, timeline, then get_observations for the few records you need). Use when the user asks "did we already solve this?", "how did we do X last time?", "what happened last week?", or when work from earlier sessions would help.
---

# Searching memory

cmr keeps compressed records of past sessions: observations (what was done or
learned), session summaries and the prompts you typed. The `cmr` MCP server
reads them. Adapted from claude-mem's `mem-search` skill (Apache-2.0).

Always go in three steps. An index row costs about 50 to 100 tokens, a full
record 500 to 1,000. Filter first, then fetch only what you need.

## 1. search: an index with IDs

```
search(query="login timeout", limit=20)
```

Returns a table per day and file: `#12` is an observation, `#S4` a session
summary, `#P7` a prompt. Parameters: `query`, `limit` (default 20, max 100),
`project` (default: this checkout), `type` (`observations`, `sessions`,
`prompts`), `obs_type` (comma-separated: bugfix, feature, decision,
discovery, change, refactor), `concepts`, `files`, `dateStart`, `dateEnd`
(YYYY-MM-DD, ISO time or epoch ms), `orderBy` (`relevance`, `date_desc`,
`date_asc`), `offset`.

With no query, the filters alone list the newest records:

```
search(type="observations", obs_type="bugfix", dateStart="2026-11-01")
```

## 2. timeline: what happened around a record

```
timeline(anchor=12, depth_before=3, depth_after=3)
timeline(query="login timeout")
```

`anchor` is an ID (`12`, `S4`) or a time. Without one, the best match of
`query` is the anchor.

## 3. get_observations: full records, only the chosen ones

```
get_observations(ids=[12, 15, 21])
```

Fetch several in one call. Each record has its title, narrative, facts,
concepts and the files read and changed.

## Only when a record is not enough: get_tool_uses

```
get_tool_uses(ids=["toolu_01ABC"])
```

The raw (already redacted) input and output of a tool call. It is only kept
when `capture.raw_tool_events` is on, and it is large: use it last.

## Saving a note

```
save_memory(text="We pin tokio to 1.x because ...", title="Why tokio is pinned")
```

Search first so you do not save a duplicate. Keep notes short and factual.
Never save secrets (cmr redacts known secret shapes, but do not rely on it).
