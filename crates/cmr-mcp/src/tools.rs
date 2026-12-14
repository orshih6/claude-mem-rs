//! The memory tools. Names, parameters and output text follow claude-mem's
//! MCP server (`src/servers/mcp-server.ts`) and the worker routes behind it
//! (`SearchManager`, `DataRoutes`, `MemoryRoutes`). Differences are listed
//! in `docs/DESIGN.md` (4.9).
//!
//! The CLI calls [`call_tool`] too, so `cmr search` prints exactly what the
//! `search` tool returns.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use cmr_core::paths::DataDir;
use cmr_core::privacy::Redactor;
use cmr_core::project::{is_excluded, project_for, ProjectContext};
use cmr_core::{Config, Mode};
use cmr_search::format::{
    bounded, observation_details, search_index, timeline_text, tool_uses_text,
    MAX_OBSERVATION_TEXT_BYTES, MAX_TEXT_BYTES, SHORTENED,
};
use cmr_search::models::{load_embedder, load_reranker};
use cmr_search::rerank::Reranker;
use cmr_search::timeline::{items_around, MAX_DEPTH};
use cmr_search::{
    Anchor, Categories, Embedder, Filters, OrderBy, SearchOptions, SearchRequest, Searcher,
};
use cmr_storage::{NewObservation, NewSession, ProjectScope, Store};
use serde_json::{json, Map, Value};

/// What a tool call returns: text, and whether it is an error.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolResult {
    pub fn ok(text: impl Into<String>) -> Self {
        ToolResult {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn err(text: impl Into<String>) -> Self {
        ToolResult {
            text: text.into(),
            is_error: true,
        }
    }

    pub fn to_mcp(&self) -> Value {
        let mut v = json!({"content": [{"type": "text", "text": self.text}]});
        if self.is_error {
            v["isError"] = json!(true);
        }
        v
    }
}

/// Everything a tool needs. One per MCP server process.
pub struct ToolContext {
    pub data: DataDir,
    pub config: Config,
    pub mode: Mode,
    pub redactor: Redactor,
    /// The checkout the server runs in (Claude Code starts it there).
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    /// The project as the client named it (a laptop calling a remote
    /// worker), instead of resolving `cwd` on this machine.
    pub project_override: Option<ProjectContext>,
    store: OnceLock<Result<Store, String>>,
    embedder: OnceLock<Option<Arc<dyn Embedder>>>,
    /// Set by tests and the CLI to skip loading the model.
    embedder_override: Option<Option<Arc<dyn Embedder>>>,
    reranker: OnceLock<Option<Arc<dyn Reranker>>>,
    /// Set by the worker, which keeps one loaded.
    reranker_override: Option<Option<Arc<dyn Reranker>>>,
}

impl ToolContext {
    pub fn load(data: DataDir, cwd: PathBuf) -> Result<ToolContext, String> {
        let (config, _) = Config::load(&data).map_err(|e| e.to_string())?;
        let mode = Mode::load(&data, &config.capture.mode);
        let redactor = Redactor::new(&config.privacy);
        Ok(ToolContext {
            data,
            config,
            mode,
            redactor,
            cwd,
            home: std::env::var_os("HOME").map(PathBuf::from),
            project_override: None,
            store: OnceLock::new(),
            embedder: OnceLock::new(),
            embedder_override: None,
            reranker: OnceLock::new(),
            reranker_override: None,
        })
    }

    /// Uses this embedder instead of the configured one (`None`: keyword only).
    pub fn with_embedder(mut self, e: Option<Arc<dyn Embedder>>) -> Self {
        self.embedder_override = Some(e);
        self
    }

    /// Uses this reranker instead of the configured one (`None`: none).
    pub fn with_reranker(mut self, r: Option<Arc<dyn Reranker>>) -> Self {
        self.reranker_override = Some(r);
        self
    }

    /// The reranker, loaded on first use, if its model was fetched.
    pub fn reranker(&self) -> Option<Arc<dyn Reranker>> {
        if let Some(o) = &self.reranker_override {
            return o.clone();
        }
        self.reranker
            .get_or_init(|| load_reranker(&self.data, &self.config.search).reranker)
            .clone()
    }

    pub fn store(&self) -> Result<&Store, String> {
        self.store
            .get_or_init(|| {
                self.data.ensure().map_err(|e| e.to_string())?;
                Store::open(self.data.db_path()).map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| e.clone())
    }

    /// The embedder, loaded on first use (the model is ~90 MB).
    pub fn embedder(&self) -> Option<Arc<dyn Embedder>> {
        if let Some(o) = &self.embedder_override {
            return o.clone();
        }
        self.embedder
            .get_or_init(|| load_embedder(&self.data, &self.config.search).embedder)
            .clone()
    }

    pub fn search_options(&self) -> SearchOptions {
        SearchOptions {
            recency_days: self.config.search.recency_days,
            min_similarity: self.config.search.min_similarity,
            entity_boost: self.config.search.entity_boost,
            rerank_candidates: self.config.search.rerank_candidates,
        }
    }

    /// The checkout's project (and the projects it reads, such as a
    /// worktree's parent).
    pub fn checkout(&self) -> ProjectContext {
        match &self.project_override {
            Some(p) => p.clone(),
            None => project_for(&self.cwd),
        }
    }

    /// `project` argument, else the checkout.
    fn scope(&self, args: &Map<String, Value>) -> ProjectScope {
        match str_arg(args, &["project"]) {
            Some(p) => ProjectScope::one(p),
            None => self.checkout().scope(),
        }
    }

    fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }
}

// ---- argument helpers (lenient, like claude-mem's HTTP query parsing) ----

fn str_arg(args: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match args.get(*k) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

fn list_arg(args: &Map<String, Value>, keys: &[&str]) -> Vec<String> {
    for k in keys {
        match args.get(*k) {
            Some(Value::String(s)) => return cmr_search::filters::split_list(s),
            Some(Value::Array(a)) => {
                return a
                    .iter()
                    .filter_map(|v| match v {
                        Value::String(s) => Some(s.trim().to_string()),
                        Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    })
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            _ => {}
        }
    }
    Vec::new()
}

/// A whole number argument: a JSON number or a numeric string.
fn int_arg(args: &Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .map(Some)
            .ok_or_else(|| format!("{key} must be a whole number")),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("{key} must be a whole number")),
        Some(_) => Err(format!("{key} must be a whole number")),
    }
}

fn bool_arg(args: &Map<String, Value>, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true" || s == "1",
        _ => false,
    }
}

