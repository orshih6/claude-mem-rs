//! CLI commands for people: status, search, show, timeline, sessions,
//! export, delete, config get/set, models, worker logs, and the MCP server.

use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::Duration;

use cmr_core::context::fmt_datetime;
use cmr_core::paths::DataDir;
use cmr_core::runtime::worker_is_running;
use cmr_core::{Config, Mode};
use cmr_mcp::{call_tool, ToolContext};
use cmr_search::models;
use cmr_storage::{now_ms, ProjectScope, Store};
use serde_json::{json, Map, Value};

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn cwd() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(err)
}

fn open(data: &DataDir) -> Result<Store, String> {
    data.ensure().map_err(err)?;
    Store::open(data.db_path()).map_err(err)
}

/// `--project`, else `--all`, else the current checkout.
fn scope_for(project: Option<&str>, all: bool) -> Result<ProjectScope, String> {
    Ok(match (project, all) {
        (Some(p), _) => ProjectScope::one(p),
        (None, true) => ProjectScope::All,
        (None, false) => cmr_core::project::project_for(&cwd()?).scope(),
    })
}

pub fn mcp(data: DataDir) -> Result<(), String> {
    let ctx = ToolContext::load(data, cwd()?)?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    if let Some(remote) = cmr_core::runtime::RemoteWorker::from_config(&ctx.config)? {
        return mcp_remote(&ctx, &remote, stdin.lock(), stdout.lock());
    }
    cmr_mcp::serve(&ctx, stdin.lock(), stdout.lock()).map_err(err)
}

/// Remote mode: `tools/call` goes to the shared worker with this
/// checkout's project; the arguments are cleaned (tags, secrets) here
/// first. Everything else is answered locally.
fn mcp_remote(
    ctx: &ToolContext,
    remote: &cmr_core::runtime::RemoteWorker,
    input: impl BufRead,
    mut output: impl std::io::Write,
) -> Result<(), String> {
    let project = ctx.checkout();
    let project = json!({
        "primary": project.primary,
        "all": project.all,
        "root": project.root.display().to_string(),
    });
    for line in input.lines() {
        let line = line.map_err(err)?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                let e = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}});
                writeln!(output, "{e}").map_err(err)?;
                output.flush().map_err(err)?;
                continue;
            }
        };
        let response = if msg["method"] == "tools/call" {
            let mut msg = msg.clone();
            if let Some(args) = msg.pointer_mut("/params/arguments") {
                *args = ctx.redactor.clean_json(args);
            }
            let body = json!({
                "cwd": ctx.cwd.display().to_string(),
                "project": project,
                "message": msg,
            })
            .to_string();
            match remote.request("POST", "/api/v1/mcp", Some(&body), Duration::from_secs(60)) {
                Ok((200, text)) => serde_json::from_str::<Value>(&text).ok(),
                Ok((204, _)) => None,
                Ok((code, text)) => Some(json!({
                    "jsonrpc": "2.0", "id": msg["id"],
                    "error": {"code": -32603, "message": format!("remote worker: HTTP {code}: {}", text.chars().take(200).collect::<String>())}
                })),
                Err(e) => Some(json!({
                    "jsonrpc": "2.0", "id": msg["id"],
                    "error": {"code": -32603, "message": format!("remote worker unreachable: {e}")}
                })),
            }
        } else {
            cmr_mcp::handle(ctx, &msg)
        };
        if let Some(r) = response {
            writeln!(output, "{r}").map_err(err)?;
            output.flush().map_err(err)?;
        }
    }
    Ok(())
}

pub struct SearchArgs {
    pub query: Vec<String>,
    pub project: Option<String>,
    pub kind: Option<String>,
    pub obs_type: Option<String>,
    pub concepts: Option<String>,
    pub files: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub order: Option<String>,
    pub limit: usize,
    pub offset: usize,
    pub include_expired: bool,
}

