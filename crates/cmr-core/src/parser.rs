//! Parser for the observer's XML output, after claude-mem's `src/sdk/parser.ts`:
//! regex based, case-insensitive, tolerant of drift. Unknown types are kept;
//! a missing type becomes the mode's first type; concepts are cut at `:` and
//! dropped when equal to the type; prose is salvaged into title and
//! narrative; XML entities are decoded; CDATA and comments are not markup.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedObservation {
    #[serde(rename = "type")]
    pub obs_type: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub facts: Vec<String>,
    pub narrative: Option<String>,
    pub concepts: Vec<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedSummary {
    pub request: Option<String>,
    pub investigated: Option<String>,
    pub learned: Option<String>,
    pub completed: Option<String>,
    pub next_steps: Option<String>,
    pub notes: Option<String>,
    pub skipped: bool,
    pub skip_reason: Option<String>,
}

impl ParsedSummary {
    /// At least one progress field (claude-mem: request and next_steps alone
    /// are not progress).
    pub fn has_progress(&self) -> bool {
        [
            &self.investigated,
            &self.learned,
            &self.completed,
            &self.notes,
        ]
        .iter()
        .any(|f| f.as_deref().is_some_and(|s| !s.trim().is_empty()))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParseResult {
    Observations(Vec<ParsedObservation>),
    Summary(ParsedSummary),
    /// `<skip_summary reason="..."/>` came first.
    Skip(Option<String>),
    Invalid,
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("parser regex"))
}

/// Replaces `<` and `>` inside CDATA and comments with spaces, so element
/// searches skip them while byte offsets stay the same.
pub fn mask_literal_markup(text: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"(?s)<!\[CDATA\[.*?\]\]>|<!--.*?-->");
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for m in r.find_iter(text) {
        out.push_str(&text[last..m.start()]);
        out.push_str(&m.as_str().replace(['<', '>'], " "));
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Decodes the five named entities and numeric references (CDATA kept).
pub fn decode_xml_references(value: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(
        &R,
        r"(?s)<!\[CDATA\[.*?\]\]>|&(?:amp|lt|gt|quot|apos|#(?:x[0-9a-fA-F]+|[0-9]+));",
    );
    r.replace_all(value, |c: &regex::Captures<'_>| {
        let s = &c[0];
        if s.starts_with("<![CDATA[") {
            return s.to_string();
        }
        let name = &s[1..s.len() - 1];
        match name {
            "amp" => "&".into(),
            "lt" => "<".into(),
            "gt" => ">".into(),
            "quot" => "\"".into(),
            "apos" => "'".into(),
            _ => {
                let cp = if let Some(h) = name.strip_prefix("#x") {
                    u32::from_str_radix(h, 16).ok()
                } else {
                    name[1..].parse::<u32>().ok()
                };
                match cp {
                    Some(c)
                        if c == 9
                            || c == 10
                            || c == 13
                            || (0x20..=0xD7FF).contains(&c)
                            || (0xE000..=0xFFFD).contains(&c)
                            || (0x10000..=0x10FFFF).contains(&c) =>
                    {
                        char::from_u32(c)
                            .map(String::from)
                            .unwrap_or_else(|| s.to_string())
                    }
                    _ => s.to_string(),
                }
            }
        }
    })
    .to_string()
}

pub fn strip_code_fences(text: &str) -> &str {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"(?is)^\s*```(?:xml)?\s*\n(.*?)\n```\s*$");
    match r.captures(text) {
        Some(c) => c.get(1).map(|m| m.as_str()).unwrap_or(text),
        None => text,
    }
}

/// Finds `<name>body</name>` (case-insensitive) in `content`, searching the
/// masked text but returning the original body.
fn find_element<'a>(content: &'a str, masked: &str, name: &str) -> Option<&'a str> {
    let r = Regex::new(&format!(r"(?is)<{name}[ \t\r\n]*>(.*?)</{name}[ \t\r\n]*>")).ok()?;
    let c = r.captures(masked)?;
    let g = c.get(1)?;
    Some(&content[g.start()..g.end()])
}

fn find_all_elements<'a>(content: &'a str, masked: &str, name: &str) -> Vec<&'a str> {
    let Ok(r) = Regex::new(&format!(r"(?is)<{name}[ \t\r\n]*>(.*?)</{name}[ \t\r\n]*>")) else {
        return Vec::new();
    };
    r.captures_iter(masked)
        .filter_map(|c| c.get(1))
        .map(|g| &content[g.start()..g.end()])
        .collect()
}

