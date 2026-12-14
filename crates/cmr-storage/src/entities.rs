//! Entities: the names a memory is about. File paths, code names, acronyms,
//! proper names and quoted terms. Search lifts records that share a name
//! with the query (mem0's entity boost), so a query that names
//! `oauth_token_file` favours the memories that name it too.
//!
//! mem0 finds entities with spaCy. These are plain rules with no model, made
//! for what coding sessions talk about. Every name is stored in lower case.

use std::collections::HashSet;

use rusqlite::params;

use crate::{Db, Observation, ProjectScope, Result};

/// Version of the rules below. Raising it re-indexes every observation.
pub const ENTITY_RULES_VERSION: i64 = 1;
/// Most names kept for one observation.
pub const MAX_ENTITIES: usize = 64;
/// Longest name kept, in characters.
const MAX_LEN: usize = 200;

/// Word parts that make a hyphenated word plain English ("end-to-end",
/// "follow-up", "well-known") rather than a name.
const PLAIN_PARTS: &[&str] = &[
    "a", "an", "the", "to", "of", "in", "on", "at", "by", "up", "out", "off", "re", "non", "pre",
    "co", "self", "well", "it", "and", "or", "how", "what", "why", "so", "as", "per", "all", "one",
    "two", "high", "low", "long", "short", "built", "based", "level", "time", "like", "free",
];

/// Names found in one piece of text, in order, without repeats.
///
/// A capitalized word counts as a name only away from the start of a
/// sentence, unless `query` is set: a short query often starts with one.
pub fn extract(text: &str, query: bool) -> Vec<String> {
    let mut out = Names::default();
    quoted(text, &mut out);
    let mut run: Vec<String> = Vec::new();
    let mut at_start = true;
    let mut gap = String::new();
    let mut token = String::new();
    let mut prev = ' ';
    let flush_run = |run: &mut Vec<String>, out: &mut Names| {
        if !run.is_empty() {
            out.push(&run.join(" "));
            run.clear();
        }
    };
    for c in text.chars().chain(std::iter::once('\n')) {
        let after_backslash = prev == '\\';
        prev = c;
        if is_token_char(c) {
            // An escape written out in stored JSON (`\nEOF`) is not part
            // of the word that follows it.
            if token.is_empty() && after_backslash && matches!(c, 'n' | 't' | 'r') {
                continue;
            }
            token.push(c);
            continue;
        }
        if !token.is_empty() {
            if gap != " " {
                flush_run(&mut run, &mut out);
            }
            let ends_sentence = token.ends_with(['.', '!', '?', ':']);
            let t = clean(&token);
            if is_capitalized(t) {
                if !at_start || query || !run.is_empty() {
                    run.push(t.to_string());
                }
            } else {
                flush_run(&mut run, &mut out);
                for name in token_names(t) {
                    out.push(&name);
                }
            }
            if ends_sentence {
                flush_run(&mut run, &mut out);
            }
            at_start = ends_sentence;
            token.clear();
            gap.clear();
        }
        gap.push(c);
        if matches!(c, '\n' | '!' | '?' | ';' | '(' | ')' | '[' | ']' | '|') {
            flush_run(&mut run, &mut out);
            if c != ')' && c != ']' {
                at_start = true;
            }
        }
    }
    flush_run(&mut run, &mut out);
    out.list
}

/// The names of an observation: from its title, subtitle, narrative, text
/// and facts, plus every file it read or changed (the full path and the
/// file name).
pub fn observation_entities(o: &Observation) -> Vec<String> {
    let mut out = Names::default();
    for path in o.files_read.iter().chain(&o.files_modified) {
        let p = path.trim().trim_start_matches("./");
        if p.is_empty() {
            continue;
        }
        out.push(p);
        if let Some(base) = p.rsplit('/').next() {
            out.push(base);
        }
    }
    let fields = [&o.title, &o.subtitle, &o.narrative, &o.text];
    for f in fields.into_iter().flatten() {
        for n in extract(f, false) {
            out.push(&n);
        }
    }
    for f in &o.facts {
        for n in extract(f, false) {
            out.push(&n);
        }
    }
    out.list.truncate(MAX_ENTITIES);
    out.list
}

#[derive(Default)]
struct Names {
    seen: HashSet<String>,
    list: Vec<String>,
}

impl Names {
    fn push(&mut self, name: &str) {
        let n = name.trim().to_lowercase();
        let len = n.chars().count();
        if !(3..=MAX_LEN).contains(&len) {
            return;
        }
        if self.seen.insert(n.clone()) {
            self.list.push(n);
        }
    }
}

fn is_token_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '-' | '~' | '@')
}