pub fn search(data: DataDir, a: SearchArgs) -> Result<(), String> {
    let ctx = ToolContext::load(data, cwd()?)?;
    let mut args = Map::new();
    let q = a.query.join(" ");
    if !q.trim().is_empty() {
        args.insert("query".into(), json!(q));
    }
    for (k, v) in [
        ("project", a.project),
        ("type", a.kind),
        ("obs_type", a.obs_type),
        ("concepts", a.concepts),
        ("files", a.files),
        ("dateStart", a.since),
        ("dateEnd", a.until),
        ("orderBy", a.order),
    ] {
        if let Some(v) = v {
            args.insert(k.into(), json!(v));
        }
    }
    args.insert("limit".into(), json!(a.limit));
    args.insert("offset".into(), json!(a.offset));
    if a.include_expired {
        args.insert("include_expired".into(), json!(true));
    }
    let r = call_tool(&ctx, "search", &Value::Object(args));
    if r.is_error {
        return Err(r.text);
    }
    println!("{}", r.text);
    Ok(())
}

pub fn timeline(
    data: DataDir,
    anchor: Option<String>,
    query: Option<String>,
    project: Option<String>,
    before: usize,
    after: usize,
) -> Result<(), String> {
    let ctx = ToolContext::load(data, cwd()?)?;
    let mut args = json!({"depth_before": before, "depth_after": after});
    if let Some(a) = anchor {
        args["anchor"] = json!(a);
    }
    if let Some(q) = query {
        args["query"] = json!(q);
    }
    if let Some(p) = project {
        args["project"] = json!(p);
    }
    let r = call_tool(&ctx, "timeline", &args);
    if r.is_error {
        return Err(r.text);
    }
    println!("{}", r.text);
    Ok(())
}

/// `12` / `#12` an observation, `S12` a summary, `P12` a prompt.
pub fn show(data: DataDir, id: &str, as_json: bool) -> Result<(), String> {
    let store = open(&data)?;
    let db = store.db();
    let t = id.trim().trim_start_matches('#');
    let (kind, num) = match t.chars().next() {
        Some('S') | Some('s') => ('S', &t[1..]),
        Some('P') | Some('p') => ('P', &t[1..]),
        _ => ('O', t),
    };
    let num: i64 = num
        .parse()
        .map_err(|_| format!("not a record id: {id} (use 12, S12 or P12)"))?;
    let missing = || format!("{id}: no such record");
    let value = match kind {
        'S' => serde_json::to_value(db.summary(num).map_err(err)?.ok_or_else(missing)?),
        'P' => serde_json::to_value(db.prompt(num).map_err(err)?.ok_or_else(missing)?),
        _ => serde_json::to_value(db.observation(num).map_err(err)?.ok_or_else(missing)?),
    }
    .map_err(err)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&value).map_err(err)?);
        return Ok(());
    }
    match kind {
        'O' => {
            let o = db.observation(num).map_err(err)?.ok_or_else(missing)?;
            println!("{}", cmr_search::format::observation_details(&[o]));
        }
        'S' => {
            let s = db.summary(num).map_err(err)?.ok_or_else(missing)?;
            println!(
                "#S{} ({}) {}",
                s.id,
                s.project,
                fmt_datetime(s.created_at_epoch)
            );
            for (label, v) in [
                ("Request", &s.request),
                ("Investigated", &s.investigated),
                ("Learned", &s.learned),
                ("Completed", &s.completed),
                ("Next steps", &s.next_steps),
                ("Notes", &s.notes),
            ] {
                if let Some(v) = v.as_deref().filter(|v| !v.trim().is_empty()) {
                    println!("{label}: {v}");
                }
            }
        }
        _ => {
            let p = db.prompt(num).map_err(err)?.ok_or_else(missing)?;
            println!(
                "#P{} turn {} {}",
                p.id,
                p.prompt_number,
                fmt_datetime(p.created_at_epoch)
            );
            println!("{}", p.prompt_text.as_deref().unwrap_or("(private)"));
        }
    }
    Ok(())
}

