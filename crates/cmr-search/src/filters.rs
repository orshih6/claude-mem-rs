//! Search requests, filters and their SQL.
//!
//! Filters follow claude-mem's `SessionSearch.buildFilterClause`: project
//! scope (merged projects included), observation type, concepts (any of),
//! files (substring of a read or modified path, `\` and `/` equal) and a
//! date range on `created_at_epoch`. Observations past their expiry day are
//! left out unless asked for (cmr's own, like mem0's `show_expired`).

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use cmr_storage::{DocKind, ProjectScope};
use rusqlite::types::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OrderBy {
    #[default]
    Relevance,
    DateDesc,
    DateAsc,
}

impl OrderBy {
    pub fn parse(s: &str) -> Option<OrderBy> {
        match s.trim() {
            "" | "relevance" => Some(OrderBy::Relevance),
            "date_desc" => Some(OrderBy::DateDesc),
            "date_asc" => Some(OrderBy::DateAsc),
            _ => None,
        }
    }
}

/// Which kinds of records a search reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Categories {
    pub observations: bool,
    pub summaries: bool,
    pub prompts: bool,
}

impl Categories {
    pub const ALL: Categories = Categories {
        observations: true,
        summaries: true,
        prompts: true,
    };

    pub fn includes(&self, kind: DocKind) -> bool {
        match kind {
            DocKind::Observation => self.observations,
            DocKind::Summary => self.summaries,
            DocKind::Prompt => self.prompts,
        }
    }
}

impl Default for Categories {
    fn default() -> Self {
        Categories::ALL
    }
}

#[derive(Debug, Clone)]
pub struct Filters {
    pub scope: ProjectScope,
    /// Observation types (any of).
    pub obs_types: Vec<String>,
    /// Concepts (any of).
    pub concepts: Vec<String>,
    /// Path substrings (any of), matched against files read and changed.
    pub files: Vec<String>,
    /// Inclusive bounds, epoch milliseconds.
    pub date_start: Option<i64>,
    pub date_end: Option<i64>,
    /// Also find observations past their expiry day (hidden by default).
    pub include_expired: bool,
}

impl Filters {
    pub fn new(scope: ProjectScope) -> Filters {
        Filters {
            scope,
            obs_types: Vec::new(),
            concepts: Vec::new(),
            files: Vec::new(),
            date_start: None,
            date_end: None,
            include_expired: false,
        }
    }

    pub fn has_date(&self) -> bool {
        self.date_start.is_some() || self.date_end.is_some()
    }

    /// True when a filter only observations have (type, concept) is set.
    pub fn observation_only(&self) -> bool {
        !self.obs_types.is_empty() || !self.concepts.is_empty()
    }

    /// The SQL condition for one kind. Aliases: observations and summaries
    /// are `t`; prompts are `t` joined with their session as `s`. Returns
    /// `None` when the filters cannot match this kind at all (for example a
    /// concept filter on prompts).
    pub fn sql(&self, kind: DocKind, params: &mut Vec<Value>) -> Option<String> {
        let mut conds: Vec<String> = Vec::new();
        let mut scope_params: Vec<String> = Vec::new();
        match kind {
            DocKind::Observation => {
                conds.push(self.scope.sql("t", true, &mut scope_params));
            }
            DocKind::Summary => {
                if self.observation_only() {
                    return None;
                }
                conds.push(self.scope.sql("t", true, &mut scope_params));
            }
            DocKind::Prompt => {
                if self.observation_only() || !self.files.is_empty() {
                    return None;
                }
                conds.push("t.is_private = 0".into());
                conds.push(self.scope.sql("s", false, &mut scope_params));
            }
        }
        params.extend(scope_params.into_iter().map(Value::Text));
        if kind == DocKind::Observation && !self.include_expired {
            conds.push(cmr_storage::not_expired_sql("t"));
        }
        if kind == DocKind::Observation && !self.obs_types.is_empty() {
            conds.push(format!(
                "t.type IN ({})",
                vec!["?"; self.obs_types.len()].join(",")
            ));
            params.extend(self.obs_types.iter().cloned().map(Value::Text));
        }
        if kind == DocKind::Observation && !self.concepts.is_empty() {
            let any: Vec<String> = self
                .concepts
                .iter()
                .map(|_| {
                    format!(
                        "EXISTS (SELECT 1 FROM json_each({}) WHERE type = 'text' AND value = ?)",
                        json_list("t.concepts")
                    )
                })
                .collect();
            conds.push(format!("({})", any.join(" OR ")));
            params.extend(self.concepts.iter().cloned().map(Value::Text));
        }
        if !self.files.is_empty() && kind != DocKind::Prompt {
            let changed = if kind == DocKind::Summary {
                "t.files_edited"
            } else {
                "t.files_modified"
            };
            let mut any = Vec::new();
            for f in &self.files {
                let lit = f.replace('\\', "/").replace('%', "\\%").replace('_', "\\_");
                let pat = format!("%{lit}%");
                for col in ["t.files_read", changed] {
                    any.push(format!(
                        "EXISTS (SELECT 1 FROM json_each({}) WHERE type = 'text' AND replace(value, '\\', '/') LIKE ? ESCAPE '\\')",
                        json_list(col)
                    ));
                    params.push(Value::Text(pat.clone()));
                }
            }
            conds.push(format!("({})", any.join(" OR ")));
        }
        if let Some(s) = self.date_start {
            conds.push("t.created_at_epoch >= ?".into());
            params.push(Value::Integer(s));
        }
        if let Some(e) = self.date_end {
            conds.push("t.created_at_epoch <= ?".into());
            params.push(Value::Integer(e));
        }
        Some(conds.join(" AND "))
    }
}