// ---- tool definitions ----

const READ_ONLY: &str = "readOnlyHint";

/// The tools, for `tools/list`.
pub fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "important_workflow",
            "description": "SMART SEARCH (DEFAULT): Use memory search in three steps.\n1. search(query) → Get index with IDs (~50-100 tokens/result)\n2. timeline(anchor=ID) → Get context around interesting results\n3. get_observations([IDs]) → Fetch selected details ONLY for filtered IDs\nExceptional follow-up: get_tool_uses([IDs]) for raw tool_input/tool_response, ONLY when the summary is not enough\nNEVER fetch full details without filtering first: an index row is ~50-100 tokens, about a tenth of a ~500-1,000-token record, so filtering decides how many records you fetch, not how large each one is.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {READ_ONLY: true}
        }),
        json!({
            "name": "search",
            "description": "Smart search (default), step 1: search memory for an index with IDs. Review it, use timeline for context, then get_observations only for selected IDs. Params: query, limit, project, type, obs_type, concepts, files, dateStart, dateEnd, offset, orderBy",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query"},
                    "limit": {"type": "number", "description": "Max results (default 20)"},
                    "project": {"type": "string", "description": "Project name (default: this checkout)"},
                    "type": {"type": "string", "description": "Document category to search: 'observations', 'sessions', or 'prompts' (default: all). Any other value is treated as an observation-type filter (alias for obs_type)."},
                    "obs_type": {"type": "string", "description": "Filter observations by their type (e.g. bugfix, feature). Comma-separated for multiple."},
                    "concepts": {"type": "string", "description": "Filter observations by concept (e.g. gotcha, how-it-works). Comma-separated for any of several."},
                    "files": {"type": "string", "description": "Filter by a file path or part of one. Comma-separated for any of several."},
                    "dateStart": {"type": "string", "description": "Start date filter (ISO)"},
                    "dateEnd": {"type": "string", "description": "End date filter (ISO)"},
                    "offset": {"type": "number", "description": "Pagination offset"},
                    "orderBy": {"type": "string", "description": "Sort order: date_desc or date_asc"},
                    "include_expired": {"type": "boolean", "description": "Also find observations past their expiry date (default false)"}
                },
                "additionalProperties": true
            },
            "annotations": {READ_ONLY: true}
        }),
        json!({
            "name": "timeline",
            "description": "Step 2: Get context around results. Params: anchor (observation ID) OR query (finds anchor automatically), depth_before, depth_after, project",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "anchor": {"type": ["number", "string"], "description": "Observation ID to center the timeline around, S<id> for a session summary, or an ISO time"},
                    "query": {"type": "string", "description": "Query to find anchor automatically"},
                    "depth_before": {"type": "number", "description": "Items before anchor (default 10, at most 50)"},
                    "depth_after": {"type": "number", "description": "Items after anchor (default 10, at most 50)"},
                    "project": {"type": "string", "description": "Project name (default: this checkout)"}
                },
                "additionalProperties": true
            },
            "annotations": {READ_ONLY: true}
        }),
        json!({
            "name": "get_observations",
            "description": "Step 3: Fetch selected useful details for the IDs chosen after reviewing the index and timeline. Any shortening is marked. Params: ids (required), orderBy, limit, project. At most 100 ids per call; split larger selections across several calls.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ids": {"type": "array", "maxItems": 100, "items": {"type": ["number", "string"]}, "description": "Array of selected observation IDs to fetch (at most 100; split larger selections)."},
                    "orderBy": {"type": "string", "description": "date_desc (default), date_asc, or relevance (the order given)"},
                    "limit": {"type": "number", "description": "Max records"},
                    "project": {"type": "string", "description": "Project name (default: this checkout)"}
                },
                "required": ["ids"],
                "additionalProperties": true
            },
            "annotations": {READ_ONLY: true}
        }),
        json!({
            "name": "get_tool_uses",
            "description": "Exceptional follow-up (raw tool I/O, rarely needed): fetch the ORIGINAL tool_input/tool_response for tool calls you already identified. Requires ids — run search/timeline/get_observations first and pass only the ids you actually need; these payloads are large and unsummarized. ids accept numeric tool event ids or tool_use_id strings. Only available when raw tool capture is on (capture.raw_tool_events). Params: ids (required), limit, project, contentSessionId. At most 100 ids per call; split larger selections.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ids": {"type": "array", "maxItems": 100, "items": {"type": ["number", "string"]}, "description": "Tool-use ids to fetch (required, at most 100)."},
                    "limit": {"type": "number", "description": "Max rows to return (default 100, max 200)"},
                    "project": {"type": "string", "description": "Filter by project name"},
                    "contentSessionId": {"type": "string", "description": "Filter to one content session"}
                },
                "required": ["ids"],
                "additionalProperties": true
            },
            "annotations": {READ_ONLY: true}
        }),
        json!({
            "name": "save_memory",
            "description": "Save an explicit durable note, decision, correction or handoff into memory. Use this for your own note taking after searching memory for duplicates. Include project when the note belongs to a specific project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Durable memory text."},
                    "title": {"type": "string", "description": "Concise searchable title."},
                    "project": {"type": "string", "description": "Project name (e.g. repository folder name), not a filesystem path; defaults to the active checkout."},
                    "metadata": {"type": "object", "additionalProperties": true, "description": "Optional provenance or source metadata."},
                    "expires_at": {"type": "string", "description": "Optional last day (YYYY-MM-DD, UTC) the note is shown in search and session context, for facts that stop being true (a freeze, a temporary workaround). Omit for a note that does not expire."}
                },
                "required": ["text"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "session_start_context",
            "description": "Render the exact SessionStart context for a project: the same text hooks inject at startup. Params: project OR projects, full.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "Project name"},
                    "projects": {"oneOf": [{"type": "array", "items": {"type": "string"}}, {"type": "string"}], "description": "Project chain for context injection. Array or comma-separated string; last project is treated as primary."},
                    "full": {"type": "boolean", "description": "When true, show every observation's narrative and a larger budget instead of the configured limits"}
                },
                "additionalProperties": false
            },
            "annotations": {READ_ONLY: true}
        }),
    ]
}