pub fn sessions(
    data: DataDir,
    project: Option<String>,
    all: bool,
    limit: usize,
) -> Result<(), String> {
    let store = open(&data)?;
    let db = store.db();
    let scope = scope_for(project.as_deref(), all)?;
    let list = db.recent_sessions(&scope, limit, None).map_err(err)?;
    if list.is_empty() {
        println!("no sessions");
        return Ok(());
    }
    println!("ID\tSTARTED\tPROJECT\tSTATUS\tOBS\tTITLE");
    for s in list {
        let n = db
            .observations_for_session(&s.memory_session_id)
            .map(|v| v.len())
            .unwrap_or(0);
        let title = s
            .custom_title
            .clone()
            .or(s.user_prompt.clone())
            .unwrap_or_default()
            .replace('\n', " ");
        let title: String = title.chars().take(70).collect();
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            s.id,
            fmt_datetime(s.started_at_epoch),
            s.project,
            s.status.as_str(),
            n,
            title
        );
    }
    Ok(())
}

/// Every record in scope as one JSON document.
pub fn export(
    data: DataDir,
    project: Option<String>,
    all: bool,
    out: Option<PathBuf>,
) -> Result<(), String> {
    let store = open(&data)?;
    let db = store.db();
    let scope = scope_for(project.as_deref(), all)?;
    const MAX: usize = usize::MAX >> 1;
    let sessions = db.recent_sessions(&scope, MAX, None).map_err(err)?;
    let observations = db
        .recent_observations(&scope, &[], MAX, None)
        .map_err(err)?;
    let summaries = db.recent_summaries(&scope, MAX, None).map_err(err)?;
    let prompts = db.recent_prompts(&scope, MAX).map_err(err)?;
    let doc = json!({
        "format": "cmr-export",
        "version": 1,
        "cmr_version": cmr_core::VERSION,
        "exported_at_epoch": now_ms(),
        "scope": match &scope {
            ProjectScope::All => json!("all"),
            ProjectScope::Projects { keys, .. } => json!(keys),
        },
        "sessions": sessions,
        "observations": observations,
        "summaries": summaries,
        "prompts": prompts,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(err)?;
    match out {
        Some(p) => {
            cmr_core::paths::write_private(&p, &text).map_err(err)?;
            eprintln!(
                "exported {} session(s), {} observation(s), {} summary(ies), {} prompt(s) to {}",
                sessions.len(),
                observations.len(),
                summaries.len(),
                prompts.len(),
                p.display()
            );
        }
        None => println!("{text}"),
    }
    Ok(())
}

pub enum DeleteTarget {
    Observation(i64),
    Summary(i64),
    Prompt(i64),
    Session(String),
    Project(String),
    All,
}

pub fn delete(data: DataDir, target: DeleteTarget, yes: bool) -> Result<(), String> {
    let store = open(&data)?;
    let db = store.db();
    let needs_yes = matches!(target, DeleteTarget::Project(_) | DeleteTarget::All);
    if needs_yes && !yes {
        return Err("this deletes many records and cannot be undone; add --yes".into());
    }
    let (report, compact) = match target {
        DeleteTarget::Observation(id) => (db.delete_observation_report(id).map_err(err)?, false),
        DeleteTarget::Summary(id) => (db.delete_summary_report(id).map_err(err)?, false),
        DeleteTarget::Prompt(id) => (db.delete_prompt(id).map_err(err)?, false),
        DeleteTarget::Session(s) => {
            // A row id, or Claude Code's session id.
            let row = match s.parse::<i64>() {
                Ok(id) => db.session(id).map_err(err)?,
                Err(_) => db
                    .session_by_content_id(cmr_storage::DEFAULT_PLATFORM, &s)
                    .map_err(err)?,
            };
            let row = row.ok_or_else(|| format!("no session {s}"))?;
            (db.delete_session_report(row.id).map_err(err)?, false)
        }
        DeleteTarget::Project(p) => (db.delete_project(&p).map_err(err)?, true),
        DeleteTarget::All => (db.delete_everything().map_err(err)?, true),
    };
    if report.total() == 0 {
        return Err("nothing matched; nothing was deleted".into());
    }
    println!(
        "deleted: {} session(s), {} observation(s), {} summary(ies), {} prompt(s), {} tool event(s), {} queue item(s), {} vector(s)",
        report.sessions,
        report.observations,
        report.summaries,
        report.prompts,
        report.tool_events,
        report.queue_items,
        report.embeddings
    );
    if compact {
        db.compact().map_err(err)?;
        println!("database compacted");
    }
    Ok(())
}

fn toml_path<'a>(v: &'a toml::Value, key: &str) -> Option<&'a toml::Value> {
    key.split('.').try_fold(v, |cur, part| cur.get(part))
}