fn extract_field(content: &str, name: &str) -> Option<String> {
    let masked = mask_literal_markup(content);
    let body = find_element(content, &masked, name)?;
    let v = decode_xml_references(body.trim());
    let v = v.trim();
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

fn extract_array(content: &str, array: &str, element: &str) -> Vec<String> {
    let masked = mask_literal_markup(content);
    let Some(body) = find_element(content, &masked, array) else {
        return Vec::new();
    };
    let masked_body = mask_literal_markup(body);
    find_all_elements(body, &masked_body, element)
        .into_iter()
        .map(|e| decode_xml_references(e.trim()))
        .filter(|e| !e.trim().is_empty())
        .collect()
}

fn extract_type(content: &str) -> Option<String> {
    static TAG: OnceLock<Regex> = OnceLock::new();
    static STRAY: OnceLock<Regex> = OnceLock::new();
    let masked = mask_literal_markup(content);
    if let Some(body) = find_element(content, &masked, "type") {
        let tag = re(&TAG, r"</?[A-Za-z_][\w-]*\b[^>]*>");
        // A nested <type> means a malformed outer one; take the innermost.
        let body = body.rsplit_once("<type>").map(|(_, b)| b).unwrap_or(body);
        let v = decode_xml_references(&tag.replace_all(body, ""));
        let v = v.trim();
        return if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        };
    }
    let stray = re(
        &STRAY,
        r"(?i)<type[ \t\r\n]*>\s*([A-Za-z][\w-]*)\s*</[A-Za-z_][\w-]*[ \t\r\n]*>",
    );
    stray.captures(&masked).map(|c| c[1].to_string())
}

fn unwrap_label_title(title: Option<String>) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"(?s)^\[\*\*title\*\*:\s*(.+?)\s*\]$");
    let t = title?;
    match r.captures(&t) {
        Some(c) if !c[1].trim().is_empty() => Some(c[1].trim().to_string()),
        _ => Some(t),
    }
}

