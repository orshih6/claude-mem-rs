//! Queue runners: claim an item, run it through the provider chain, store
//! the result in the same transaction that removes the item.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use cmr_core::config::OnQuota;
use cmr_core::jobs::{ObservationJob, ObservationPayload, SummaryJob, SummaryPayload};
use cmr_providers::{Observed, ProviderError, Summarized};
use cmr_storage::{
    now_ms, NewObservation, NewSummary, RetryPolicy, Session, Store, WorkItem, WorkKind,
};
use futures_util::FutureExt;

use crate::{log, WorkerState};

/// What the chain produced for an item.
enum Outcome {
    /// With the ids of the similar memories shown to the model, in order.
    Observed(Observed, String, Vec<i64>),
    Summarized(Summarized, String),
}

/// What to do with an item the chain could not finish.
enum Failure {
    /// Every usable provider is paused: give the item back until then.
    Release(i64),
    /// Counts as an attempt (backoff, then failed).
    Fail(String),
    /// Mark failed now (quota with `on_quota = "discard"`).
    Discard(String),
}

/// Runs DB work off the async threads.
pub async fn with_db<T: Send + 'static>(
    state: &Arc<WorkerState>,
    f: impl FnOnce(&mut Store) -> cmr_storage::Result<T> + Send + 'static,
) -> cmr_storage::Result<T> {
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        let mut store = db.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut store)
    })
    .await
    .map_err(|e| cmr_storage::Error::Invalid(format!("db task: {e}")))?
}

pub async fn run_loop(state: Arc<WorkerState>, n: usize) {
    let owner = format!("{}-{n}", std::process::id());
    let lease_ms = state.config.queue.lease_secs.max(10) * 1000;
    let mut shutdown = state.shutdown.subscribe();
    loop {
        if *shutdown.borrow() {
            break;
        }
        let o = owner.clone();
        let item = match with_db(&state, move |s| s.db().claim_next(&o, now_ms(), lease_ms)).await {
            Ok(i) => i,
            Err(e) => {
                log(&format!("runner {n}: claim failed: {e}"));
                None
            }
        };
        let Some(item) = item else {
            // Sleep until nudged, until the next delayed item is due, or 5 s.
            let next = with_db(&state, |s| s.db().next_available_epoch())
                .await
                .ok()
                .flatten();
            let wait = next
                .map(|t| (t - now_ms()).clamp(50, 5_000) as u64)
                .unwrap_or(5_000);
            tokio::select! {
                _ = state.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(wait)) => {}
                _ = shutdown.changed() => {}
            }
            continue;
        };
        state.touch();
        state.busy.fetch_add(1, Ordering::SeqCst);
        let id = item.id;
        // Work on the item while renewing its lease; stop on shutdown.
        // A panic while processing fails this item (it counts as an
        // attempt) instead of ending the runner: on 2026-12-04 one bad item
        // stopped every runner while the worker still answered, and the
        // whole queue expired unprocessed.
        let mut work =
            Box::pin(std::panic::AssertUnwindSafe(process(&state, &item, &owner)).catch_unwind());
        let mut renew = tokio::time::interval(Duration::from_millis((lease_ms / 3) as u64));
        renew.tick().await;
        let finished = loop {
            tokio::select! {
                r = &mut work => break Some(r),
                _ = renew.tick() => {
                    let o = owner.clone();
                    if let Err(e) = with_db(&state, move |s| s.db().renew_lease(id, &o, now_ms(), lease_ms)).await {
                        log(&format!("item {id}: lease renewal failed: {e}"));
                    }
                }
                _ = shutdown.changed() => {
                    if *shutdown.borrow() { break None; }
                }
            }
        };
        if let Some(Err(p)) = &finished {
            let msg = format!("panic: {}", cmr_core::panic_message(p.as_ref()));
            log(&format!("item {id}: {msg}"));
            let o = owner.clone();
            let policy = state.retry_policy();
            let _ = with_db(&state, move |s| {
                s.db().fail_work(id, &o, &msg, now_ms(), &policy)
            })
            .await;
        }
        if finished.is_none() {
            // Shutting down mid-item: give it back without counting an
            // attempt. A provider child is dropped with `work`, which kills it.
            drop(work);
            let o = owner.clone();
            let _ = with_db(&state, move |s| s.db().release_work(id, &o, now_ms())).await;
            log(&format!("item {id}: released on shutdown"));
        }
        state.busy.fetch_sub(1, Ordering::SeqCst);
        state.touch();
        // New records may need vectors.
        state.embed_wake.notify_one();
    }
}

