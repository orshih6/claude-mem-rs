Hook payloads for one scripted Claude Code session, in the shape Claude Code
sends on stdin (session_id, transcript_path, cwd, hook_event_name and the
event's own fields). claude-mem has no Claude Code hook fixtures, so these
were written by hand from that shape. `{{CWD}}`, `{{SESSION}}` and
`{{TRANSCRIPT}}` are filled in by the tests.