/// Runs one tool. Unknown tools are an error result.
pub fn call_tool(ctx: &ToolContext, name: &str, args: &Value) -> ToolResult {
    let empty = Map::new();
    let args = args.as_object().unwrap_or(&empty);
    let r = match name {
        "important_workflow" => Ok(important_workflow()),
        "search" => search(ctx, args),
        "timeline" => timeline(ctx, args),
        "get_observations" => get_observations(ctx, args),
        "get_tool_uses" => get_tool_uses(ctx, args),
        "save_memory" => save_memory(ctx, args),
        "session_start_context" => session_start_context(ctx, args),
        other => Err(format!("Unknown tool: {other}")),
    };
    r.unwrap_or_else(ToolResult::err)
}

fn important_workflow() -> ToolResult {
    ToolResult::ok(
        "# Smart Search (Default)

Use the three-step memory search workflow. Reason about the index and timeline before selecting full details.

**3-Layer Pattern (ALWAYS follow this):**

1. **Search** - Get index of results with IDs
   `search(query=\"...\", limit=20, project=\"...\")`
   Returns: Table with IDs, titles, dates (~50-100 tokens/result)

2. **Timeline** - Get context around interesting results
   `timeline(anchor=<ID>, depth_before=3, depth_after=3)`
   Returns: Chronological context showing what was happening

3. **Fetch** - Get selected details ONLY for relevant IDs
   `get_observations(ids=[...])`  # ALWAYS batch for 2+ items
   Returns: Selected useful fields, with any shortening marked (~500-1000 tokens/result)

**Exceptional follow-up: raw tool I/O** - Last resort, when the observation summary does not answer the question
   `get_tool_uses(ids=[...])`
   Returns: The original tool_input / tool_response bodies (UNSUMMARIZED — can be thousands of tokens each)

**Why:** an index row is ~50-100 tokens, about a tenth of a ~500-1,000-token record, so filtering decides how many records you fetch, not their size. Never fetch full details without filtering first, and never reach for raw tool I/O before the three-step workflow.",
    )
}