/// Processes one item to the end: stored, released, failed or discarded.
async fn process(state: &Arc<WorkerState>, item: &WorkItem, owner: &str) {
    let id = item.id;
    let session_id = item.session_id;
    let session = match with_db(state, move |s| s.db().session(session_id)).await {
        Ok(Some(s)) => s,
        _ => {
            let o = owner.to_string();
            let _ = with_db(state, move |s| s.db().complete_work(id, &o)).await;
            return;
        }
    };
    // Bounded replay: an item older than max_age is never processed, even
    // while the worker keeps running (recovery checks this at start-up).
    let max_age_ms = state.config.queue.max_age_hours.max(1) * 3_600_000;
    if item.created_at_epoch < now_ms() - max_age_ms {
        let o = owner.to_string();
        let policy = RetryPolicy {
            max_attempts: 1,
            ..Default::default()
        };
        let _ = with_db(state, move |s| {
            s.db().fail_work(id, &o, "expired", now_ms(), &policy)
        })
        .await;
        return;
    }
    // Tests only (debug builds): panic on one tool, to check that a panic
    // fails its item and the runner goes on.
    #[cfg(debug_assertions)]
    if let Ok(tool) = std::env::var("CMR_TEST_PANIC_ON_TOOL") {
        if item.payload.get("tool_name").and_then(|v| v.as_str()) == Some(tool.as_str()) {
            panic!("test panic on {tool}");
        }
    }
    let result = match item.kind {
        WorkKind::Observation => observe(state, item, &session).await,
        WorkKind::Summarize => summarize(state, item, &session).await,
    };
    let o = owner.to_string();
    match result {
        Ok(outcome) => {
            let item = item.clone();
            let mode_first = state.mode.first_type().to_string();
            let stored = with_db(state, move |s| {
                s.transaction(|db| store_outcome(db, &item, &session, outcome, &mode_first, &o))
            })
            .await;
            if let Err(e) = stored {
                log(&format!("item {id}: storing failed: {e}"));
                let o = owner.to_string();
                let policy = state.retry_policy();
                let msg = e.to_string();
                let _ = with_db(state, move |s| {
                    s.db().fail_work(id, &o, &msg, now_ms(), &policy)
                })
                .await;
            }
        }
        Err(Failure::Release(at)) => {
            let _ = with_db(state, move |s| s.db().release_work(id, &o, at)).await;
        }
        Err(Failure::Fail(msg)) => {
            let policy = state.retry_policy();
            log(&format!("item {id}: {msg}"));
            let _ = with_db(state, move |s| {
                s.db().fail_work(id, &o, &msg, now_ms(), &policy)
            })
            .await;
        }
        Err(Failure::Discard(msg)) => {
            log(&format!("item {id}: discarded: {msg}"));
            let policy = RetryPolicy {
                max_attempts: 1,
                ..Default::default()
            };
            let _ = with_db(state, move |s| {
                s.db().fail_work(id, &o, &msg, now_ms(), &policy)
            })
            .await;
        }
    }
}