pub fn config_get(data: DataDir, key: &str) -> Result<(), String> {
    let (cfg, _) = Config::load(&data).map_err(err)?;
    let v = toml::Value::try_from(&cfg).map_err(err)?;
    let found = toml_path(&v, key).ok_or_else(|| format!("no setting {key}"))?;
    match found {
        toml::Value::String(s) => println!("{s}"),
        toml::Value::Table(_) => print!("{}", toml::to_string_pretty(found).map_err(err)?),
        other => println!("{other}"),
    }
    Ok(())
}

/// Sets one key in config.toml, keeping the file's comments and layout.
/// The value is read as TOML (`30`, `true`, `["a", "b"]`), else as a
/// string. The result must load, or nothing is written.
pub fn config_set(data: DataDir, key: &str, value: &str) -> Result<(), String> {
    let path = data.config_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(err(e)),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(err)?;
    let parsed: toml_edit::Value = format!("v = {value}")
        .parse::<toml_edit::DocumentMut>()
        .ok()
        .and_then(|d| d.get("v").and_then(|i| i.as_value()).cloned())
        .unwrap_or_else(|| toml_edit::Value::from(value));
    let parts: Vec<&str> = key.split('.').collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return Err("use section.key, for example provider.chain".into());
    }
    let mut table = doc.as_table_mut();
    for p in &parts[..parts.len() - 1] {
        let entry = table
            .entry(p)
            .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
        table = entry
            .as_table_mut()
            .ok_or_else(|| format!("{p} is not a section"))?;
    }
    table[parts[parts.len() - 1]] = toml_edit::Item::Value(parsed);
    let new_text = doc.to_string();
    // Validate before writing.
    let tmp = path.with_extension("toml.new");
    data.ensure().map_err(err)?;
    std::fs::write(&tmp, &new_text).map_err(err)?;
    if let Err(e) = Config::load_from(&tmp, &[]) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("not saved: {e}"));
    }
    std::fs::rename(&tmp, &path).map_err(err)?;
    println!(
        "{key} = {} (in {})",
        toml_path_display(&new_text, key),
        path.display()
    );
    if worker_is_running(&data) {
        println!("restart the worker to apply it: cmr worker restart");
    }
    Ok(())
}

fn toml_path_display(text: &str, key: &str) -> String {
    toml::from_str::<toml::Value>(text)
        .ok()
        .and_then(|v| toml_path(&v, key).map(|x| x.to_string()))
        .unwrap_or_default()
}

pub fn models_list(data: DataDir) -> Result<(), String> {
    let (cfg, _) = Config::load(&data).map_err(err)?;
    for m in models::MODELS {
        let state = if models::is_installed(&data, m) {
            "fetched"
        } else {
            "not fetched"
        };
        println!(
            "{}\t{}\t{}\t{}\t{}",
            m.name,
            m.kind.as_str(),
            m.licence,
            state,
            models::model_dir(&data, m).display()
        );
    }
    println!(
        "search.embedder = {:?}, search.model = {:?}",
        cfg.search.embedder, cfg.search.model
    );
    println!(
        "search.reranker = {:?}, search.rerank_model = {:?}",
        cfg.search.reranker, cfg.search.rerank_model
    );
    Ok(())
}

