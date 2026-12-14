//! Keyword search with claude-mem's steps (`SessionSearch.ts`):
//!
//! 1. A query in a script FTS5's `unicode61` cannot split (CJK, Thai, ...)
//!    is matched as substrings of the text columns.
//! 2. Otherwise every word is quoted and all must match (FTS5, bm25).
//! 3. When that finds nothing and the query has 3 or more words, any word
//!    may match; words found in 30 % or more of the rows are dropped and at
//!    most 40 of the rarest are kept, so a long question stays fast.
//!
//! With nothing downloaded and no model, this is all of search.

use std::collections::HashSet;

use cmr_storage::{Db, DocKind};
use rusqlite::types::Value;

use crate::filters::{from_clause, Filters, OrderBy};

/// One ranked match: the record id and its time (for ties and date order).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub id: i64,
    pub epoch: i64,
}

const MIN_ANY_TERMS: usize = 3;
const ANY_COMMON_SHARE: f64 = 0.30;
const ANY_CAP: usize = 40;
const MAX_SUBSTRING_TERMS: usize = 8;

fn fts_table(kind: DocKind) -> &'static str {
    match kind {
        DocKind::Observation => "observations_fts",
        DocKind::Summary => "summaries_fts",
        DocKind::Prompt => "user_prompts_fts",
    }
}

fn text_columns(kind: DocKind) -> &'static [&'static str] {
    match kind {
        DocKind::Observation => &[
            "t.title",
            "t.subtitle",
            "t.narrative",
            "t.text",
            "t.facts",
            "t.concepts",
        ],
        DocKind::Summary => &[
            "t.request",
            "t.investigated",
            "t.learned",
            "t.completed",
            "t.next_steps",
            "t.notes",
        ],
        DocKind::Prompt => &["t.prompt_text"],
    }
}

/// Scripts written without spaces between words.
pub fn is_unsegmented(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF   // Hiragana, Katakana
        | 0x3100..=0x318F // Bopomofo, Hangul compatibility jamo
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F // Han
        | 0xAC00..=0xD7AF | 0x1100..=0x11FF // Hangul
        | 0x0E00..=0x0EFF // Thai, Lao
        | 0x1000..=0x109F // Myanmar
        | 0x1780..=0x17FF) // Khmer
}

/// Words as FTS5 `unicode61` sees them: runs of letters and digits.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn quote(w: &str) -> String {
    format!("\"{}\"", w.replace('"', "\"\""))
}

fn order_sql(order: OrderBy, rank: &str) -> String {
    match order {
        OrderBy::Relevance => format!("ORDER BY {rank}, t.created_at_epoch DESC, t.id DESC"),
        OrderBy::DateDesc => "ORDER BY t.created_at_epoch DESC, t.id DESC".into(),
        OrderBy::DateAsc => "ORDER BY t.created_at_epoch ASC, t.id ASC".into(),
    }
}