fn store_outcome(
    db: &cmr_storage::Db<'_>,
    item: &WorkItem,
    session: &Session,
    outcome: Outcome,
    first_type: &str,
    owner: &str,
) -> cmr_storage::Result<()> {
    match outcome {
        Outcome::Observed(Observed::Duplicates(refs), _, shown) => {
            // The event repeats memories from earlier sessions: re-confirm
            // them (ACT-R reinforcement) instead of storing a near-copy.
            let p: ObservationPayload =
                serde_json::from_value(item.payload.clone()).unwrap_or_default();
            let at = if p.occurred_at_epoch > 0 {
                p.occurred_at_epoch
            } else {
                now_ms()
            };
            for n in refs {
                let Some(&id) = shown.get((n as usize).wrapping_sub(1)) else {
                    continue;
                };
                db.reinforce_observation(id, at)?;
                if let Some(t) = &p.tool_use_id {
                    db.link_tool_events(session.id, std::slice::from_ref(t), id)?;
                }
                log(&format!("item {}: repeats memory #{id}", item.id));
            }
        }
        Outcome::Observed(Observed::Observations(list), by, _) => {
            let p: ObservationPayload =
                serde_json::from_value(item.payload.clone()).unwrap_or_default();
            for o in list {
                let has_text = o.title.as_deref().is_some_and(|t| !t.trim().is_empty())
                    || o.narrative.as_deref().is_some_and(|t| !t.trim().is_empty());
                if !has_text {
                    continue;
                }
                let stored = db.insert_observation(&NewObservation {
                    memory_session_id: session.memory_session_id.clone(),
                    project: session.project.clone(),
                    obs_type: if o.obs_type.trim().is_empty() {
                        first_type.to_string()
                    } else {
                        o.obs_type
                    },
                    title: o.title,
                    subtitle: o.subtitle,
                    narrative: o.narrative,
                    text: None,
                    facts: o.facts,
                    concepts: o.concepts,
                    files_read: o.files_read,
                    files_modified: o.files_modified,
                    prompt_number: p.prompt_number,
                    discovery_tokens: 0,
                    generated_by: Some(by.clone()),
                    agent_type: p.agent_type.clone(),
                    agent_id: p.agent_id.clone(),
                    metadata: Some(
                        serde_json::json!({"tool_name": p.tool_name, "tool_use_id": p.tool_use_id}),
                    ),
                    created_at_epoch: Some(if p.occurred_at_epoch > 0 {
                        p.occurred_at_epoch
                    } else {
                        now_ms()
                    }),
                    expires_at: None,
                })?;
                if let Some(t) = &p.tool_use_id {
                    db.link_tool_events(session.id, std::slice::from_ref(t), stored.id)?;
                }
            }
        }
        Outcome::Summarized(Summarized::Summary(s), by) => {
            let p: SummaryPayload =
                serde_json::from_value(item.payload.clone()).unwrap_or_default();
            let obs = db.observations_for_session(&session.memory_session_id)?;
            let mut files_read: Vec<String> = Vec::new();
            let mut files_edited: Vec<String> = Vec::new();
            for o in &obs {
                for f in &o.files_read {
                    if !files_read.contains(f) {
                        files_read.push(f.clone());
                    }
                }
                for f in &o.files_modified {
                    if !files_edited.contains(f) {
                        files_edited.push(f.clone());
                    }
                }
            }
            db.insert_summary(&NewSummary {
                memory_session_id: session.memory_session_id.clone(),
                project: session.project.clone(),
                request: s.request,
                investigated: s.investigated,
                learned: s.learned,
                completed: s.completed,
                next_steps: s.next_steps,
                notes: s.notes,
                files_read,
                files_edited,
                prompt_number: p.prompt_number,
                discovery_tokens: 0,
                generated_by: Some(by),
                created_at_epoch: None,
            })?;
        }
        Outcome::Observed(Observed::Skipped(_), _, _)
        | Outcome::Summarized(Summarized::Skipped(_), _) => {}
    }
    db.complete_work(item.id, owner)
}

async fn observe(
    state: &Arc<WorkerState>,
    item: &WorkItem,
    session: &Session,
) -> Result<Outcome, Failure> {
    let p: ObservationPayload = serde_json::from_value(item.payload.clone())
        .map_err(|e| Failure::Discard(format!("bad payload: {e}")))?;
    let sid = session.id;
    let msid = session.memory_session_id.clone();
    let turn = p.prompt_number;
    let (request, recent, read) = with_db(state, move |s| {
        let db = s.db();
        let request = match turn {
            Some(n) => db.prompt_for_turn(sid, n)?.and_then(|p| p.prompt_text),
            None => None,
        };
        let obs = db.observations_for_session(&msid)?;
        let recent: Vec<String> = obs
            .iter()
            .rev()
            .take(20)
            .filter_map(|o| o.title.clone())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let read: Vec<String> = obs.iter().flat_map(|o| o.files_read.clone()).collect();
        Ok((request, recent, read))
    })
    .await
    .map_err(|e| Failure::Fail(e.to_string()))?;
    let similar = similar_memories(state, session, &p).await;
    let job = ObservationJob {
        project: session.project.clone(),
        user_request: request.or_else(|| session.user_prompt.clone()),
        tool_name: p.tool_name.clone(),
        tool_input: p.tool_input.clone(),
        tool_response: p.tool_response.clone(),
        failed: p.failed,
        cwd: p.cwd.clone(),
        occurred_at_epoch: p.occurred_at_epoch,
        recent_titles: recent,
        files_already_read: read,
        similar_memories: similar.iter().map(|(_, line)| line.clone()).collect(),
        restate_schema: false,
    };
    let similar_ids: Vec<i64> = similar.iter().map(|(id, _)| *id).collect();
    run_chain(state, |c| {
        let job = job.clone();
        async move { c.observe(&job).await }
    })
    .await
    .map(|(o, by)| Outcome::Observed(o, by, similar_ids))
}

