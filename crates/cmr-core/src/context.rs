//! Context injection at session start, after claude-mem's
//! `src/services/context/` (ContextBuilder, ObservationCompiler,
//! AgentFormatter, TimelineRenderer, SummaryRenderer, ContextBudget).
//!
//! Same selection (newest N observations of the mode's types and concepts,
//! main agent only, the newest sessions' summaries), same timeline format
//! (`### <day>`, `<id> <time> <emoji> <title>`, `S<id> <request> (<time>)`,
//! the last summary's fields) and the same sizing: render, measure, and drop
//! narratives, then the last summary, then halve the sessions, then halve
//! the observations, with a binary search back up, until the text fits
//! `max_chars`. The header is a short inline legend instead of claude-mem's
//! pointer to a separate rules file (DESIGN.md 3.8).

use std::collections::HashSet;

use chrono::{DateTime, Local, TimeZone};
use cmr_storage::{reinforce, Db, Observation, ProjectScope, Summary};

use crate::config::ContextConfig;
use crate::mode::Mode;

/// Formats times like claude-mem (en-US, local time zone).
pub fn fmt_day(epoch_ms: i64) -> String {
    local(epoch_ms).format("%b %-d, %Y").to_string()
}

/// `3:04p` (claude-mem's `compactTime(formatTime(...))`).
pub fn fmt_time(epoch_ms: i64) -> String {
    let t = local(epoch_ms)
        .format("%-I:%M %p")
        .to_string()
        .to_lowercase();
    t.replace(" am", "a").replace(" pm", "p")
}

pub fn fmt_datetime(epoch_ms: i64) -> String {
    local(epoch_ms).format("%b %-d, %-I:%M %p").to_string()
}

fn local(epoch_ms: i64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt(epoch_ms)
        .single()
        .unwrap_or_else(|| Local.timestamp_millis_opt(0).single().expect("epoch"))
}

/// What a context render needs besides the database.
pub struct ContextRequest<'a> {
    pub project: &'a str,
    pub scope: &'a ProjectScope,
    pub mode: &'a Mode,
    pub config: &'a ContextConfig,
    /// Failed queue items, for the one-line notice.
    pub failed_items: i64,
    /// "Now" for reinforcement ranking, epoch ms; `None` is the clock.
    pub now_ms: Option<i64>,
}

/// The rendered context plus what it contains.
#[derive(Debug, Clone, Default)]
pub struct BuiltContext {
    pub text: String,
    pub observation_ids: Vec<i64>,
    pub summary_ids: Vec<i64>,
    pub over_budget: bool,
}

#[derive(Clone)]
struct RenderConfig {
    full_count: usize,
    show_last_summary: bool,
    sessions: usize,
}

/// Selects rows and renders the session-start context.
pub fn build_context(db: &Db<'_>, req: &ContextRequest<'_>) -> cmr_storage::Result<BuiltContext> {
    let types = req.mode.type_ids();
    let concepts: HashSet<String> = req.mode.concept_ids().into_iter().collect();
    // Opt-in ACT-R ranking (claude-mem's queryObservationsMulti): with
    // reinforce_alpha above 0, take a wider newest-first pool and let
    // re-confirmed older observations climb into the window. With 0 the pool
    // is exactly the count: the N newest, unchanged.
    let count = req.config.observations;
    let alpha = req.config.reinforce_alpha;
    let pool_len = reinforce::pool_size(count, alpha);
    // Over-fetch, then apply the concept and main-agent filters claude-mem
    // applies in SQL.
    let fetched = db.recent_live_observations(req.scope, &types, pool_len * 4 + 20)?;
    let pool: Vec<Observation> = fetched
        .into_iter()
        .filter(|o| o.agent_id.is_none())
        .filter(|o| {
            o.memory_session_id.starts_with("manual-")
                || o.concepts.iter().any(|c| concepts.contains(c))
        })
        .take(pool_len)
        .collect();
    let now = req.now_ms.unwrap_or_else(cmr_storage::now_ms);
    let observations = reinforce::rank_by_strength(pool, count, alpha, now);
    let summaries = db.recent_summaries(req.scope, req.config.sessions + 1, None)?;

    let header = header_lines(req);
    if observations.is_empty() && summaries.is_empty() {
        let mut lines = header;
        lines.push("No previous sessions found.".into());
        return Ok(BuiltContext {
            text: lines.join("\n"),
            ..Default::default()
        });
    }

    let cfg = RenderConfig {
        full_count: req.config.full_count,
        show_last_summary: req.config.show_last_summary,
        sessions: req.config.sessions,
    };
    let render = |obs: &[Observation], c: &RenderConfig| -> String {
        render_agent(&header, obs, &summaries, c, req)
    };
    let limit = req.config.max_chars;
    let (text, cfg, count, over) = fit_to_budget(&observations, cfg, &render, limit);
    let shown = &observations[..count];
    let summary_ids = summaries.iter().take(cfg.sessions).map(|s| s.id).collect();
    Ok(BuiltContext {
        text,
        observation_ids: shown.iter().map(|o| o.id).collect(),
        summary_ids,
        over_budget: over,
    })
}