/// Builds a search request from the tool's arguments (shared with the CLI).
pub fn search_request(
    ctx: &ToolContext,
    args: &Map<String, Value>,
) -> Result<SearchRequest, String> {
    let query = str_arg(args, &["query"]);
    let mut filters = Filters::new(ctx.scope(args));
    let mut obs_types = list_arg(args, &["obs_type"]);
    let types = list_arg(args, &["type"]);
    let mut categories = Categories::ALL;
    if !types.is_empty() {
        const CATS: &[&str] = &["all", "observations", "sessions", "prompts"];
        if types.iter().all(|t| CATS.contains(&t.as_str())) {
            if !types.iter().any(|t| t == "all") {
                categories = Categories {
                    observations: types.iter().any(|t| t == "observations"),
                    summaries: types.iter().any(|t| t == "sessions"),
                    prompts: types.iter().any(|t| t == "prompts"),
                };
            }
        } else {
            // A type that is not a category filters observations by type.
            for t in types {
                if !obs_types.contains(&t) {
                    obs_types.push(t);
                }
            }
            categories = Categories {
                observations: true,
                summaries: false,
                prompts: false,
            };
        }
    }
    filters.obs_types = obs_types;
    filters.concepts = list_arg(args, &["concepts", "concept"]);
    filters.files = match args.get("filePath") {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        _ => list_arg(args, &["files"]),
    };
    if let Some(s) = str_arg(args, &["dateStart", "date_start", "date_from"]) {
        filters.date_start = Some(cmr_search::filters::parse_date_bound(&s, false)?);
    }
    if let Some(s) = str_arg(args, &["dateEnd", "date_end", "date_to"]) {
        filters.date_end = Some(cmr_search::filters::parse_date_bound(&s, true)?);
    }
    filters.include_expired = bool_arg(args, "include_expired");
    let order = match str_arg(args, &["orderBy"]) {
        Some(o) => OrderBy::parse(&o).ok_or_else(|| {
            format!("orderBy must be relevance, date_desc or date_asc, not {o:?}")
        })?,
        None => OrderBy::Relevance,
    };
    let limit = int_arg(args, "limit")?.unwrap_or(20);
    let offset = int_arg(args, "offset")?.unwrap_or(0);
    if !(1..=500).contains(&limit) {
        return Err("limit must be from 1 to 500".into());
    }
    if offset < 0 {
        return Err("offset must not be negative".into());
    }
    let mut req = SearchRequest::new(query, filters);
    req.categories = categories;
    req.order = order;
    req.limit = limit as usize;
    req.offset = offset as usize;
    Ok(req)
}