#[cfg(feature = "fetch")]
pub fn models_fetch(data: DataDir, name: Option<String>) -> Result<(), String> {
    let (cfg, _) = Config::load(&data).map_err(err)?;
    let name = name.unwrap_or(cfg.search.model.clone());
    let spec = models::spec(&name).ok_or_else(|| format!("unknown model {name}"))?;
    println!(
        "fetching {} ({}) from https://huggingface.co/{} at revision {}",
        spec.name, spec.licence, spec.repo, spec.revision
    );
    let dir = models::fetch(&data, spec, |line| println!("  {line}"))?;
    println!("installed in {}", dir.display());
    match spec.kind {
        models::ModelKind::Embedder => println!(
            "the worker adds vectors to existing records in the background (cmr worker restart)"
        ),
        models::ModelKind::Reranker => {
            println!("search uses it from now on (the worker after `cmr worker restart`)")
        }
    }
    Ok(())
}

#[cfg(not(feature = "fetch"))]
pub fn models_fetch(_data: DataDir, _name: Option<String>) -> Result<(), String> {
    Err("this build has no `fetch` feature".into())
}

pub fn models_verify(data: DataDir, name: Option<String>) -> Result<(), String> {
    let (cfg, _) = Config::load(&data).map_err(err)?;
    let name = name.unwrap_or(cfg.search.model);
    let spec = models::spec(&name).ok_or_else(|| format!("unknown model {name}"))?;
    models::verify(&data, spec)?;
    println!("{}: every file matches its pinned SHA-256", spec.name);
    Ok(())
}

/// One line about search for `status` and `doctor`.
pub fn search_line(data: &DataDir, cfg: &Config, store: &Store) -> String {
    let model = models::configured_model_id(&cfg.search);
    let vectors = model
        .as_deref()
        .and_then(|m| {
            store
                .db()
                .embedding_counts()
                .ok()?
                .into_iter()
                .find(|(x, _)| x == m)
                .map(|(_, n)| n)
        })
        .unwrap_or(0);
    let missing = model
        .as_deref()
        .and_then(|m| store.db().count_missing_embeddings(m).ok())
        .unwrap_or(0);
    let state = match cfg.search.embedder.trim() {
        "off" => "keyword only (search.embedder = \"off\")".to_string(),
        "fake" => {
            format!("hybrid with the fake test embedder; {vectors} vector(s), {missing} waiting")
        }
        _ => match models::spec(&cfg.search.model) {
            Some(s) if models::is_installed(data, s) => format!(
                "hybrid (keyword + {}); {vectors} vector(s), {missing} waiting",
                s.name
            ),
            Some(s) => format!(
                "keyword only; model {} not fetched (cmr models fetch)",
                s.name
            ),
            None => format!("keyword only; unknown model {:?}", cfg.search.model),
        },
    };
    let rerank = models::load_reranker_note(data, &cfg.search);
    format!("search: {state}; {rerank}")
}