/// The token without punctuation around it and without a leading `./`
/// or `~/`.
fn clean(token: &str) -> &str {
    let t = token.trim_end_matches(['.', ':', '-', '/', '~', '@']);
    let t = t.trim_start_matches(['.', ':', '-']);
    t.strip_prefix("~/").unwrap_or(t)
}

fn is_capitalized(t: &str) -> bool {
    let mut cs = t.chars();
    let Some(first) = cs.next() else {
        return false;
    };
    let rest: Vec<char> = cs.collect();
    first.is_uppercase()
        && rest.len() >= 2
        && rest.iter().all(|c| c.is_alphabetic() && c.is_lowercase())
}

/// Names in one word that is not a plain capitalized word.
fn token_names(t: &str) -> Vec<String> {
    let mut out = Vec::new();
    if t.chars().count() < 3 || !t.chars().any(char::is_alphanumeric) {
        return out;
    }
    if t.contains("://") {
        out.push(t.to_string());
        return out;
    }
    if t.contains('/') {
        // A path: keep it when it looks like one (a file name at the end,
        // or several folders), and its file name.
        let base = t.rsplit('/').next().unwrap_or("");
        let is_file = base.contains('.') && base.rsplit('.').next().is_some_and(|e| e.len() >= 2);
        let slashes = t.matches('/').count();
        if is_file || slashes >= 2 || t.starts_with('/') {
            out.push(t.trim_start_matches('/').to_string());
            if is_file || looks_like_code(base) {
                out.push(base.to_string());
            }
        }
        return out;
    }
    if t.contains("::") {
        out.push(t.to_string());
        if let Some(last) = t.rsplit("::").next() {
            out.push(last.to_string());
        }
        return out;
    }
    if looks_like_code(t) {
        out.push(t.to_string());
    }
    out
}

/// A code name, file name, version or acronym rather than an English word.
fn looks_like_code(t: &str) -> bool {
    let chars: Vec<char> = t.chars().collect();
    if chars.len() < 3 {
        return false;
    }
    let letters = chars.iter().filter(|c| c.is_alphabetic()).count();
    // snake_case and SCREAMING_CASE.
    if t.contains('_') && letters > 0 {
        return true;
    }
    // camelCase and PascalCase: a lower-case letter then an upper-case one.
    if chars
        .windows(2)
        .any(|w| w[0].is_lowercase() && w[1].is_uppercase())
    {
        return true;
    }
    // kebab-case, unless a part is plain English.
    if t.contains('-') {
        let parts: Vec<&str> = t.split('-').collect();
        return parts.len() >= 2
            && chars.len() >= 5
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(char::is_alphanumeric))
            && !parts
                .iter()
                .any(|p| PLAIN_PARTS.contains(&p.to_lowercase().as_str()));
    }
    // file.ext, a.b.c and versions.
    if t.contains('.') {
        let parts: Vec<&str> = t.split('.').collect();
        let last = parts.last().copied().unwrap_or("");
        let clean_parts = parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(char::is_alphanumeric));
        // file.ext needs a letter and an extension of two or more; a
        // version (1.2.3, v0.4.0) needs three parts.
        return clean_parts && ((letters > 0 && last.chars().count() >= 2) || parts.len() >= 3);
    }
    if !chars.iter().all(|c| c.is_alphanumeric()) {
        return false;
    }
    // Letters and digits, starting with a letter: fts5, md5, x86.
    if chars[0].is_alphabetic() && chars.iter().any(|c| c.is_ascii_digit()) {
        return true;
    }
    // Acronyms: MSRV, HTTP, WAL.
    letters >= 3 && chars.iter().all(|c| !c.is_alphabetic() || c.is_uppercase())
}

/// Short terms in backticks or double quotes.
fn quoted(text: &str, out: &mut Names) {
    for (open, close) in [('`', '`'), ('"', '"'), ('\u{201c}', '\u{201d}')] {
        let mut rest = text;
        while let Some(a) = rest.find(open) {
            let after = &rest[a + open.len_utf8()..];
            let Some(b) = after.find(close) else {
                break;
            };
            let raw = &after[..b];
            let next = &after[b + close.len_utf8()..];
            // JSON keys and values (`"command":"..."`) are data, not names.
            let json = rest[..a].trim_end().ends_with(':') || next.trim_start().starts_with(':');
            let inner = raw.trim_matches(|c: char| !c.is_alphanumeric());
            let words = inner.split_whitespace().count();
            // One plain quoted word is kept only when it looks like code.
            let fits = (2..=4).contains(&words) || (words == 1 && looks_like_code(inner));
            if !json && fits && !raw.contains(['\n', '\\']) {
                out.push(inner);
            }
            rest = next;
        }
    }
}