fn header_lines(req: &ContextRequest<'_>) -> Vec<String> {
    let legend = req
        .mode
        .observation_types
        .iter()
        .map(|t| format!("{}{}", t.emoji, t.id))
        .collect::<Vec<_>>()
        .join(" ");
    let mut lines = vec![
        format!("# Memory for {} (cmr)", req.project),
        "Recent timeline of this project's past work, grouped by day, oldest first; the newest entry is last.".into(),
        "Format: ID TIME TYPE TITLE (a `\"` time is the same as the row above). S<id> rows are session summaries.".into(),
        format!("Legend: {legend}"),
        "Fetch details: get_observations([IDs]) | Search: the cmr search tool".into(),
        String::new(),
    ];
    if req.failed_items > 0 {
        lines.push(format!(
            "Note: {} memory queue item(s) failed; run `cmr queue list --failed`.",
            req.failed_items
        ));
        lines.push(String::new());
    }
    lines
}

enum Item<'a> {
    Obs(&'a Observation),
    Sum(&'a Summary, i64),
}

fn render_agent(
    header: &[String],
    observations: &[Observation],
    all_summaries: &[Summary],
    cfg: &RenderConfig,
    req: &ContextRequest<'_>,
) -> String {
    let mut out: Vec<String> = header.to_vec();
    let display: Vec<&Summary> = all_summaries.iter().take(cfg.sessions).collect();
    // claude-mem places each summary but the newest at the time of the next
    // older summary (prepareSummariesForTimeline).
    let mut items: Vec<(i64, i64, Item<'_>)> = Vec::new();
    let mut oldest_first: Vec<&Observation> = observations.iter().collect();
    oldest_first.sort_by_key(|o| (o.created_at_epoch, o.id));
    for o in oldest_first {
        items.push((o.created_at_epoch, 0, Item::Obs(o)));
    }
    for (i, s) in display.iter().enumerate() {
        let older = if i == 0 {
            None
        } else {
            all_summaries.get(i + 1)
        };
        let epoch = older
            .map(|o| o.created_at_epoch)
            .unwrap_or(s.created_at_epoch);
        items.push((epoch, 1, Item::Sum(s, epoch)));
    }
    // Stable sort by display time; observations before summaries at a tie,
    // as claude-mem's stable sort keeps them.
    items.sort_by_key(|(e, k, _)| (*e, *k));
    let full: HashSet<i64> = observations
        .iter()
        .take(cfg.full_count)
        .map(|o| o.id)
        .collect();

    let mut day = String::new();
    let mut last_time = String::new();
    for (epoch, _, item) in &items {
        let d = fmt_day(*epoch);
        if d != day {
            out.push(format!("### {d}"));
            day = d;
        }
        match item {
            Item::Sum(s, display_epoch) => {
                out.push(format!(
                    "S{} {} ({})",
                    s.id,
                    s.request
                        .as_deref()
                        .filter(|r| !r.is_empty())
                        .unwrap_or("Session started"),
                    fmt_datetime(*display_epoch)
                ));
            }
            Item::Obs(o) => {
                let time = fmt_time(o.created_at_epoch);
                let shown = if time != last_time {
                    time.clone()
                } else {
                    "\"".to_string()
                };
                last_time = time;
                let title = o
                    .title
                    .as_deref()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Untitled");
                let icon = req.mode.emoji(&o.obs_type);
                if full.contains(&o.id) {
                    out.push(format!("**{}** {} {} **{}**", o.id, shown, icon, title));
                    let detail = if req.config.full_field == "facts" {
                        Some(o.facts.join("\n")).filter(|f| !f.is_empty())
                    } else {
                        o.narrative.clone()
                    };
                    if let Some(d) = detail {
                        out.push(d);
                    }
                    out.push(String::new());
                } else {
                    out.push(format!("{} {} {} {}", o.id, shown, icon, title));
                }
            }
        }
    }
    if cfg.show_last_summary {
        if let Some(s) = all_summaries.first() {
            let has_content = [
                &s.investigated,
                &s.learned,
                &s.completed,
                &s.next_steps,
                &s.notes,
            ]
            .iter()
            .any(|f| f.as_deref().is_some_and(|v| !v.is_empty()));
            let newer_than_obs = observations
                .first()
                .map(|o| s.created_at_epoch >= o.created_at_epoch)
                .unwrap_or(true);
            if has_content && newer_than_obs {
                for (label, v) in [
                    ("Investigated", &s.investigated),
                    ("Learned", &s.learned),
                    ("Completed", &s.completed),
                    ("Next Steps", &s.next_steps),
                    ("Notes", &s.notes),
                ] {
                    if let Some(v) = v.as_deref().filter(|v| !v.is_empty()) {
                        out.push(format!("**{label}**: {v}"));
                        out.push(String::new());
                    }
                }
            }
        }
    }
    out.join("\n").trim_end().to_string()
}

/// claude-mem's `fitContextToBudget`.
fn fit_to_budget(
    observations: &[Observation],
    cfg: RenderConfig,
    render: &dyn Fn(&[Observation], &RenderConfig) -> String,
    limit: usize,
) -> (String, RenderConfig, usize, bool) {
    let len = |s: &str| s.chars().count();
    let mut cur = cfg;
    let mut count = observations.len();
    let mut text = render(observations, &cur);
    while len(&text) > limit {
        let prev = cur.clone();
        let prev_count = count;
        if cur.full_count > 0 {
            cur.full_count = 0;
        } else if cur.show_last_summary {
            cur.show_last_summary = false;
        } else if cur.sessions > 0 {
            cur.sessions /= 2;
        } else if count > 1 {
            count /= 2;
        } else {
            return (text, cur, count, true);
        }
        text = render(&observations[..count], &cur);
        if len(&text) <= limit {
            let sessions_reduced = cur.sessions < prev.sessions;
            let (mut low, mut high) = if sessions_reduced {
                (cur.sessions + 1, prev.sessions as isize - 1)
            } else {
                (count + 1, prev_count as isize - 1)
            };
            while (low as isize) <= high {
                let mid = low + ((high - low as isize) / 2) as usize;
                let mut cand = cur.clone();
                let mut cand_count = count;
                if sessions_reduced {
                    cand.sessions = mid;
                } else {
                    cand_count = mid;
                }
                let t = render(&observations[..cand_count], &cand);
                if len(&t) <= limit {
                    cur = cand;
                    count = cand_count;
                    text = t;
                    low = mid + 1;
                } else {
                    high = mid as isize - 1;
                }
            }
        }
    }
    (text, cur, count, false)
}

/// Past observations about one file, for PreToolUse (claude-mem:
/// `file-context.ts`): newest 40 looked up, one per session, ranked
/// (+2 modified the file, +2 touched 3 files or fewer, +1 eight or fewer),
/// top 15, shown oldest first.
pub fn file_timeline(
    db: &Db<'_>,
    scope: &ProjectScope,
    mode: &Mode,
    display_path: &str,
    lookup_paths: &[String],
) -> cmr_storage::Result<Option<(String, i64)>> {
    let mut rows: Vec<Observation> = Vec::new();
    for p in lookup_paths {
        for o in db.observations_for_file(scope, p, 40)? {
            if !rows.iter().any(|r| r.id == o.id) {
                rows.push(o);
            }
        }
    }
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_by_key(|o| std::cmp::Reverse((o.created_at_epoch, o.id)));
    let newest = rows[0].created_at_epoch;
    let mut seen = HashSet::new();
    let mut scored: Vec<(i32, Observation)> = Vec::new();
    for o in rows {
        if !seen.insert(o.memory_session_id.clone()) {
            continue;
        }
        let total = o.files_read.len() + o.files_modified.len();
        let mut score = 0;
        if o.files_modified.iter().any(|f| {
            lookup_paths
                .iter()
                .any(|p| f.replace('\\', "/") == p.replace('\\', "/"))
        }) {
            score += 2;
        }
        if total <= 3 {
            score += 2;
        } else if total <= 8 {
            score += 1;
        }
        scored.push((score, o));
    }
    scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    let mut shown: Vec<Observation> = scored.into_iter().take(15).map(|(_, o)| o).collect();
    shown.sort_by_key(|o| (o.created_at_epoch, o.id));
    let mut lines = vec![
        format!("Current: {}", fmt_datetime(cmr_storage::now_ms())),
        format!("This file ({display_path}) has prior observations — supplementary context follows. The Read result below is the full requested section."),
        "- **Need details on a past observation?** get_observations([IDs]) — ~300 tokens each.".to_string(),
    ];
    let mut day = String::new();
    for o in &shown {
        let d = fmt_day(o.created_at_epoch);
        if d != day {
            lines.push(format!("### {d}"));
            day = d;
        }
        let title: String = o
            .title
            .as_deref()
            .unwrap_or("Untitled")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect();
        lines.push(format!(
            "{} {} {} {}",
            o.id,
            fmt_time(o.created_at_epoch),
            mode.emoji(&o.obs_type),
            title
        ));
    }
    Ok(Some((lines.join("\n"), newest)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmr_storage::{NewObservation, NewSession, NewSummary, Store};

    fn seed(store: &Store, n: usize, narrative_len: usize) -> String {
        let db = store.db();
        let (s, _) = db
            .get_or_create_session(&NewSession {
                content_session_id: "c1".into(),
                project: "proj".into(),
                ..Default::default()
            })
            .unwrap();
        for i in 0..n {
            db.insert_observation(&NewObservation {
                memory_session_id: s.memory_session_id.clone(),
                project: "proj".into(),
                obs_type: "change".into(),
                title: Some(format!("Changed thing {i}")),
                narrative: Some("n".repeat(narrative_len)),
                concepts: vec!["what-changed".into()],
                created_at_epoch: Some(1_700_000_000_000 + i as i64 * 60_000),
                ..Default::default()
            })
            .unwrap();
        }
        db.insert_summary(&NewSummary {
            memory_session_id: s.memory_session_id.clone(),
            project: "proj".into(),
            request: Some("Make things".into()),
            completed: Some("Things made".into()),
            created_at_epoch: Some(1_700_000_000_000 + n as i64 * 60_000 + 1),
            ..Default::default()
        })
        .unwrap();
        s.memory_session_id
    }

    fn req<'a>(
        mode: &'a Mode,
        cfg: &'a ContextConfig,
        scope: &'a ProjectScope,
    ) -> ContextRequest<'a> {
        ContextRequest {
            project: "proj",
            scope,
            mode,
            config: cfg,
            failed_items: 0,
            now_ms: None,
        }
    }

    #[test]
    fn renders_timeline_and_last_summary() {
        let store = Store::open_in_memory().unwrap();
        seed(&store, 3, 10);
        let mode = Mode::code();
        let cfg = ContextConfig::default();
        let scope = ProjectScope::one("proj");
        let c = build_context(&store.db(), &req(&mode, &cfg, &scope)).unwrap();
        assert!(c.text.starts_with("# Memory for proj (cmr)"));
        assert!(c.text.contains("### Nov 14, 2023") || c.text.contains("### Nov 15, 2023"));
        assert!(c.text.contains("✓ Changed thing 0"));
        assert!(c.text.contains("S1 Make things ("));
        assert!(c.text.contains("**Completed**: Things made"));
        assert_eq!(c.observation_ids.len(), 3);
    }

    #[test]
    fn expired_rows_leave_the_context() {
        let store = Store::open_in_memory().unwrap();
        seed(&store, 3, 10);
        let db = store.db();
        // Row 2 ended long ago; row 3 ends far ahead.
        assert!(db.set_observation_expiry(2, Some("2020-01-01")).unwrap());
        assert!(db.set_observation_expiry(3, Some("2999-01-01")).unwrap());
        let mode = Mode::code();
        let cfg = ContextConfig::default();
        let scope = ProjectScope::one("proj");
        let c = build_context(&db, &req(&mode, &cfg, &scope)).unwrap();
        assert!(!c.text.contains("Changed thing 1"), "{}", c.text);
        assert!(c.text.contains("Changed thing 2"));
        assert_eq!(c.observation_ids.len(), 2);
    }

    #[test]
    fn empty_scope_sees_nothing() {
        let store = Store::open_in_memory().unwrap();
        seed(&store, 3, 10);
        let mode = Mode::code();
        let cfg = ContextConfig::default();
        let scope = ProjectScope::one("other");
        let c = build_context(&store.db(), &req(&mode, &cfg, &scope)).unwrap();
        assert!(c.text.ends_with("No previous sessions found."));
    }

    #[test]
    fn fits_the_budget() {
        let store = Store::open_in_memory().unwrap();
        seed(&store, 50, 10);
        let mode = Mode::code();
        let cfg = ContextConfig {
            max_chars: 1500,
            full_count: 5,
            ..Default::default()
        };
        let scope = ProjectScope::one("proj");
        let c = build_context(&store.db(), &req(&mode, &cfg, &scope)).unwrap();
        assert!(c.text.chars().count() <= 1500, "{}", c.text.len());
        assert!(!c.over_budget);
        assert!(!c.observation_ids.is_empty() && c.observation_ids.len() < 50);
        // The newest observations survive.
        assert_eq!(c.observation_ids[0], 50);
    }

    /// With reinforce_alpha above 0, an old observation that was re-confirmed
    /// often takes a slot from a newer one; the newest quarter is always kept.
    /// With 0 the same data gives the N newest.
    #[test]
    fn reinforcement_ranking_lets_old_rows_climb() {
        let store = Store::open_in_memory().unwrap();
        // Rows 0..40, one per day ending today-ish; row 0 is 39 days old.
        let day = 86_400_000_i64;
        let now = 1_780_000_000_000_i64;
        let db = store.db();
        let (s, _) = db
            .get_or_create_session(&NewSession {
                content_session_id: "c1".into(),
                project: "proj".into(),
                ..Default::default()
            })
            .unwrap();
        let mut ids = Vec::new();
        for i in 0..40_i64 {
            let o = db
                .insert_observation(&NewObservation {
                    memory_session_id: s.memory_session_id.clone(),
                    project: "proj".into(),
                    obs_type: "change".into(),
                    title: Some(format!("Changed thing {i}")),
                    narrative: Some("n".into()),
                    concepts: vec!["what-changed".into()],
                    created_at_epoch: Some(now - (39 - i) * day),
                    ..Default::default()
                })
                .unwrap();
            ids.push(o.id);
        }
        let old = ids[0];
        for k in 1..=6 {
            db.reinforce_observation(old, now - k * day).unwrap();
        }

        let mode = Mode::code();
        let scope = ProjectScope::one("proj");
        let mut cfg = ContextConfig {
            observations: 8,
            ..Default::default()
        };
        let pick = |cfg: &ContextConfig| {
            let mut r = req(&mode, cfg, &scope);
            r.now_ms = Some(now);
            build_context(&store.db(), &r).unwrap().observation_ids
        };
        let newest: Vec<i64> = ids.iter().rev().take(8).copied().collect();
        assert_eq!(pick(&cfg), newest);
        cfg.reinforce_alpha = 1.0;
        let ranked = pick(&cfg);
        assert_eq!(ranked.len(), 8);
        assert_eq!(*ranked.last().unwrap(), old, "the reinforced row climbs in");
        assert_eq!(ranked[..2], newest[..2], "the recency head stays");
        assert!(
            !ranked.contains(&newest[7]),
            "the oldest of the newest 8 leaves"
        );
    }

    #[test]
    fn compact_time() {
        let t = fmt_time(1_700_000_000_000);
        assert!(t.ends_with('a') || t.ends_with('p'), "{t}");
    }
}
