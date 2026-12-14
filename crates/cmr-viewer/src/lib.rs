//! The web viewer: a single page (plain HTML, CSS and a little JS, embedded
//! in the binary, no build step) and the JSON it reads. The worker serves
//! both; this crate only reads the store, so it is tested without a server.
//!
//! Pages: the live feed (new observations, summaries and prompts as they
//! are stored), sessions, a session's records, one record, search, the
//! context a new session would get, queue and provider health, settings
//! (read-only) and the worker log.

use cmr_search::{Embedder, Filters, SearchOptions, SearchRequest, Searcher};
use cmr_storage::{Db, ProjectScope, Store};
use serde_json::{json, Value};

pub const INDEX_HTML: &str = include_str!("../assets/index.html");
pub const APP_JS: &str = include_str!("../assets/app.js");
pub const STYLE_CSS: &str = include_str!("../assets/style.css");

type R<T> = Result<T, String>;

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// `None` or "" or "*" means every project.
pub fn scope(project: Option<&str>) -> ProjectScope {
    match project
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "*")
    {
        Some(p) => ProjectScope::one(p),
        None => ProjectScope::All,
    }
}

fn count(db: &Db<'_>, sql: &str) -> i64 {
    db.connection()
        .query_row(sql, [], |r| r.get(0))
        .unwrap_or(0)
}

/// Counts per project and in total.
pub fn overview(store: &Store) -> R<Value> {
    let db = store.db();
    let mut projects = Vec::new();
    for (name, last) in db.projects().map_err(e)? {
        let s = ProjectScope::one(name.clone());
        projects.push(json!({
            "name": name,
            "last_activity_epoch": last,
            "observations": db.count_observations(&s).map_err(e)?,
        }));
    }
    Ok(json!({
        "projects": projects,
        "totals": {
            "sessions": count(&db, "SELECT COUNT(*) FROM sessions"),
            "observations": count(&db, "SELECT COUNT(*) FROM observations"),
            "summaries": count(&db, "SELECT COUNT(*) FROM summaries"),
            "prompts": count(&db, "SELECT COUNT(*) FROM user_prompts WHERE is_private = 0"),
        },
        "queue": db.queue_stats().map_err(e)?,
    }))
}

fn tag(mut v: Value, kind: &str, epoch: i64) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.insert("kind".into(), json!(kind));
        o.insert("epoch".into(), json!(epoch));
    }
    v
}

/// Observations, summaries and prompts, newest first, older than
/// `before_epoch` when given.
pub fn feed(store: &Store, project: Option<&str>, before: Option<i64>, limit: usize) -> R<Value> {
    let db = store.db();
    let sc = scope(project);
    let limit = limit.clamp(1, 200);
    let mut items: Vec<Value> = Vec::new();
    for o in db.recent_observations(&sc, &[], limit, before).map_err(e)? {
        let t = o.created_at_epoch;
        items.push(tag(json!(o), "observation", t));
    }
    for s in db.recent_summaries(&sc, limit, before).map_err(e)? {
        let t = s.created_at_epoch;
        items.push(tag(json!(s), "summary", t));
    }
    for p in db.recent_prompts(&sc, 500).map_err(e)? {
        if p.is_private || before.is_some_and(|b| p.created_at_epoch >= b) {
            continue;
        }
        let t = p.created_at_epoch;
        items.push(tag(json!(p), "prompt", t));
    }
    items.sort_by(|a, b| b["epoch"].as_i64().cmp(&a["epoch"].as_i64()));
    items.truncate(limit);
    Ok(json!({ "items": items }))
}

pub fn sessions(
    store: &Store,
    project: Option<&str>,
    before: Option<i64>,
    limit: usize,
) -> R<Value> {
    let db = store.db();
    let list = db
        .recent_sessions(&scope(project), limit.clamp(1, 200), before)
        .map_err(e)?;
    let mut out = Vec::new();
    for s in list {
        let obs = db
            .observations_for_session(&s.memory_session_id)
            .map_err(e)?
            .len();
        let mut v = json!(s);
        v["observation_count"] = json!(obs);
        out.push(v);
    }
    Ok(json!({ "sessions": out }))
}

/// A session with its prompts, observations and summaries.
pub fn session_detail(store: &Store, id: i64) -> R<Option<Value>> {
    let db = store.db();
    let Some(s) = db.session(id).map_err(e)? else {
        return Ok(None);
    };
    let prompts: Vec<_> = db.prompts_for_session(s.id).map_err(e)?;
    let observations = db
        .observations_for_session(&s.memory_session_id)
        .map_err(e)?;
    let summaries = db.summaries_for_session(&s.memory_session_id).map_err(e)?;
    Ok(Some(json!({
        "session": s,
        "prompts": prompts,
        "observations": observations,
        "summaries": summaries,
    })))
}

