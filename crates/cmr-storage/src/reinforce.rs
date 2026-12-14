//! ACT-R reinforcement: history and ranking.
//!
//! A port of claude-mem's `src/services/reinforcement/strength.ts` and
//! `rank.ts` (Apache-2.0, see NOTICE). Every observation keeps a short list of
//! the UTC days it was re-confirmed. SessionStart context, which has no query
//! to match, can then rank its candidates by ACT-R base-level activation
//! (Anderson and Schooler), where creation and every reinforcement are each a
//! "presentation" whose weight decays as a power of its age in days:
//!
//! ```text
//! score = ln(1 + age_created^-d + alpha * sum(age_reinforcement^-d))
//! ```
//!
//! `alpha` is `[context] reinforce_alpha` (claude-mem:
//! `CLAUDE_MEM_REINFORCE_ALPHA`), default 0. With 0 ranking is off and the
//! selection is the N most recent, unchanged. The numbers below are claude-mem's
//! and must stay equal to them: `tests/reinforce_parity.rs` checks this port
//! against scores computed by claude-mem's own code.

use chrono::{DateTime, NaiveDate, Utc};

/// Power-law decay exponent, `age^-d`. 0.5 is the canonical ACT-R value.
pub const ACT_R_DECAY: f64 = 0.5;
/// Days kept in a history. Older days fall off first; the decay makes them
/// count for little anyway.
pub const MAX_REINFORCEMENT_HISTORY: usize = 10;
/// How much wider than the final count the candidate pool is when ranking is on.
pub const POOL_MULTIPLIER: usize = 5;
/// Upper bound on the pool.
pub const POOL_CAP: usize = 500;

const MS_PER_DAY: i64 = 86_400_000;

/// claude-mem's `epochMs`: a value below 10^12 is a legacy seconds timestamp.
pub fn epoch_ms(value: i64) -> i64 {
    if value < 1_000_000_000_000 {
        value.saturating_mul(1000)
    } else {
        value
    }
}

/// UTC `YYYY-MM-DD` of an epoch-ms instant, the stored form of a day.
pub fn iso_day(epoch_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(epoch_ms)
        .unwrap_or_default()
        .format("%Y-%m-%d")
        .to_string()
}

/// Whole days from `then_ms` to `today_ms`, at least 1 (today counts as 1).
fn whole_days(then_ms: i64, today_ms: i64) -> f64 {
    // JavaScript's Math.floor on a float division: floor toward -infinity.
    let diff = (today_ms - then_ms).div_euclid(MS_PER_DAY);
    diff.max(1) as f64
}

/// Age in whole days of a stored day, as `ageDays`: `Date.parse` of
/// `YYYY-MM-DD` is UTC midnight. An unreadable day counts as 1.
pub fn age_days(day: &str, today_ms: i64) -> f64 {
    match NaiveDate::parse_from_str(day, "%Y-%m-%d") {
        Ok(d) => {
            let then = d
                .and_hms_opt(0, 0, 0)
                .map(|t| t.and_utc().timestamp_millis())
                .unwrap_or(today_ms);
            whole_days(then, today_ms)
        }
        Err(_) => 1.0,
    }
}