pub fn status(data: DataDir) -> Result<(), String> {
    let (cfg, _) = Config::load(&data).map_err(err)?;
    println!("data directory: {}", data.root().display());
    let store = open(&data)?;
    let db = store.db();
    let count = |t: &str| -> i64 {
        store
            .connection()
            .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
            .unwrap_or(0)
    };
    println!(
        "memory: {} session(s), {} observation(s), {} summary(ies), {} prompt(s)",
        count("sessions"),
        count("observations"),
        count("summaries"),
        count("user_prompts")
    );
    let checkout = cmr_core::project::project_for(&cwd()?);
    println!(
        "this project: {} ({} observation(s))",
        checkout.primary,
        db.count_observations(&checkout.scope()).unwrap_or(0)
    );
    let projects = db.projects().map_err(err)?;
    if !projects.is_empty() {
        let names: Vec<String> = projects.iter().take(10).map(|(p, _)| p.clone()).collect();
        println!(
            "projects: {}{}",
            names.join(", "),
            if projects.len() > 10 { ", ..." } else { "" }
        );
    }
    let q = db.queue_stats().map_err(err)?;
    println!(
        "queue: {} pending, {} processing, {} failed",
        q.pending, q.processing, q.failed
    );
    println!(
        "worker: {}",
        if worker_is_running(&data) {
            "running"
        } else {
            "not running (a hook starts it when there is work)"
        }
    );
    let chain = cmr_providers::build_chain(&cfg, &Mode::load(&data, &cfg.capture.mode));
    let names: Vec<String> = chain.entries.iter().map(|e| e.compressor.id()).collect();
    println!("providers: {}", names.join(" -> "));
    for n in chain.notes {
        println!("note: {n}");
    }
    println!("{}", search_line(&data, &cfg, &store));
    Ok(())
}

/// Prints the last `lines` lines of the worker log; with `follow`, keeps
/// printing new lines until interrupted.
pub fn worker_logs(data: DataDir, lines: usize, follow: bool) -> Result<(), String> {
    let path = data.worker_log_path();
    let mut f = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("no worker log yet ({})", path.display());
            return Ok(());
        }
        Err(e) => return Err(err(e)),
    };
    let len = f.metadata().map_err(err)?.len();
    // Read at most the last 4 MB.
    let start = len.saturating_sub(4 << 20);
    f.seek(SeekFrom::Start(start)).map_err(err)?;
    let mut text = String::new();
    f.read_to_string(&mut text).map_err(err)?;
    let all: Vec<&str> = text.lines().collect();
    for l in &all[all.len().saturating_sub(lines)..] {
        println!("{l}");
    }
    if !follow {
        return Ok(());
    }
    let mut reader = std::io::BufReader::new(f);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => std::thread::sleep(Duration::from_millis(300)),
            Ok(_) => print!("{line}"),
            Err(e) => return Err(err(e)),
        }
    }
}

pub fn import_claude_mem(
    data: DataDir,
    path: &std::path::Path,
    dry_run: bool,
) -> Result<(), String> {
    let (cfg, _) = Config::load(&data).map_err(err)?;
    let mut store = open(&data)?;
    let opts = cmr_import::Options {
        dry_run,
        privacy: cfg.privacy.clone(),
    };
    let r = cmr_import::import(&mut store, path, &opts).map_err(err)?;
    println!(
        "{} {} (claude-mem schema {})",
        if dry_run {
            "would import from"
        } else {
            "imported from"
        },
        r.source.display(),
        r.source_schema
            .map(|v| v.to_string())
            .unwrap_or_else(|| "unknown".into())
    );
    for (table, c) in &r.tables {
        println!(
            "  {table}: {} new, {} already here{}",
            c.imported,
            c.existing,
            if c.skipped > 0 {
                format!(", {} skipped", c.skipped)
            } else {
                String::new()
            }
        );
    }
    if r.placeholder_sessions > 0 {
        println!(
            "  {} placeholder session(s) for records whose session row was missing",
            r.placeholder_sessions
        );
    }
    if r.repaired > 0 {
        println!(
            "  {} row(s) from an earlier import had a redacted project, platform or other identifier restored",
            r.repaired
        );
    }
    println!(
        "  {} value(s) had a <private> block removed or a secret redacted on the way in",
        r.redacted
    );
    for n in &r.notes {
        println!("  note: {n}");
    }
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent().map(|p| p.to_path_buf()).unwrap_or_default()
    };
    let settings = cmr_import::settings_suggestions(&dir);
    if !settings.is_empty() {
        println!("claude-mem settings that differ from cmr's defaults; to keep them, run:");
        for s in settings {
            println!("  {s}");
        }
    }
    if !dry_run && r.imported_total() > 0 && worker_is_running(&data) {
        // The worker adds vectors for the new records when a model is set up.
        cmr_core::runtime::nudge_worker(&data);
    }
    Ok(())
}