/// The project's memories from earlier sessions most like this tool event,
/// as `(id, "(type) title: subtitle")`. Found with the same search as the
/// `search` tool (keyword, plus vectors when the model is fetched), with the
/// event's input as the query. A search error gives none: the event is
/// still compressed, only without the list.
async fn similar_memories(
    state: &Arc<WorkerState>,
    session: &Session,
    p: &ObservationPayload,
) -> Vec<(i64, String)> {
    let k = state.config.observer.similar_memories;
    if k == 0 {
        return Vec::new();
    }
    let query = similarity_query(&p.tool_name, &p.tool_input, &p.tool_response);
    if query.trim().is_empty() {
        return Vec::new();
    }
    let st = state.clone();
    let project = session.project.clone();
    let msid = session.memory_session_id.clone();
    let options = cmr_search::SearchOptions {
        recency_days: state.config.search.recency_days,
        min_similarity: state.config.search.min_similarity,
        entity_boost: state.config.search.entity_boost,
        // The duplicate check runs on every tool event: no reranker, so the
        // queue keeps its pace.
        rerank_candidates: 0,
    };
    let found = with_db(state, move |s| {
        let embedder = st.query_embedder();
        let mut searcher = cmr_search::Searcher::new(s.db(), embedder.as_deref());
        searcher.options = options;
        let mut req = cmr_search::SearchRequest::new(
            Some(query),
            cmr_search::Filters::new(cmr_storage::ProjectScope::one(project)),
        );
        req.categories = cmr_search::Categories {
            observations: true,
            summaries: false,
            prompts: false,
        };
        // This session's own memories are listed by title already.
        req.limit = k * 3;
        let r = searcher.search(&req).map_err(cmr_storage::Error::Invalid)?;
        Ok(r.observations
            .into_iter()
            .filter(|o| o.memory_session_id != msid)
            .take(k)
            .map(|o| (o.id, memory_line(&o)))
            .collect::<Vec<_>>())
    })
    .await;
    match found {
        Ok(v) => v,
        Err(e) => {
            log(&format!("similar memories: {e}"));
            Vec::new()
        }
    }
}

/// `(type) title: subtitle`, each part cut to fit one short line.
fn memory_line(o: &cmr_storage::Observation) -> String {
    let cut = |s: &str, n: usize| -> String {
        let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if one.chars().count() > n {
            format!("{}...", one.chars().take(n).collect::<String>())
        } else {
            one
        }
    };
    let title = cut(o.title.as_deref().unwrap_or(""), 140);
    match o.subtitle.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sub) => format!("({}) {title}: {}", o.obs_type, cut(sub, 140)),
        None => format!("({}) {title}", o.obs_type),
    }
}

/// Search text for a tool event: the tool, the string values of its input,
/// and the start of its output.
fn similarity_query(tool: &str, input: &serde_json::Value, output: &serde_json::Value) -> String {
    fn strings(v: &serde_json::Value, out: &mut Vec<String>, depth: usize) {
        if depth > 4 {
            return;
        }
        match v {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Array(a) => a.iter().for_each(|x| strings(x, out, depth + 1)),
            serde_json::Value::Object(m) => m.values().for_each(|x| strings(x, out, depth + 1)),
            _ => {}
        }
    }
    let cut =
        |parts: Vec<String>, n: usize| -> String { parts.join(" ").chars().take(n).collect() };
    let mut a = Vec::new();
    strings(input, &mut a, 0);
    let mut b = Vec::new();
    strings(output, &mut b, 0);
    format!("{tool} {} {}", cut(a, 400), cut(b, 200))
}