/// Reads the stored JSON list. NULL, bad JSON or a non-list is an empty
/// history; entries that are not non-empty strings are skipped.
pub fn parse_dates(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return Vec::new();
    };
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| match v {
                serde_json::Value::String(s) if !s.is_empty() => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Adds `day` to a history, keeping the last [`MAX_REINFORCEMENT_HISTORY`].
/// Returns `None` when the day is already there (a same-day repeat changes
/// nothing).
pub fn append_day(dates: &[String], day: &str) -> Option<Vec<String>> {
    if dates.iter().any(|d| d == day) {
        return None;
    }
    let mut next = dates.to_vec();
    next.push(day.to_string());
    if next.len() > MAX_REINFORCEMENT_HISTORY {
        next.drain(..next.len() - MAX_REINFORCEMENT_HISTORY);
    }
    Some(next)
}

/// How many newest-first candidates to fetch: wider than `count` when ranking
/// is on, exactly `count` when it is off or `count` is at the cap.
pub fn pool_size(count: usize, alpha: f64) -> usize {
    if alpha <= 0.0 || alpha.is_nan() || count >= POOL_CAP {
        return count;
    }
    POOL_CAP.min(count.max(count * POOL_MULTIPLIER))
}

/// Rows at the head of the window that are always kept, newest first, so the
/// newest observation (which the last-summary check and the timeline rely
/// on) is never displaced by an older reinforced one.
pub fn recency_head_size(count: usize) -> usize {
    1.max(count.div_ceil(4))
}

/// One candidate for ranking.
pub trait Rankable {
    fn created_at_epoch(&self) -> i64;
    fn reinforcement_dates(&self) -> &[String];
}

/// The activation score of one candidate.
pub fn blended_score<T: Rankable + ?Sized>(item: &T, today_ms: i64, alpha: f64) -> f64 {
    let created_ms = epoch_ms(item.created_at_epoch());
    let created = whole_days(created_ms, today_ms).powf(-ACT_R_DECAY);
    // The creation term comes from created_at_epoch; its seed day in the
    // history is skipped by date, since trimming eventually drops it.
    let creation_day = iso_day(created_ms);
    let sum: f64 = item
        .reinforcement_dates()
        .iter()
        .filter(|d| **d != creation_day)
        .map(|d| age_days(d, today_ms).powf(-ACT_R_DECAY))
        .sum();
    (1.0 + created + alpha * sum).ln()
}

/// Picks `count` of a newest-first pool: the recency head as is, the other
/// slots to the highest scores, returned newest first. Ties go to the newer
/// row, then to the earlier pool position.
pub fn rank_by_strength<T: Rankable>(
    mut pool: Vec<T>,
    count: usize,
    alpha: f64,
    today_ms: i64,
) -> Vec<T> {
    if pool.len() <= count {
        return pool;
    }
    if alpha <= 0.0 || alpha.is_nan() {
        pool.truncate(count);
        return pool;
    }
    let head_len = count.min(recency_head_size(count));
    let rest = pool.split_off(head_len);
    let mut scored: Vec<(usize, f64, T)> = rest
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            let s = blended_score(&item, today_ms, alpha);
            (i, s, item)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| epoch_ms(b.2.created_at_epoch()).cmp(&epoch_ms(a.2.created_at_epoch())))
            .then_with(|| a.0.cmp(&b.0))
    });
    pool.extend(
        scored
            .into_iter()
            .take(count - head_len)
            .map(|(_, _, item)| item),
    );
    // A stable sort, as JavaScript's Array.prototype.sort.
    pool.sort_by_key(|item| std::cmp::Reverse(epoch_ms(item.created_at_epoch())));
    pool
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = MS_PER_DAY;

    struct Row {
        id: i64,
        created: i64,
        dates: Vec<String>,
    }
    impl Rankable for Row {
        fn created_at_epoch(&self) -> i64 {
            self.created
        }
        fn reinforcement_dates(&self) -> &[String] {
            &self.dates
        }
    }

    fn today() -> i64 {
        NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }

    #[test]
    fn append_is_fifo_and_idempotent() {
        let mut d: Vec<String> = Vec::new();
        for i in 1..=12 {
            d = append_day(&d, &format!("2026-01-{i:02}")).unwrap();
        }
        assert_eq!(d.len(), 10);
        assert_eq!(d[0], "2026-01-03");
        assert!(append_day(&d, "2026-01-05").is_none());
    }

    #[test]
    fn parse_is_tolerant() {
        assert!(parse_dates(None).is_empty());
        assert!(parse_dates(Some("not json")).is_empty());
        assert!(parse_dates(Some("{}")).is_empty());
        assert_eq!(parse_dates(Some(r#"["a", 1, "", "b"]"#)), vec!["a", "b"]);
    }

    #[test]
    fn pool_and_head() {
        assert_eq!(pool_size(50, 0.0), 50);
        assert_eq!(pool_size(50, 1.0), 250);
        assert_eq!(pool_size(200, 1.0), 500);
        assert_eq!(pool_size(500, 1.0), 500);
        assert_eq!(recency_head_size(50), 13);
        assert_eq!(recency_head_size(1), 1);
    }

    #[test]
    fn reinforced_old_row_climbs() {
        let t = today();
        // 8 rows, one per day, newest first; the oldest is reinforced daily.
        let mut pool: Vec<Row> = (0..8)
            .map(|i| Row {
                id: i,
                created: t - i * DAY,
                dates: vec![],
            })
            .collect();
        pool[7].dates = (1..=5).map(|k| iso_day(t - k * DAY)).collect();
        let off = rank_by_strength(
            pool.iter()
                .map(|r| Row {
                    id: r.id,
                    created: r.created,
                    dates: r.dates.clone(),
                })
                .collect(),
            4,
            0.0,
            t,
        );
        assert_eq!(off.iter().map(|r| r.id).collect::<Vec<_>>(), [0, 1, 2, 3]);
        let on = rank_by_strength(pool, 4, 1.0, t);
        assert_eq!(on.iter().map(|r| r.id).collect::<Vec<_>>(), [0, 1, 2, 7]);
    }

    #[test]
    fn seconds_rows_score_like_milliseconds() {
        let t = today();
        let ms = Row {
            id: 1,
            created: t - 30 * DAY,
            dates: vec![iso_day(t - 30 * DAY), iso_day(t - 2 * DAY)],
        };
        let secs = Row {
            id: 2,
            created: (t - 30 * DAY) / 1000,
            dates: ms.dates.clone(),
        };
        assert_eq!(blended_score(&ms, t, 1.0), blended_score(&secs, t, 1.0));
    }
}