pub fn backup(data: DataDir, file: Option<PathBuf>) -> Result<(), String> {
    let store = open(&data)?;
    let path = match file {
        Some(f) => f,
        None => {
            let dir = data.root().join("backups");
            std::fs::create_dir_all(&dir).map_err(err)?;
            let stamp = chrono_stamp();
            dir.join(format!("memory-{stamp}.db"))
        }
    };
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(err)?;
    }
    // VACUUM INTO writes a consistent, compacted copy while others read and write.
    store
        .connection()
        .execute("VACUUM INTO ?1", [path.display().to_string()])
        .map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    }
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    println!("wrote {} ({} KB)", path.display(), size / 1024);
    Ok(())
}

/// `2026-12-03T10:00:00.000Z`.
pub fn iso_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        ms.rem_euclid(1000)
    )
}

fn chrono_stamp() -> String {
    // UTC, sortable, no colons (works as a file name everywhere).
    let ms = now_ms();
    let secs = ms / 1000;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The viewer's link. Starts the worker if none runs (the viewer is served
/// by it).
pub fn viewer(data: DataDir, no_open: bool) -> Result<(), String> {
    let cfg = Config::load(&data).map_err(err)?.0;
    if let Some(remote) = cmr_core::runtime::RemoteWorker::from_config(&cfg)? {
        let base = remote.base.clone();
        println!(
            "http://{}:{}{base}/?token={}",
            remote.host, remote.port, remote.token
        );
        return Ok(());
    }
    if !worker_is_running(&data) {
        let exe = std::env::current_exe().map_err(err)?;
        cmr_hooks::spawn_worker(&data, &exe).map_err(err)?;
    }
    let mut info = None;
    for _ in 0..50 {
        if worker_is_running(&data) {
            info = cmr_core::runtime::WorkerInfo::read(&data);
            if info.is_some() {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let info = info.ok_or("the worker did not start; see `cmr worker logs`")?;
    let token = cmr_core::runtime::local_token(&data, &cfg).map_err(err)?;
    let host = match info.connect_host().as_str() {
        "::1" => "[::1]".to_string(),
        h => h.to_string(),
    };
    let url = format!("http://{host}:{}/?token={token}", info.port);
    println!("{url}");
    println!("The link holds the viewer's token: do not share it.");
    if !no_open {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(opener)
            .arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    Ok(())
}

/// Sets the expiry day of observations: `after` (last day shown), none
/// (`never`), or yesterday (hidden from now on).
pub fn expire(
    data: DataDir,
    ids: &[i64],
    after: Option<String>,
    never: bool,
) -> Result<(), String> {
    let day = if never {
        None
    } else {
        Some(match after {
            Some(d) => cmr_storage::parse_expiry(&d).map_err(err)?,
            None => cmr_storage::reinforce::iso_day(now_ms() - 86_400_000),
        })
    };
    let store = open(&data)?;
    let db = store.db();
    let mut missing = Vec::new();
    for &id in ids {
        if !db.set_observation_expiry(id, day.as_deref()).map_err(err)? {
            missing.push(id.to_string());
        }
    }
    let done = ids.len() - missing.len();
    match &day {
        None => println!("{done} observation(s) no longer expire"),
        Some(d) => println!("{done} observation(s) shown until {d} (UTC)"),
    }
    if !missing.is_empty() {
        return Err(format!("no observation with id {}", missing.join(", ")));
    }
    Ok(())
}

pub fn merge_project(data: DataDir, from: &str, into: &str) -> Result<(), String> {
    if from.trim().is_empty() || into.trim().is_empty() || from == into {
        return Err("give two different project names".into());
    }
    let store = open(&data)?;
    let n = store.db().merge_project(from, into).map_err(err)?;
    println!("{n} record(s) of {from} are now also read in {into}");
    Ok(())
}