fn search(ctx: &ToolContext, args: &Map<String, Value>) -> Result<ToolResult, String> {
    let req = search_request(ctx, args)?;
    let store = ctx.store()?;
    let embedder = ctx.embedder();
    let reranker = ctx.reranker();
    let mut searcher = Searcher::new(store.db(), embedder.as_deref());
    searcher.reranker = reranker.as_deref();
    searcher.options = ctx.search_options();
    let res = searcher.search(&req)?;
    let text = search_index(
        &res,
        req.query.as_deref().unwrap_or(""),
        req.order,
        req.limit,
        &ctx.mode,
        &ctx.cwd,
        ctx.home(),
    );
    Ok(ToolResult::ok(bounded(&text, MAX_TEXT_BYTES, SHORTENED)))
}

fn parse_anchor(v: &Value) -> Result<Anchor, String> {
    match v {
        Value::Number(n) => match n.as_i64() {
            Some(id) if id > 0 => Ok(Anchor::Observation(id)),
            _ => Err("Invalid observation anchor: must be a positive safe integer".into()),
        },
        Value::String(s) => {
            let t = s.trim();
            let digits = t.trim_start_matches('#');
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                return match digits.parse::<i64>() {
                    Ok(id) if id > 0 => Ok(Anchor::Observation(id)),
                    _ => Err("Invalid observation anchor: must be a positive safe integer".into()),
                };
            }
            if let Some(rest) = digits.strip_prefix('S') {
                return match rest.parse::<i64>() {
                    Ok(id) if id > 0 => Ok(Anchor::Session(id)),
                    _ => Err(
                        "Invalid session anchor: must be S followed by a positive safe integer"
                            .into(),
                    ),
                };
            }
            cmr_search::filters::parse_date_bound(t, false)
                .map(|_| Anchor::Time(t.to_string()))
                .map_err(|_| format!("Invalid timestamp: {t}"))
        }
        _ => Err(
            "Invalid anchor: must be observation ID (number), session ID (e.g., \"S123\"), or ISO timestamp"
                .into(),
        ),
    }
}

fn depth(args: &Map<String, Value>, key: &str) -> Result<usize, String> {
    match int_arg(args, key) {
        Ok(None) => Ok(10),
        Ok(Some(d)) if d < 0 => Err(
            "Invalid timeline depth: depth_before and depth_after must be non-negative safe integers"
                .into(),
        ),
        Ok(Some(d)) if d as usize > MAX_DEPTH => Err(format!(
            "Invalid timeline depth: depth_before and depth_after must be at most {MAX_DEPTH}"
        )),
        Ok(Some(d)) => Ok(d as usize),
        Err(_) => Err(
            "Invalid timeline depth: depth_before and depth_after must be non-negative safe integers"
                .into(),
        ),
    }
}

