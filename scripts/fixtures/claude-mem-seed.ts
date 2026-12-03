// Builds a small claude-mem database with claude-mem's own code, for the
// importer's tests (crates/cmr-import/tests/fixtures/claude-mem-v77-seeded.sql).
//
// It runs claude-mem's SessionStore (schema and migrations) and
// SessionSearch (FTS tables) and stores rows through their own methods.
// No worker, no provider, no network. Run it through
// scripts/fixtures/make-claude-mem-fixture.sh, which uses a temporary HOME
// and compacts the result into one file.
//
// claude-mem is Apache-2.0, see NOTICE.

const [ref, out] = process.argv.slice(2);
if (!ref || !out) {
  console.error("usage: claude-mem-seed.ts <claude-mem checkout> <out.db>");
  process.exit(2);
}
const { SessionStore } = await import(ref + "/src/services/sqlite/SessionStore.ts");
const { SessionSearch } = await import(ref + "/src/services/sqlite/SessionSearch.ts");

const store = new SessionStore(out);
const search = new SessionSearch(out);

// Fixed times: 2026-11-30 10:00 UTC and on.
const T0 = Date.UTC(2026, 10, 30, 10, 0, 0);
const min = 60_000;

// Session A, project "shop": two prompts, a private turn, three
// observations, a tool use and a summary.
const a = store.createSDKSession("cc-session-a", "shop", "Fix the login timeout in src/login.rs");
store.updateMemorySessionId(a, "mem-session-a");
store.saveUserPrompt("cc-session-a", 1, "Fix the login timeout in src/login.rs", a, undefined, undefined, T0);
store.savePrivatePromptTurn("cc-session-a", a, T0 + 5 * min);
store.saveUserPrompt("cc-session-a", 3, "Add a regression test for the session cookie", a, undefined, undefined, T0 + 10 * min);

const o1 = store.storeObservation("mem-session-a", "shop", {
  type: "discovery",
  title: "Login timeout comes from the session cookie max-age",
  subtitle: "Cookie expires after 60 seconds",
  facts: ["src/login.rs sets max_age to 60", "The default should be 3600"],
  narrative: "The login page logs users out after a minute because the session cookie max-age is 60 seconds.",
  concepts: ["how-it-works", "gotcha"],
  files_read: ["src/login.rs"],
  files_modified: [],
}, 1, 1200, T0 + 1 * min, "claude-haiku");
const o2 = store.storeObservation("mem-session-a", "shop", {
  type: "bugfix",
  title: "Raised the session cookie max-age to one hour",
  subtitle: "max_age 60 -> 3600",
  facts: ["Changed SESSION_MAX_AGE in src/login.rs"],
  narrative: "Set the cookie max-age to 3600 seconds so sessions last an hour.",
  concepts: ["problem-solution"],
  files_read: ["src/login.rs"],
  files_modified: ["src/login.rs"],
}, 1, 800, T0 + 2 * min, "claude-haiku");
store.storeObservation("mem-session-a", "shop", {
  type: "change",
  title: "Added a regression test for the cookie lifetime",
  subtitle: null,
  facts: ["tests/login_test.rs checks max_age"],
  narrative: "A test now fails if the session cookie lasts less than an hour.",
  concepts: ["what-changed"],
  files_read: [],
  files_modified: ["tests/login_test.rs"],
}, 3, 500, T0 + 11 * min, "claude-haiku");

store.upsertToolUse({
  toolUseId: "toolu_01",
  contentSessionId: "cc-session-a",
  sessionDbId: a,
  memorySessionId: "mem-session-a",
  project: "shop",
  toolName: "Edit",
  toolInput: JSON.stringify({ file_path: "src/login.rs", old_string: "60", new_string: "3600" }),
  toolResponse: JSON.stringify({ ok: true }),
  cwd: "/work/shop",
  promptNumber: 1,
  createdAtEpoch: T0 + 2 * min,
});
store.linkToolUsesToObservation({
  observationId: o2.id,
  platformSource: "claude",
  contentSessionId: "cc-session-a",
  toolUseIds: ["toolu_01"],
});

store.storeSummary("mem-session-a", "shop", {
  request: "Fix the login timeout",
  investigated: "How src/login.rs sets the session cookie",
  learned: "The cookie max-age was 60 seconds",
  completed: "Raised the max-age to 3600 and added a regression test",
  next_steps: "Check the remember-me cookie too",
  notes: null,
  files_read: ["src/login.rs"],
  files_edited: ["src/login.rs", "tests/login_test.rs"],
}, 3, 300, T0 + 12 * min);

// Session B, project "blog": one prompt and one observation, no summary.
const b = store.createSDKSession("cc-session-b", "blog", "Why is the RSS feed empty?");
store.updateMemorySessionId(b, "mem-session-b");
store.saveUserPrompt("cc-session-b", 1, "Why is the RSS feed empty?", b, undefined, undefined, T0 + 60 * min);
store.storeObservation("mem-session-b", "blog", {
  type: "discovery",
  title: "RSS feed skips posts without a publish date",
  subtitle: "Drafts have no date",
  facts: ["feed.xml is built from posts with published_at"],
  narrative: "The RSS builder filters out posts whose published_at is null, and every post is still a draft.",
  concepts: ["how-it-works"],
  files_read: ["src/feed.rs"],
  files_modified: [],
}, 1, 700, T0 + 61 * min, "claude-haiku");

// A legacy queue row: kept on import, never replayed.
store.db.prepare(`INSERT INTO pending_messages
  (session_db_id, content_session_id, message_type, tool_name, tool_input, status, created_at_epoch)
  VALUES (?, 'cc-session-b', 'observation', 'Read', '{"file_path":"src/feed.rs"}', 'pending', ?)`)
  .run(b, T0 + 62 * min);

console.log(`wrote ${out}: sessions ${a}, ${b}; first observation ${o1.id}`);