/// One record by the ids the MCP tools use: `12` (observation), `S12`
/// (summary), `P12` (prompt).
pub fn record(store: &Store, id: &str) -> R<Option<Value>> {
    let db = store.db();
    let id = id.trim().trim_start_matches('#');
    let (kind, num) = match id.chars().next() {
        Some('S') | Some('s') => ("summary", &id[1..]),
        Some('P') | Some('p') => ("prompt", &id[1..]),
        _ => ("observation", id),
    };
    let Ok(n) = num.parse::<i64>() else {
        return Err(format!("bad id {id:?}"));
    };
    Ok(match kind {
        "summary" => db.summary(n).map_err(e)?.map(|s| {
            let t = s.created_at_epoch;
            tag(json!(s), "summary", t)
        }),
        "prompt" => db.prompt(n).map_err(e)?.map(|p| {
            let t = p.created_at_epoch;
            tag(json!(p), "prompt", t)
        }),
        _ => match db.observation(n).map_err(e)? {
            Some(o) => {
                let t = o.created_at_epoch;
                let mut v = tag(json!(o), "observation", t);
                let events = db.tool_events_for_observation(n).map_err(e)?;
                v["tool_events"] = json!(events);
                Some(v)
            }
            None => None,
        },
    })
}

/// Search, as the `search` tool does it, as JSON.
pub fn search(
    store: &Store,
    embedder: Option<&dyn Embedder>,
    reranker: Option<&dyn cmr_search::rerank::Reranker>,
    options: SearchOptions,
    query: &str,
    project: Option<&str>,
    limit: usize,
) -> R<Value> {
    let mut s = Searcher::new(store.db(), embedder);
    s.reranker = reranker;
    s.options = options;
    let mut req = SearchRequest::new(Some(query.to_string()), Filters::new(scope(project)));
    req.limit = limit.clamp(1, 100);
    let r = s.search(&req)?;
    let mut items = Vec::new();
    for o in r.observations {
        let t = o.created_at_epoch;
        items.push(tag(json!(o), "observation", t));
    }
    for x in r.summaries {
        let t = x.created_at_epoch;
        items.push(tag(json!(x), "summary", t));
    }
    for p in r.prompts {
        let t = p.created_at_epoch;
        items.push(tag(json!(p), "prompt", t));
    }
    Ok(json!({
        "strategy": r.strategy.map(|s| s.as_str()),
        "items": items,
    }))
}

/// Where the live stream stands: the newest id of each kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor {
    pub observation: i64,
    pub summary: i64,
    pub prompt: i64,
}

fn max_id(db: &Db<'_>, table: &str) -> i64 {
    count(db, &format!("SELECT COALESCE(MAX(id), 0) FROM {table}"))
}

impl Cursor {
    /// The current end of each table (a new client sees only what comes
    /// after it connects).
    pub fn now(store: &Store) -> Cursor {
        let db = store.db();
        Cursor {
            observation: max_id(&db, "observations"),
            summary: max_id(&db, "summaries"),
            prompt: max_id(&db, "user_prompts"),
        }
    }
}

/// Records stored after `cursor`, as (event name, JSON) pairs, and the new
/// cursor. Event names follow claude-mem's stream (`new_observation`,
/// `new_summary`, `new_prompt`).
pub fn changes_since(store: &Store, cursor: Cursor) -> R<(Vec<(&'static str, Value)>, Cursor)> {
    let db = store.db();
    let now = Cursor::now(store);
    let mut out = Vec::new();
    let ids = |from: i64, to: i64| -> Vec<i64> { ((from + 1)..=to).take(200).collect() };
    for id in ids(cursor.observation, now.observation) {
        if let Some(o) = db.observation(id).map_err(e)? {
            let t = o.created_at_epoch;
            out.push(("new_observation", tag(json!(o), "observation", t)));
        }
    }
    for id in ids(cursor.summary, now.summary) {
        if let Some(s) = db.summary(id).map_err(e)? {
            let t = s.created_at_epoch;
            out.push(("new_summary", tag(json!(s), "summary", t)));
        }
    }
    for id in ids(cursor.prompt, now.prompt) {
        if let Some(p) = db.prompt(id).map_err(e)? {
            if p.is_private {
                continue;
            }
            let t = p.created_at_epoch;
            out.push(("new_prompt", tag(json!(p), "prompt", t)));
        }
    }
    Ok((out, now))
}