fn timeline(ctx: &ToolContext, args: &Map<String, Value>) -> Result<ToolResult, String> {
    let before = match depth(args, "depth_before") {
        Ok(d) => d,
        Err(e) => return Ok(ToolResult::err(e)),
    };
    let after = match depth(args, "depth_after") {
        Ok(d) => d,
        Err(e) => return Ok(ToolResult::err(e)),
    };
    let anchor_arg = args
        .get("anchor")
        .filter(|v| !v.is_null() && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true));
    let query = str_arg(args, &["query"]);
    match (anchor_arg, &query) {
        (None, None) => {
            return Ok(ToolResult::err(
                "Error: Must provide either \"anchor\" or \"query\" parameter",
            ))
        }
        (Some(_), Some(_)) => return Ok(ToolResult::err(
            "Error: Cannot provide both \"anchor\" and \"query\" parameters. Use one or the other.",
        )),
        _ => {}
    }
    let scope = ctx.scope(args);
    let store = ctx.store()?;
    let db = store.db();
    let (anchor, epoch) = if let Some(q) = &query {
        let embedder = ctx.embedder();
        let reranker = ctx.reranker();
        let mut searcher = Searcher::new(db, embedder.as_deref());
        searcher.reranker = reranker.as_deref();
        searcher.options = ctx.search_options();
        let mut req = SearchRequest::new(Some(q.clone()), Filters::new(scope.clone()));
        req.categories = Categories {
            observations: true,
            summaries: false,
            prompts: false,
        };
        req.limit = 1;
        let res = searcher.search(&req)?;
        let Some(top) = res.observations.first() else {
            return Ok(ToolResult::ok(format!(
                "No observations found matching \"{q}\". Try a different search query."
            )));
        };
        (Anchor::Observation(top.id), top.created_at_epoch)
    } else {
        let anchor = match parse_anchor(anchor_arg.expect("checked")) {
            Ok(a) => a,
            Err(e) => return Ok(ToolResult::err(e)),
        };
        match &anchor {
            Anchor::Observation(id) => {
                match db
                    .observations_by_ids(&[*id], &scope)
                    .map_err(|e| e.to_string())?
                    .first()
                {
                    Some(o) => (anchor.clone(), o.created_at_epoch),
                    None => return Ok(ToolResult::err(format!("Observation #{id} not found"))),
                }
            }
            Anchor::Session(id) => {
                match db
                    .summaries_by_ids(&[*id], &scope)
                    .map_err(|e| e.to_string())?
                    .first()
                {
                    Some(s) => (anchor.clone(), s.created_at_epoch),
                    None => return Ok(ToolResult::err(format!("Session #{id} not found"))),
                }
            }
            Anchor::Time(t) => {
                let e = cmr_search::filters::parse_date_bound(t, false)?;
                (anchor.clone(), e)
            }
        }
    };
    let items = items_around(&db, &scope, &anchor, epoch, before, after)?;
    if items.is_empty() {
        return Ok(ToolResult::ok(match &query {
            Some(q) => format!(
                "Found observation matching \"{q}\", but no timeline context available ({before} records before, {after} records after)."
            ),
            None => format!(
                "No context found around anchor ({before} records before, {after} records after)"
            ),
        }));
    }
    let text = timeline_text(
        &items,
        &anchor,
        query.as_deref(),
        before,
        after,
        &ctx.mode,
        &ctx.cwd,
        ctx.home(),
    );
    Ok(ToolResult::ok(bounded(&text, MAX_TEXT_BYTES, SHORTENED)))
}

/// Numeric ids from a list of numbers and strings (`12`, `"12"`, `"#12"`).
fn ids_arg(args: &Map<String, Value>) -> Result<Vec<Value>, String> {
    match args.get("ids") {
        Some(Value::Array(a)) if !a.is_empty() => {
            if a.len() > 100 {
                return Err(
                    "At most 100 ids per call; split larger selections across several calls."
                        .into(),
                );
            }
            Ok(a.clone())
        }
        _ => Err("ids is required: a non-empty array of ids".into()),
    }
}

