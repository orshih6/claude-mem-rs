//! Timeline around an anchor (claude-mem's `getTimelineAroundObservation`
//! and `TimelineService.filterByDepth`): find the time window spanned by
//! `depth_before` observations before the anchor and `depth_after` after
//! it, load every observation, summary and prompt in that window, sort by
//! time, then keep `depth_before` items before the anchor and
//! `depth_after` after it.

use cmr_storage::{Db, DocKind, ProjectScope};
use rusqlite::types::Value;

use crate::filters::{Filters, OrderBy};
use crate::format::{Anchor, TimelineItem};
use crate::keyword;

/// The most items on either side, as claude-mem (`TIMELINE_MAX_DEPTH`).
pub const MAX_DEPTH: usize = 50;
/// Rows of each kind read from a window.
const WINDOW_ROWS: usize = 1000;

fn epochs(db: &Db<'_>, sql: &str, params: &[Value]) -> Result<Vec<i64>, String> {
    let conn = db.connection();
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params.iter()), |r| r.get(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(|e| e.to_string())
}

/// Items around `anchor_epoch` (and the anchor observation, if any).
pub fn items_around(
    db: &Db<'_>,
    scope: &ProjectScope,
    anchor: &Anchor,
    anchor_epoch: i64,
    depth_before: usize,
    depth_after: usize,
) -> Result<Vec<TimelineItem>, String> {
    let mut sp: Vec<String> = Vec::new();
    let cond = scope.sql("t", true, &mut sp);
    let scope_params: Vec<Value> = sp.into_iter().map(Value::Text).collect();
    let (before, after) = match anchor {
        Anchor::Observation(id) => {
            let mut p = vec![Value::Integer(anchor_epoch), Value::Integer(*id)];
            p.extend(scope_params.clone());
            let b = epochs(
                db,
                &format!(
                    "SELECT t.created_at_epoch FROM observations t WHERE (t.created_at_epoch, t.id) <= (?, ?) AND {cond}
                     ORDER BY t.created_at_epoch DESC, t.id DESC LIMIT {}",
                    depth_before + 1
                ),
                &p,
            )?;
            let a = epochs(
                db,
                &format!(
                    "SELECT t.created_at_epoch FROM observations t WHERE (t.created_at_epoch, t.id) >= (?, ?) AND {cond}
                     ORDER BY t.created_at_epoch ASC, t.id ASC LIMIT {}",
                    depth_after + 1
                ),
                &p,
            )?;
            (b, a)
        }
        _ => {
            let mut p = vec![Value::Integer(anchor_epoch)];
            p.extend(scope_params.clone());
            let b = epochs(
                db,
                &format!(
                    "SELECT t.created_at_epoch FROM observations t WHERE t.created_at_epoch < ? AND {cond}
                     ORDER BY t.created_at_epoch DESC LIMIT {depth_before}"
                ),
                &p,
            )?;
            let a = epochs(
                db,
                &format!(
                    "SELECT t.created_at_epoch FROM observations t WHERE t.created_at_epoch >= ? AND {cond}
                     ORDER BY t.created_at_epoch ASC LIMIT {}",
                    depth_after + 1
                ),
                &p,
            )?;
            (b, a)
        }
    };
    let mut start = before
        .last()
        .copied()
        .unwrap_or(anchor_epoch)
        .min(anchor_epoch);
    let mut end = after
        .last()
        .copied()
        .unwrap_or(anchor_epoch)
        .max(anchor_epoch);
    // A side with fewer observations than the depth is open: the nearest
    // summaries and prompts beyond the last observation belong to the
    // timeline too. (claude-mem bounds the window by observations only, so
    // a session's first prompt and its summary can fall outside it.)
    let inclusive = usize::from(matches!(anchor, Anchor::Observation(_)));
    let open_before = before.len() < depth_before + inclusive;
    let open_after = after.len() < depth_after + 1;
    for summaries in [true, false] {
        let mut sp: Vec<String> = Vec::new();
        let (table, cond) = if summaries {
            ("summaries t", scope.sql("t", true, &mut sp))
        } else {
            (
                "user_prompts t JOIN sessions s ON s.id = t.session_id",
                scope.sql("s", false, &mut sp),
            )
        };
        let mut p = vec![Value::Integer(anchor_epoch)];
        p.extend(sp.into_iter().map(Value::Text));
        if open_before && depth_before > 0 {
            let e = epochs(
                db,
                &format!(
                    "SELECT t.created_at_epoch FROM {table} WHERE t.created_at_epoch < ? AND {cond}
                     ORDER BY t.created_at_epoch DESC LIMIT {depth_before}"
                ),
                &p,
            )?;
            if let Some(x) = e.last() {
                start = start.min(*x);
            }
        }
        if open_after && depth_after > 0 {
            let e = epochs(
                db,
                &format!(
                    "SELECT t.created_at_epoch FROM {table} WHERE t.created_at_epoch > ? AND {cond}
                     ORDER BY t.created_at_epoch ASC LIMIT {depth_after}"
                ),
                &p,
            )?;
            if let Some(x) = e.last() {
                end = end.max(*x);
            }
        }
    }
    let mut filters = Filters::new(scope.clone());
    filters.date_start = Some(start);
    filters.date_end = Some(end);
    let mut items: Vec<TimelineItem> = Vec::new();
    let ids = |kind| -> Result<Vec<i64>, String> {
        Ok(
            keyword::filter_only(db, kind, &filters, OrderBy::DateAsc, WINDOW_ROWS)?
                .into_iter()
                .map(|h| h.id)
                .collect(),
        )
    };
    let e = |x: cmr_storage::Error| x.to_string();
    for o in db
        .observations_by_ids(&ids(DocKind::Observation)?, scope)
        .map_err(e)?
    {
        items.push(TimelineItem::Observation(o));
    }
    for s in db
        .summaries_by_ids(&ids(DocKind::Summary)?, scope)
        .map_err(e)?
    {
        items.push(TimelineItem::Summary(s));
    }
    for p in db
        .prompts_by_ids(&ids(DocKind::Prompt)?, scope)
        .map_err(e)?
    {
        items.push(TimelineItem::Prompt(p));
    }
    // Stable order: time, then kind (prompt, observation, summary), then id.
    items.sort_by_key(|i| {
        let (rank, id) = match i {
            TimelineItem::Prompt(p) => (0, p.id),
            TimelineItem::Observation(o) => (1, o.id),
            TimelineItem::Summary(s) => (2, s.id),
        };
        (i.epoch(), rank, id)
    });
    Ok(filter_by_depth(
        items,
        anchor,
        anchor_epoch,
        depth_before,
        depth_after,
    ))
}

/// claude-mem's `TimelineService.filterByDepth`.
pub fn filter_by_depth(
    items: Vec<TimelineItem>,
    anchor: &Anchor,
    anchor_epoch: i64,
    depth_before: usize,
    depth_after: usize,
) -> Vec<TimelineItem> {
    if let Anchor::Observation(id) = anchor {
        let Some(i) = items
            .iter()
            .position(|x| matches!(x, TimelineItem::Observation(o) if o.id == *id))
        else {
            return items;
        };
        let start = i.saturating_sub(depth_before);
        let end = (i + depth_after + 1).min(items.len());
        return items[start..end].to_vec();
    }
    let before: Vec<&TimelineItem> = items.iter().filter(|x| x.epoch() < anchor_epoch).collect();
    let group = items.iter().filter(|x| x.epoch() == anchor_epoch);
    let after = items.iter().filter(|x| x.epoch() > anchor_epoch);
    before[before.len().saturating_sub(depth_before)..]
        .iter()
        .map(|x| (*x).clone())
        .chain(group.cloned())
        .chain(after.take(depth_after).cloned())
        .collect()
}