fn run(db: &Db<'_>, sql: &str, params: &[Value]) -> Result<Vec<Hit>, String> {
    let conn = db.connection();
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params.iter()), |r| {
            Ok(Hit {
                id: r.get(0)?,
                epoch: r.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(|e| e.to_string())
}

/// Records of one kind that pass the filters, with no query text, by date.
pub fn filter_only(
    db: &Db<'_>,
    kind: DocKind,
    filters: &Filters,
    order: OrderBy,
    limit: usize,
) -> Result<Vec<Hit>, String> {
    let mut params = Vec::new();
    let Some(cond) = filters.sql(kind, &mut params) else {
        return Ok(Vec::new());
    };
    let order = if order == OrderBy::DateAsc {
        OrderBy::DateAsc
    } else {
        OrderBy::DateDesc
    };
    let sql = format!(
        "SELECT t.id, t.created_at_epoch FROM {} WHERE {cond} {} LIMIT {limit}",
        from_clause(kind),
        order_sql(order, "")
    );
    run(db, &sql, &params)
}

/// Restricts `ids` to those passing the filters (and created at or after
/// `since`), keeping the given order.
pub fn retain_filtered(
    db: &Db<'_>,
    kind: DocKind,
    filters: &Filters,
    ids: &[i64],
    since: Option<i64>,
) -> Result<Vec<Hit>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut params = Vec::new();
    let Some(cond) = filters.sql(kind, &mut params) else {
        return Ok(Vec::new());
    };
    let list = ids
        .iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let since = since
        .map(|s| format!(" AND t.created_at_epoch >= {s}"))
        .unwrap_or_default();
    let sql = format!(
        "SELECT t.id, t.created_at_epoch FROM {} WHERE t.id IN ({list}) AND {cond}{since}",
        from_clause(kind)
    );
    let found = run(db, &sql, &params)?;
    Ok(ids
        .iter()
        .filter_map(|id| found.iter().find(|h| h.id == *id).copied())
        .collect())
}

fn fts(
    db: &Db<'_>,
    kind: DocKind,
    expr: &str,
    filters: &Filters,
    order: OrderBy,
    limit: usize,
) -> Result<Vec<Hit>, String> {
    let mut params = vec![Value::Text(expr.to_string())];
    let Some(cond) = filters.sql(kind, &mut params) else {
        return Ok(Vec::new());
    };
    let table = fts_table(kind);
    let sql = format!(
        "SELECT t.id, t.created_at_epoch FROM {from} JOIN {table} ON {table}.rowid = t.id
         WHERE {table} MATCH ? AND {cond} {order} LIMIT {limit}",
        from = from_clause(kind),
        order = order_sql(order, &format!("bm25({table})")),
    );
    run(db, &sql, &params)
}

fn substring(
    db: &Db<'_>,
    kind: DocKind,
    query: &str,
    filters: &Filters,
    order: OrderBy,
    limit: usize,
) -> Result<Vec<Hit>, String> {
    let terms: Vec<&str> = query.split_whitespace().take(MAX_SUBSTRING_TERMS).collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let mut params: Vec<Value> = Vec::new();
    let mut clauses = Vec::new();
    for term in &terms {
        let any: Vec<String> = text_columns(kind)
            .iter()
            .map(|c| format!("instr(lower(coalesce({c}, '')), lower(?)) > 0"))
            .collect();
        for _ in text_columns(kind) {
            params.push(Value::Text(term.to_string()));
        }
        clauses.push(format!("({})", any.join(" OR ")));
    }
    let Some(cond) = filters.sql(kind, &mut params) else {
        return Ok(Vec::new());
    };
    let order = if order == OrderBy::DateAsc {
        OrderBy::DateAsc
    } else {
        OrderBy::DateDesc
    };
    let sql = format!(
        "SELECT t.id, t.created_at_epoch FROM {} WHERE {} AND {cond} {} LIMIT {limit}",
        from_clause(kind),
        clauses.join(" AND "),
        order_sql(order, "")
    );
    run(db, &sql, &params)
}

/// Rows of the FTS index that contain `word`, and the number of rows.
fn doc_frequency(db: &Db<'_>, kind: DocKind, word: &str) -> Option<(i64, i64)> {
    let table = fts_table(kind);
    let vocab = format!("cmr_vocab_{table}");
    let conn = db.connection();
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.{vocab} USING fts5vocab(main, {table}, row);"
    ))
    .ok()?;
    // The index holds stemmed terms; a word made of several terms is as
    // rare as its rarest one.
    let mut rows: Option<i64> = None;
    for term in index_terms(conn, word)? {
        let n: i64 = conn
            .query_row(
                &format!("SELECT coalesce((SELECT doc FROM temp.{vocab} WHERE term = ?1), 0)"),
                [&term],
                |r| r.get(0),
            )
            .ok()?;
        rows = Some(rows.map_or(n, |r: i64| r.min(n)));
    }
    let rows = rows.unwrap_or(0);
    let content = match kind {
        DocKind::Observation => "observations",
        DocKind::Summary => "summaries",
        DocKind::Prompt => "user_prompts",
    };
    let total: i64 = conn
        .query_row(&format!("SELECT COUNT(*) FROM {content}"), [], |r| r.get(0))
        .ok()?;
    Some((rows, total))
}