async fn summarize(
    state: &Arc<WorkerState>,
    item: &WorkItem,
    session: &Session,
) -> Result<Outcome, Failure> {
    let p: SummaryPayload = serde_json::from_value(item.payload.clone())
        .map_err(|e| Failure::Discard(format!("bad payload: {e}")))?;
    let sid = session.id;
    let msid = session.memory_session_id.clone();
    let turn = p.prompt_number;
    let (request, obs) = with_db(state, move |s| {
        let db = s.db();
        let request = match turn {
            Some(n) => db.prompt_for_turn(sid, n)?.and_then(|p| p.prompt_text),
            None => None,
        };
        Ok((request, db.observations_for_session(&msid)?))
    })
    .await
    .map_err(|e| Failure::Fail(e.to_string()))?;
    let job = SummaryJob {
        project: session.project.clone(),
        user_request: request.or_else(|| session.user_prompt.clone()),
        last_assistant_message: p.last_assistant_message.clone(),
        observations: obs
            .iter()
            .map(|o| (o.obs_type.clone(), o.title.clone().unwrap_or_default()))
            .collect(),
        files_read: obs.iter().flat_map(|o| o.files_read.clone()).collect(),
        files_modified: obs.iter().flat_map(|o| o.files_modified.clone()).collect(),
    };
    run_chain(state, |c| {
        let job = job.clone();
        async move { c.summarize(&job).await }
    })
    .await
    .map(|(s, by)| Outcome::Summarized(s, by))
}

/// Tries each provider in order. Paused providers are skipped. A quota or
/// auth error pauses its provider (or discards the item with
/// `on_quota = "discard"`); a rate limit pauses it for `Retry-After`; any
/// other error moves to the next provider.
async fn run_chain<T, F, Fut>(state: &Arc<WorkerState>, call: F) -> Result<(T, String), Failure>
where
    F: Fn(Arc<dyn cmr_providers::Compressor>) -> Fut,
    Fut: std::future::Future<Output = Result<T, ProviderError>>,
{
    let mut errors = Vec::new();
    let mut earliest_pause: Option<i64> = None;
    for entry in &state.chain.entries {
        let now = now_ms();
        let paused_until = state
            .paused
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&entry.name)
            .copied();
        if let Some(until) = paused_until.filter(|u| *u > now) {
            earliest_pause = Some(earliest_pause.map_or(until, |e| e.min(until)));
            continue;
        }
        match call(entry.compressor.clone()).await {
            Ok(r) => return Ok((r, entry.compressor.id())),
            Err(e) => {
                log(&format!("provider {}: {e}", entry.name));
                let pause_ms = match &e {
                    ProviderError::Quota(_)
                        if state.config.provider.on_quota == OnQuota::Discard =>
                    {
                        return Err(Failure::Discard(format!("{}: {e}", entry.name)));
                    }
                    ProviderError::Quota(_) | ProviderError::Auth(_) => {
                        Some(state.config.provider.pause_minutes as i64 * 60_000)
                    }
                    ProviderError::RateLimited { retry_after } => {
                        Some(retry_after.map(|d| d.as_millis() as i64).unwrap_or(60_000))
                    }
                    _ => None,
                };
                if let Some(ms) = pause_ms {
                    let until = now_ms() + ms.max(1_000);
                    state.pause(&entry.name, until);
                    earliest_pause = Some(earliest_pause.map_or(until, |x| x.min(until)));
                }
                errors.push(format!("{}: {e}", entry.name));
            }
        }
    }
    // A paused provider will come back: wait for it instead of counting an
    // attempt.
    if let Some(at) = earliest_pause {
        return Err(Failure::Release(at));
    }
    Err(Failure::Fail(errors.join("; ")))
}

/// Paused providers (name, until epoch ms), for status output.
pub fn paused_snapshot(state: &WorkerState) -> HashMap<String, i64> {
    let now = now_ms();
    state
        .paused
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|(_, u)| **u > now)
        .map(|(k, v)| (k.clone(), *v))
        .collect()
}