fn get_observations(ctx: &ToolContext, args: &Map<String, Value>) -> Result<ToolResult, String> {
    let raw = match ids_arg(args) {
        Ok(r) => r,
        Err(e) => return Ok(ToolResult::err(e)),
    };
    let mut ids = Vec::new();
    for v in raw {
        let id = match &v {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().trim_start_matches('#').parse::<i64>().ok(),
            _ => None,
        };
        match id {
            Some(id) if id > 0 => ids.push(id),
            _ => {
                return Ok(ToolResult::err(format!(
                    "Invalid id {v}: get_observations takes numeric observation IDs only; never pass S/P IDs."
                )))
            }
        }
    }
    let order = match str_arg(args, &["orderBy"]).as_deref() {
        None | Some("date_desc") => OrderBy::DateDesc,
        Some("date_asc") => OrderBy::DateAsc,
        Some("relevance") => OrderBy::Relevance,
        Some(o) => {
            return Ok(ToolResult::err(format!(
                "orderBy must be date_desc, date_asc or relevance, not {o:?}"
            )))
        }
    };
    let limit = int_arg(args, "limit")?.map(|l| l.max(1) as usize);
    let store = ctx.store()?;
    let db = store.db();
    let mut obs = db
        .observations_by_ids(&ids, &ctx.scope(args))
        .map_err(|e| e.to_string())?;
    match order {
        OrderBy::DateDesc => obs.sort_by(|a, b| {
            b.created_at_epoch
                .cmp(&a.created_at_epoch)
                .then(b.id.cmp(&a.id))
        }),
        OrderBy::DateAsc => obs.sort_by(|a, b| {
            a.created_at_epoch
                .cmp(&b.created_at_epoch)
                .then(a.id.cmp(&b.id))
        }),
        OrderBy::Relevance => {}
    }
    if let Some(l) = limit {
        obs.truncate(l);
    }
    let fetched: Vec<i64> = obs.iter().map(|o| o.id).collect();
    let _ = db.bump_relevance(&fetched);
    // Asking for an observation's details is a use of it: an ACT-R
    // re-confirmation (design 4.11). Search hits and context rows are not.
    if ctx.config.context.reinforce_on_fetch {
        let _ = db.reinforce_observations(&fetched, cmr_storage::now_ms());
    }
    Ok(ToolResult::ok(bounded(
        &observation_details(&obs),
        MAX_OBSERVATION_TEXT_BYTES,
        SHORTENED,
    )))
}

fn get_tool_uses(ctx: &ToolContext, args: &Map<String, Value>) -> Result<ToolResult, String> {
    let raw = match ids_arg(args) {
        Ok(r) => r,
        Err(e) => return Ok(ToolResult::err(e)),
    };
    let refs: Vec<String> = raw
        .iter()
        .filter_map(|v| match v {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            _ => None,
        })
        .collect();
    let limit = int_arg(args, "limit")?.unwrap_or(100).clamp(1, 200) as usize;
    let store = ctx.store()?;
    let mut events = store
        .db()
        .tool_events_by_refs(&refs, &ctx.scope(args), limit)
        .map_err(|e| e.to_string())?;
    if let Some(sid) = str_arg(args, &["contentSessionId"]) {
        let session = store
            .db()
            .session_by_content_id(cmr_storage::DEFAULT_PLATFORM, &sid)
            .map_err(|e| e.to_string())?;
        events.retain(|e| session.as_ref().is_some_and(|s| s.id == e.session_id));
    }
    let mut text = tool_uses_text(&events);
    if events.is_empty() && !ctx.config.capture.raw_tool_events {
        text.push_str("\nRaw tool events are not stored: capture.raw_tool_events is off.");
    }
    Ok(ToolResult::ok(bounded(&text, MAX_TEXT_BYTES, SHORTENED)))
}