fn unstructured_text(content: &str) -> Option<String> {
    static TAGS: OnceLock<Regex> = OnceLock::new();
    static SUMMARY: OnceLock<Regex> = OnceLock::new();
    if re(&SUMMARY, r"(?i)</?(summary|skip_summary)\b").is_match(content) {
        return None;
    }
    let names = [
        "type",
        "title",
        "subtitle",
        "narrative",
        "facts",
        "concepts",
        "files_read",
        "files_modified",
        "attachments",
    ];
    // No back-references in Rust regex: remove each known block by name.
    let mut text = content.to_string();
    for n in names {
        let r = Regex::new(&format!(
            r"(?is)<{n}(?:[ \t\r\n]*/>|[ \t\r\n]*>.*?</{n}[ \t\r\n]*>)"
        ))
        .expect("block regex");
        text = r.replace_all(&text, " ").to_string();
    }
    let text = re(&TAGS, r"<[^>]+>").replace_all(&text, " ");
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let joined = lines.join("\n");
    if joined.trim().is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn salvage(text: &str) -> (String, Option<String>) {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let first = lines.first().copied().unwrap_or(text.trim());
    let chars: Vec<char> = first.chars().collect();
    let (title, mut rest): (String, Vec<String>) = if chars.len() > 120 {
        (
            format!("{}...", chars[..117].iter().collect::<String>()),
            vec![chars[117..].iter().collect::<String>().trim().to_string()],
        )
    } else {
        (first.to_string(), Vec::new())
    };
    rest.extend(lines.iter().skip(1).map(|s| s.to_string()));
    let narrative = rest
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (
        title,
        if narrative.trim().is_empty() {
            None
        } else {
            Some(narrative.trim().to_string())
        },
    )
}

fn parse_observations(
    text: &str,
    _type_ids: &[String],
    first_type: &str,
) -> Vec<ParsedObservation> {
    let masked = mask_literal_markup(text);
    let mut out = Vec::new();
    for body in find_all_elements(text, &masked, "observation") {
        let obs_type = extract_type(body).unwrap_or_else(|| first_type.to_string());
        let title = unwrap_label_title(extract_field(body, "title"));
        let subtitle = extract_field(body, "subtitle");
        let narrative = extract_field(body, "narrative");
        let facts = extract_array(body, "facts", "fact");
        let concepts_raw = extract_array(body, "concepts", "concept");
        let concepts: Vec<String> = concepts_raw
            .iter()
            .map(|c| c.split(':').next().unwrap_or("").trim().to_string())
            .filter(|c| !c.is_empty() && *c != obs_type)
            .collect();
        let files_read = extract_array(body, "files_read", "file");
        let files_modified = extract_array(body, "files_modified", "file");
        let (mut title, mut narrative) = (title, narrative);
        if title.is_none() && narrative.is_none() && facts.is_empty() && concepts.is_empty() {
            let Some(prose) = unstructured_text(body) else {
                continue;
            };
            let (t, n) = salvage(&prose);
            title = Some(t);
            narrative = n;
        }
        out.push(ParsedObservation {
            obs_type,
            title,
            subtitle,
            facts,
            narrative,
            concepts,
            files_read,
            files_modified,
        });
    }
    out
}

fn parse_summary(text: &str) -> Option<ParsedSummary> {
    let masked = mask_literal_markup(text);
    let body = find_element(text, &masked, "summary")?;
    let s = ParsedSummary {
        request: extract_field(body, "request"),
        investigated: extract_field(body, "investigated"),
        learned: extract_field(body, "learned"),
        completed: extract_field(body, "completed"),
        next_steps: extract_field(body, "next_steps"),
        notes: extract_field(body, "notes"),
        skipped: false,
        skip_reason: None,
    };
    if s.request.is_none()
        && s.investigated.is_none()
        && s.learned.is_none()
        && s.completed.is_none()
        && s.next_steps.is_none()
        && s.notes.is_none()
    {
        return None;
    }
    Some(s)
}

/// Parses an observer reply. `type_ids` and `first_type` come from the mode.
pub fn parse_agent_xml(raw: &str, type_ids: &[String], first_type: &str) -> ParseResult {
    static ROOT: OnceLock<Regex> = OnceLock::new();
    static SKIP: OnceLock<Regex> = OnceLock::new();
    if raw.trim().is_empty() {
        return ParseResult::Invalid;
    }
    let raw = strip_code_fences(raw);
    let masked = mask_literal_markup(raw);
    let root = re(&ROOT, r"(?i)<(observation|summary)\b").captures(&masked);
    let skip = re(
        &SKIP,
        r#"(?i)<skip_summary(?:\s+reason\s*=\s*(?:"([^"]*)"|'([^']*)'))?\s*/>"#,
    )
    .captures(&masked);
    if let Some(s) = &skip {
        let s0 = s.get(0).expect("match");
        if root
            .as_ref()
            .map(|r| s0.start() < r.get(0).expect("m").start())
            .unwrap_or(true)
        {
            let reason = s
                .get(1)
                .or_else(|| s.get(2))
                .map(|m| decode_xml_references(&raw[m.start()..m.end()]));
            return ParseResult::Skip(reason);
        }
    }
    let Some(root) = root else {
        return ParseResult::Invalid;
    };
    if root[1].eq_ignore_ascii_case("observation") {
        let obs = parse_observations(raw, type_ids, first_type);
        if obs.is_empty() {
            ParseResult::Invalid
        } else {
            ParseResult::Observations(obs)
        }
    } else {
        match parse_summary(raw) {
            Some(s) => ParseResult::Summary(s),
            None => ParseResult::Invalid,
        }
    }
}

/// The numbers in `<duplicate_of id="N" />` tags, in order, without
/// repeats. The prompt numbers similar memories from 1; a tag outside
/// CDATA or a comment counts.
pub fn parse_duplicate_refs(raw: &str) -> Vec<u32> {
    static R: OnceLock<Regex> = OnceLock::new();
    let masked = mask_literal_markup(raw);
    let mut out = Vec::new();
    for c in re(
        &R,
        r#"(?i)<duplicate_of\s+id\s*=\s*(?:"\s*(\d+)\s*"|'\s*(\d+)\s*'|(\d+))\s*/?>"#,
    )
    .captures_iter(&masked)
    {
        let n = c
            .get(1)
            .or_else(|| c.get(2))
            .or_else(|| c.get(3))
            .and_then(|m| m.as_str().parse::<u32>().ok());
        if let Some(n) = n {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_refs() {
        assert_eq!(parse_duplicate_refs(r#"<duplicate_of id="3" />"#), vec![3]);
        assert_eq!(
            parse_duplicate_refs(
                "<duplicate_of id='2'/>\n<DUPLICATE_OF ID=5>\n<duplicate_of id=\" 2 \" />"
            ),
            vec![2, 5]
        );
        assert!(parse_duplicate_refs("<!-- <duplicate_of id=\"1\" /> -->").is_empty());
        assert!(parse_duplicate_refs("<duplicate_of id=\"x\" />").is_empty());
        assert!(parse_duplicate_refs("no tags").is_empty());
    }

    fn types() -> Vec<String> {
        crate::mode::Mode::code().type_ids()
    }

    fn obs(raw: &str) -> Vec<ParsedObservation> {
        match parse_agent_xml(raw, &types(), "bugfix") {
            ParseResult::Observations(o) => o,
            other => panic!("expected observations, got {other:?}"),
        }
    }

    // Cases modelled on claude-mem's tests/sdk/parser*.test.ts.
    #[test]
    fn full_observation() {
        let o = obs(r#"<observation>
  <type>feature</type>
  <title>Added OAuth &amp; PKCE</title>
  <subtitle>Login supports PKCE</subtitle>
  <facts><fact>src/auth.rs adds pkce()</fact><fact> </fact></facts>
  <narrative>Implemented the flow.</narrative>
  <concepts><concept>how-it-works</concept><concept>feature</concept><concept>gotcha: tokens expire</concept></concepts>
  <files_read><file>src/a.rs</file></files_read>
  <files_modified><file>src/auth.rs</file></files_modified>
</observation>"#);
        assert_eq!(o.len(), 1);
        let o = &o[0];
        assert_eq!(o.obs_type, "feature");
        assert_eq!(o.title.as_deref(), Some("Added OAuth & PKCE"));
        assert_eq!(o.facts, vec!["src/auth.rs adds pkce()"]);
        assert_eq!(o.concepts, vec!["how-it-works", "gotcha"]);
        assert_eq!(o.files_modified, vec!["src/auth.rs"]);
    }

    #[test]
    fn missing_type_uses_first_and_unknown_type_is_kept() {
        let o = obs("<observation><title>T</title></observation><observation><type>weird</type><title>U</title></observation>");
        assert_eq!(o[0].obs_type, "bugfix");
        assert_eq!(o[1].obs_type, "weird");
    }

    #[test]
    fn code_fences_and_case() {
        let o = obs("```xml\n<OBSERVATION><Type>change</Type><TITLE>x</TITLE></OBSERVATION>\n```");
        assert_eq!(o[0].obs_type, "change");
        assert_eq!(o[0].title.as_deref(), Some("x"));
    }

    #[test]
    fn prose_is_salvaged() {
        let o = obs(
            "<observation>The cache now expires after 5 minutes.\nIt was 1 hour.</observation>",
        );
        assert_eq!(
            o[0].title.as_deref(),
            Some("The cache now expires after 5 minutes.")
        );
        assert_eq!(o[0].narrative.as_deref(), Some("It was 1 hour."));
    }

    #[test]
    fn empty_observation_is_dropped() {
        assert_eq!(
            parse_agent_xml("<observation></observation>", &types(), "bugfix"),
            ParseResult::Invalid
        );
    }

    #[test]
    fn cdata_and_comments_are_not_markup() {
        let o = obs(
            "<observation><!-- <title>no</title> --><title><![CDATA[a <b>]]></title></observation>",
        );
        assert_eq!(o[0].title.as_deref(), Some("<![CDATA[a <b>]]>"));
    }

    #[test]
    fn label_wrapped_title() {
        let o = obs("<observation><title>[**title**: Real title]</title></observation>");
        assert_eq!(o[0].title.as_deref(), Some("Real title"));
    }

    #[test]
    fn skip_and_summary() {
        assert_eq!(
            parse_agent_xml(r#"<skip_summary reason="noise" />"#, &types(), "bugfix"),
            ParseResult::Skip(Some("noise".into()))
        );
        let s = match parse_agent_xml(
            "<summary><request>r</request><completed>done &lt;x&gt;</completed></summary>",
            &types(),
            "bugfix",
        ) {
            ParseResult::Summary(s) => s,
            o => panic!("{o:?}"),
        };
        assert_eq!(s.completed.as_deref(), Some("done <x>"));
        assert!(s.has_progress());
        assert_eq!(
            parse_agent_xml("<summary>nothing</summary>", &types(), "bugfix"),
            ParseResult::Invalid
        );
        assert_eq!(
            parse_agent_xml("Skipping, nothing here", &types(), "bugfix"),
            ParseResult::Invalid
        );
    }

    #[test]
    fn numeric_entities() {
        assert_eq!(decode_xml_references("&#65;&#x42;&#1;"), "AB&#1;");
    }
}