/// The terms the search indexes store for `word`: it is run through the
/// same tokenizer (a scratch FTS5 table in `temp`) and read back.
fn index_terms(conn: &rusqlite::Connection, word: &str) -> Option<Vec<String>> {
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.cmr_terms USING fts5(w, tokenize = '{}');
         CREATE VIRTUAL TABLE IF NOT EXISTS temp.cmr_terms_vocab USING fts5vocab(temp, cmr_terms, row);
         DELETE FROM temp.cmr_terms;",
        cmr_storage::migrations::FTS_TOKENIZER
    ))
    .ok()?;
    conn.execute("INSERT INTO temp.cmr_terms (w) VALUES (?1)", [word])
        .ok()?;
    let mut stmt = conn.prepare("SELECT term FROM temp.cmr_terms_vocab").ok()?;
    let terms = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    Some(terms)
}

/// The words an any-word query keeps: rarest first, common ones dropped.
fn any_terms(db: &Db<'_>, kind: DocKind, query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let distinct: Vec<String> = words(query)
        .into_iter()
        .filter(|w| seen.insert(w.to_lowercase()))
        .collect();
    let mut scored: Vec<(String, Option<(i64, i64)>)> = distinct
        .into_iter()
        .map(|w| {
            let df = doc_frequency(db, kind, &w);
            (w, df)
        })
        .collect();
    if scored.iter().any(|(_, df)| df.is_none()) {
        // No vocabulary: keep the first 40 words.
        return scored.into_iter().take(ANY_CAP).map(|(w, _)| w).collect();
    }
    scored.sort_by_key(|(_, df)| df.map(|d| d.0).unwrap_or(0));
    let total = scored
        .first()
        .and_then(|(_, df)| *df)
        .map(|d| d.1)
        .unwrap_or(0);
    let limit = ((total as f64) * ANY_COMMON_SHARE).max(2.0);
    let kept: Vec<String> = scored
        .iter()
        .filter(|(_, df)| (df.map(|d| d.0).unwrap_or(0) as f64) < limit)
        .take(ANY_CAP)
        .map(|(w, _)| w.clone())
        .collect();
    if kept.iter().any(|w| {
        scored
            .iter()
            .any(|(x, df)| x == w && df.is_some_and(|d| d.0 > 0))
    }) {
        return kept;
    }
    // Every word that occurs is common: admit the least common ones that
    // do occur, so a small or focused store still answers.
    scored
        .into_iter()
        .filter(|(_, df)| df.is_some_and(|d| d.0 > 0))
        .take(3)
        .map(|(w, _)| w)
        .collect()
}

/// What a keyword search did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordMode {
    Substring,
    AllWords,
    AnyWord,
}

/// Keyword search in one kind. `widen` appends any-word matches after the
/// all-word ones (used by hybrid search, so fusion has more candidates);
/// without it, any-word is only the fallback for an empty all-word result.
pub fn search(
    db: &Db<'_>,
    kind: DocKind,
    query: &str,
    filters: &Filters,
    order: OrderBy,
    limit: usize,
    widen: bool,
) -> Result<(Vec<Hit>, KeywordMode), String> {
    if query.chars().any(is_unsegmented) {
        return Ok((
            substring(db, kind, query, filters, order, limit)?,
            KeywordMode::Substring,
        ));
    }
    let ws = words(query);
    if ws.is_empty() {
        return Ok((Vec::new(), KeywordMode::AllWords));
    }
    let all = ws
        .iter()
        .map(|w| quote(w))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut hits = fts(db, kind, &all, filters, order, limit)?;
    let enough_words = ws.len() >= MIN_ANY_TERMS || (widen && ws.len() >= 2);
    if !enough_words || (!hits.is_empty() && !widen) || hits.len() >= limit {
        return Ok((hits, KeywordMode::AllWords));
    }
    let terms = any_terms(db, kind, query);
    if terms.is_empty() {
        return Ok((hits, KeywordMode::AllWords));
    }
    let any = terms
        .iter()
        .map(|w| quote(w))
        .collect::<Vec<_>>()
        .join(" OR ");
    let mode = if hits.is_empty() {
        KeywordMode::AnyWord
    } else {
        KeywordMode::AllWords
    };
    for h in fts(db, kind, &any, filters, order, limit)? {
        if hits.len() >= limit {
            break;
        }
        if !hits.iter().any(|x| x.id == h.id) {
            hits.push(h);
        }
    }
    Ok((hits, mode))
}