impl Db<'_> {
    /// Replaces the stored names of one observation with the ones its
    /// current text has.
    pub fn index_observation_entities(&self, o: &Observation) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM observation_entities WHERE observation_id = ?1")?
            .execute([o.id])?;
        let mut ins = self.conn.prepare_cached(
            "INSERT OR IGNORE INTO observation_entities (entity, observation_id) VALUES (?1, ?2)",
        )?;
        for e in observation_entities(o) {
            ins.execute(params![e, o.id])?;
        }
        self.conn
            .prepare_cached("UPDATE observations SET entities_version = ?1 WHERE id = ?2")?
            .execute(params![ENTITY_RULES_VERSION, o.id])?;
        Ok(())
    }

    /// Indexes the names of up to `limit` observations that have none yet
    /// (older rows, imported rows, or rows indexed by older rules). Returns
    /// how many it indexed.
    pub fn index_missing_entities(&self, limit: usize) -> Result<usize> {
        self.atomic(|| {
            let ids: Vec<i64> = self
                .conn
                .prepare(
                    "SELECT id FROM observations
                     WHERE entities_version IS NULL OR entities_version < ?1
                     ORDER BY id LIMIT ?2",
                )?
                .query_map(params![ENTITY_RULES_VERSION, limit as i64], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for o in self.observations_by_ids(&ids, &ProjectScope::All)? {
                self.index_observation_entities(&o)?;
            }
            Ok(ids.len())
        })
    }

    /// Observations that still need their names indexed.
    pub fn count_missing_entities(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM observations
             WHERE entities_version IS NULL OR entities_version < ?1",
            [ENTITY_RULES_VERSION],
            |r| r.get(0),
        )?)
    }

    /// Every (name, observation id) link for these names within the scope.
    pub fn entity_links(
        &self,
        names: &[String],
        scope: &ProjectScope,
    ) -> Result<Vec<(String, i64)>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut params: Vec<String> = names.to_vec();
        let marks = (1..=names.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let cond = scope.sql("o", true, &mut params);
        let sql = format!(
            "SELECT e.entity, e.observation_id FROM observation_entities e
             JOIN observations o ON o.id = e.observation_id
             WHERE e.entity IN ({marks}) AND {cond}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        extract(text, false)
    }

    #[test]
    fn finds_code_names_and_paths() {
        let n = names(
            "Set oauth_token_file in crates/cmr-core/src/config.rs so ProviderConfig \
             passes CLAUDE_CODE_OAUTH_TOKEN; see cmr_search::Searcher and fts5.",
        );
        for want in [
            "oauth_token_file",
            "crates/cmr-core/src/config.rs",
            "config.rs",
            "providerconfig",
            "claude_code_oauth_token",
            "cmr_search::searcher",
            "searcher",
            "fts5",
        ] {
            assert!(n.contains(&want.to_string()), "{want} missing from {n:?}");
        }
        assert!(!n.contains(&"set".to_string()));
    }

    #[test]
    fn plain_english_is_not_a_name() {
        let n = names(
            "We ran the end-to-end test as a follow-up, e.g. read/write and/or retry. \
             The well-known fix worked. Then it passed.",
        );
        assert!(n.is_empty(), "{n:?}");
    }

    #[test]
    fn proper_names_away_from_a_sentence_start() {
        let n = names("Fixed the build. It now runs on Docker and Claude Code with Haiku.");
        assert_eq!(n, vec!["docker", "claude code", "haiku"]);
        // A query may start with one.
        assert_eq!(extract("Haiku credit error", true), vec!["haiku"]);
    }

    #[test]
    fn json_keys_and_escapes_are_not_names() {
        let n = names(r#"{"command":"cat <<'EOF'\nEOF\nhello","description":"Run it"}"#);
        assert_eq!(n, vec!["eof"]);
    }

    #[test]
    fn quoted_terms_versions_and_acronyms() {
        let n =
            names("Ran `cmr expire` for v0.4.0 and 1.2.3 after the MSRV check said \"too old\".");
        for want in ["cmr expire", "v0.4.0", "1.2.3", "msrv", "too old"] {
            assert!(n.contains(&want.to_string()), "{want} missing from {n:?}");
        }
    }

    #[test]
    fn cyrillic_names_and_no_panics_on_odd_text() {
        assert_eq!(names("Бид Монгол хэлээр ярьсан."), vec!["монгол"]);
        for odd in [
            "",
            "...",
            "/",
            "::",
            "-a-",
            "`",
            "\"\"",
            "a/b/",
            "x.y.",
            "–—…",
        ] {
            let _ = names(odd);
            let _ = extract(odd, true);
        }
    }
}