/// A list column read as a JSON array even when it holds a bare string.
fn json_list(col: &str) -> String {
    format!(
        "CASE WHEN json_valid({col}) AND json_type({col}) = 'array' THEN {col} ELSE json_array({col}) END"
    )
}

/// The FROM clause for one kind, matching the aliases of [`Filters::sql`].
pub fn from_clause(kind: DocKind) -> &'static str {
    match kind {
        DocKind::Observation => "observations t",
        DocKind::Summary => "summaries t",
        DocKind::Prompt => "user_prompts t JOIN sessions s ON s.id = t.session_id",
    }
}

/// A date bound: epoch milliseconds, an ISO date (`2025-01-01`, the start
/// or the end of that UTC day), or an RFC 3339 / ISO date-time. Like
/// claude-mem's `resolveDateBound`.
pub fn parse_date_bound(text: &str, end: bool) -> Result<i64, String> {
    let t = text.trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse::<i64>().map_err(|e| e.to_string());
    }
    if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        let time = if end {
            d.and_hms_milli_opt(23, 59, 59, 999)
        } else {
            d.and_hms_opt(0, 0, 0)
        }
        .ok_or("bad date")?;
        return Ok(Utc.from_utc_datetime(&time).timestamp_millis());
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
        return Ok(dt.timestamp_millis());
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(n) = NaiveDateTime::parse_from_str(t, f) {
            return Ok(Utc.from_utc_datetime(&n).timestamp_millis());
        }
    }
    Err(format!(
        "invalid date {t:?}: use YYYY-MM-DD, an ISO date-time or epoch milliseconds"
    ))
}

/// Splits a comma-separated value, trimming and dropping empty parts.
pub fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_bounds() {
        assert_eq!(
            parse_date_bound("2025-01-01", false).unwrap(),
            1_735_689_600_000
        );
        assert_eq!(
            parse_date_bound("2025-01-01", true).unwrap(),
            1_735_689_600_000 + 86_400_000 - 1
        );
        assert_eq!(
            parse_date_bound("1735689600000", false).unwrap(),
            1_735_689_600_000
        );
        assert_eq!(
            parse_date_bound("2025-01-01T00:00:00Z", false).unwrap(),
            1_735_689_600_000
        );
        assert!(parse_date_bound("yesterday", false).is_err());
    }

    #[test]
    fn concept_filter_excludes_summaries_and_prompts() {
        let mut f = Filters::new(ProjectScope::one("p"));
        f.concepts = vec!["gotcha".into()];
        let mut params = Vec::new();
        assert!(f.sql(DocKind::Observation, &mut params).is_some());
        assert!(f.sql(DocKind::Summary, &mut params).is_none());
        assert!(f.sql(DocKind::Prompt, &mut params).is_none());
    }
}