fn save_memory(ctx: &ToolContext, args: &Map<String, Value>) -> Result<ToolResult, String> {
    let Some(text) = args.get("text").and_then(Value::as_str) else {
        return Ok(ToolResult::err("save_memory: \"text\" is required"));
    };
    // Same privacy rules as the hooks: tags stripped, secrets redacted,
    // before anything is stored.
    let text = ctx.redactor.clean_text(text).trim().to_string();
    if text.is_empty() {
        return Ok(ToolResult::err(
            "Not saved: the memory text is empty (or entirely private).",
        ));
    }
    let checkout = ctx.checkout();
    let project = str_arg(args, &["project"])
        .or_else(|| {
            args.get("metadata")
                .and_then(|m| m.get("project"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .map(|p| {
            // A path names the project its directory belongs to.
            if Path::new(&p).is_absolute() {
                project_for(Path::new(&p)).primary
            } else {
                p
            }
        })
        .unwrap_or_else(|| checkout.primary.clone());
    let excluded = &ctx.config.capture.excluded_projects;
    if is_excluded(excluded, &project, Path::new(&project))
        || (project == checkout.primary && is_excluded(excluded, &project, &ctx.cwd))
    {
        return Ok(ToolResult::err(
            "Not saved: this project is excluded by capture.excluded_projects.",
        ));
    }
    let title = match str_arg(args, &["title"]) {
        Some(t) => ctx.redactor.clean_text(&t),
        None => {
            let head: String = text.chars().take(60).collect();
            let head = head.trim().to_string();
            if text.chars().count() > 60 {
                format!("{head}...")
            } else {
                head
            }
        }
    };
    let metadata = args
        .get("metadata")
        .filter(|m| m.is_object())
        .map(|m| ctx.redactor.clean_json(m));
    let expires_at = match str_arg(args, &["expires_at", "expiresAt", "expiration_date"]) {
        Some(d) => match cmr_storage::parse_expiry(&d) {
            Ok(d) => Some(d),
            Err(_) => {
                return Ok(ToolResult::err(format!(
                    "Not saved: expires_at must be a date as YYYY-MM-DD, not {d:?}."
                )))
            }
        },
        None => None,
    };
    let store = ctx.store()?;
    let db = store.db();
    let (session, _) = db
        .get_or_create_session(&NewSession {
            content_session_id: format!("manual-{project}"),
            platform_source: Some("manual".into()),
            project: project.clone(),
            cwd: Some(ctx.cwd.display().to_string()),
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
    let stored = db
        .insert_observation(&NewObservation {
            memory_session_id: session.memory_session_id.clone(),
            project: project.clone(),
            obs_type: "discovery".into(),
            title: Some(title.clone()),
            subtitle: Some("Manual memory".into()),
            narrative: Some(text),
            generated_by: Some("manual".into()),
            metadata,
            expires_at: expires_at.clone(),
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
    let mut out = format!("Saved memory #{}: {title}. Project: {project}.", stored.id);
    if let Some(d) = &expires_at {
        out.push_str(&format!(" Shown until {d} (UTC)."));
    }
    if !stored.inserted {
        out.push_str(" Matched an existing note; counted as a repeat.");
    }
    // The worker embeds it in the background, if a model is set up.
    if cmr_core::runtime::worker_is_running(&ctx.data) {
        cmr_core::runtime::nudge_worker(&ctx.data);
    }
    Ok(ToolResult::ok(out))
}

fn session_start_context(
    ctx: &ToolContext,
    args: &Map<String, Value>,
) -> Result<ToolResult, String> {
    let mut projects = list_arg(args, &["projects"]);
    if projects.is_empty() {
        if let Some(p) = str_arg(args, &["project"]) {
            projects.push(p);
        }
    }
    let Some(primary) = projects.last().cloned() else {
        return Ok(ToolResult::err(
            "session_start_context: \"project\" or \"projects\" is required",
        ));
    };
    let mut all = vec![primary.clone()];
    all.extend(projects.iter().rev().skip(1).cloned());
    let project = ProjectContext {
        primary,
        all,
        root: ctx.cwd.clone(),
    };
    let (config, _) = Config::load(&ctx.data).map_err(|e| e.to_string())?;
    let mut config = config;
    if bool_arg(args, "full") {
        config.context.full_count = config.context.observations;
        config.context.max_chars = config.context.max_chars.max(100_000);
    }
    let env = cmr_hooks::HookEnv {
        data: ctx.data.clone(),
        mode: ctx.mode.clone(),
        redactor: Redactor::new(&config.privacy),
        config,
    };
    let store = ctx.store()?;
    let text = cmr_hooks::context_text(&env, store, &project)?;
    Ok(ToolResult::ok(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors() {
        assert_eq!(parse_anchor(&json!(12)).unwrap(), Anchor::Observation(12));
        assert_eq!(
            parse_anchor(&json!("#12")).unwrap(),
            Anchor::Observation(12)
        );
        assert_eq!(parse_anchor(&json!("S3")).unwrap(), Anchor::Session(3));
        assert_eq!(parse_anchor(&json!("#S3")).unwrap(), Anchor::Session(3));
        assert!(matches!(
            parse_anchor(&json!("2026-01-02")).unwrap(),
            Anchor::Time(_)
        ));
        assert!(parse_anchor(&json!("S0")).is_err());
        assert!(parse_anchor(&json!("nope")).is_err());
        assert!(parse_anchor(&json!(-1)).is_err());
    }

    #[test]
    fn every_tool_has_a_schema() {
        for d in definitions() {
            assert!(d["name"].is_string());
            assert_eq!(d["inputSchema"]["type"], "object");
        }
    }
}
