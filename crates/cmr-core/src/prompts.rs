//! Prompt building, after claude-mem's `src/sdk/prompts.ts`.
//!
//! The text, the XML skeleton, the field limits (16,000 characters, 60 %
//! head and 30 % tail with an `<elided .../>` marker) and image stripping are
//! the same. The framing differs on purpose (DESIGN.md 3.4, 3.5): each item
//! is one self-contained request (system = observer instructions, user = the
//! user's request, the session's recent titles and the tool event) instead
//! of a turn in a long observer conversation, so a replayed item is correct.

use serde_json::Value;

use crate::jobs::{ObservationJob, SummaryJob};
use crate::mode::Mode;
use crate::privacy::has_redaction_marker;

pub const FIELD_MAX_CHARS: usize = 16_000;
const HEAD_RATIO: f64 = 0.6;
const TAIL_RATIO: f64 = 0.3;

pub const REDACTION_MARKER_HINT: &str = "If you see a \"<redacted type='...'/>\" marker, that field was a recognized secret pattern and was removed before storage. Treat it as a placeholder; do not infer the literal value or copy the marker itself into generated memory content.";

pub const OBSERVATION_SCHEMA_REMINDER: &str = "Your previous reply used tags outside the observation format. Use only <type>, <title>, <subtitle>, <facts>, <narrative>, <concepts>, <files_read> and <files_modified> inside each <observation>.";

/// A prompt as a system and a user message. The CLI provider joins them.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub system: String,
    pub user: String,
}

impl Prompt {
    pub fn joined(&self) -> String {
        format!("{}\n\n{}", self.system, self.user)
    }
}

/// Keeps the head and tail of an oversized text with an elision marker.
pub fn truncate_prompt_text(raw: &str, max_chars: usize) -> String {
    let n = raw.chars().count();
    if n <= max_chars {
        return raw.to_string();
    }
    let head_n = (max_chars as f64 * HEAD_RATIO).floor() as usize;
    let tail_n = (max_chars as f64 * TAIL_RATIO).floor() as usize;
    let head: String = raw.chars().take(head_n).collect();
    let tail: String = raw.chars().skip(n - tail_n).collect();
    let elided = n - head_n - tail_n;
    format!(
        "{head}\n... <elided chars=\"{elided}\" original_size_chars=\"{n}\" reason=\"oversize\" /> ...\n{tail}"
    )
}

const ELIDED: &str = "image data withheld from the observer";

fn is_data_url(s: &str) -> bool {
    s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:"))
}

/// Replaces image payloads (Anthropic, Claude Read, MCP and OpenAI content
/// blocks, and long `data:image/...;base64,` strings) with a short marker.
pub fn strip_image_payloads(value: &Value) -> Value {
    strip_images(value, 0)
}

fn strip_images(value: &Value, depth: usize) -> Value {
    if depth > 12 {
        return value.clone();
    }
    match value {
        Value::String(s) => Value::String(elide_data_image_url(s)),
        Value::Array(a) => Value::Array(a.iter().map(|v| strip_images(v, depth + 1)).collect()),
        Value::Object(m) => {
            let ty = m.get("type").and_then(Value::as_str);
            if ty == Some("image") {
                if let Some(Value::Object(src)) = m.get("source") {
                    if src.contains_key("elided") {
                        return value.clone();
                    }
                    let url_ok = src
                        .get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|u| !is_data_url(u));
                    if url_ok {
                        return value.clone();
                    }
                    let mut e = serde_json::Map::new();
                    e.insert("elided".into(), ELIDED.into());
                    if let Some(mt) = src.get("media_type") {
                        e.insert("media_type".into(), mt.clone());
                    }
                    if let Some(Value::String(d)) = src.get("data") {
                        e.insert("bytes".into(), d.len().into());
                    }
                    return serde_json::json!({"type": "image", "source": e});
                }
                if let Some(Value::Object(file)) = m.get("file") {
                    if let Some(Value::String(b)) = file.get("base64") {
                        let mut e = serde_json::Map::new();
                        e.insert("elided".into(), ELIDED.into());
                        if let Some(t) = file.get("type") {
                            e.insert("media_type".into(), t.clone());
                        }
                        e.insert("bytes".into(), b.len().into());
                        return serde_json::json!({"type": "image", "file": e});
                    }
                }
                if let Some(Value::String(d)) = m.get("data") {
                    let mut e = serde_json::Map::new();
                    e.insert("type".into(), "image".into());
                    e.insert("elided".into(), ELIDED.into());
                    e.insert("bytes".into(), d.len().into());
                    if let Some(mt) = m.get("mimeType") {
                        e.insert("mimeType".into(), mt.clone());
                    }
                    return Value::Object(e);
                }
            }
            if ty == Some("image_url") {
                if let Some(Value::Object(iu)) = m.get("image_url") {
                    if let Some(Value::String(u)) = iu.get("url") {
                        if is_data_url(u) {
                            return serde_json::json!({
                                "type": "image_url",
                                "image_url": {"elided": ELIDED, "bytes": u.len()}
                            });
                        }
                    }
                }
                return value.clone();
            }
            Value::Object(
                m.iter()
                    .map(|(k, v)| (k.clone(), strip_images(v, depth + 1)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

fn elide_data_image_url(s: &str) -> String {
    if s.len() < 1024 {
        return s.to_string();
    }
    // Cut on a character boundary: byte 256 may fall inside a character.
    let head = &s[..s.floor_char_boundary(256)];
    let lower = head.to_ascii_lowercase();
    if !lower.starts_with("data:image/") {
        return s.to_string();
    }
    let Some(comma) = head.find(',') else {
        return s.to_string();
    };
    let prefix = &head[..comma + 1];
    if !prefix.to_ascii_lowercase().contains(";base64,") {
        return s.to_string();
    }
    let mime = &prefix[5..prefix.find(';').unwrap_or(comma)];
    format!(
        "data:{mime};base64,<elided {} bytes>",
        s.len() - prefix.len()
    )
}

/// A JSON value as the prompt shows it: pretty JSON, a string that holds
/// JSON parsed first (claude-mem does the same), images stripped, cut to
/// the field limit.
pub fn prompt_field(value: &Value, max_chars: usize) -> String {
    let parsed = match value {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| value.clone()),
        other => other.clone(),
    };
    let stripped = strip_image_payloads(&parsed);
    let text = serde_json::to_string_pretty(&stripped).unwrap_or_default();
    truncate_prompt_text(&text, max_chars)
}

fn observation_skeleton(mode: &Mode) -> String {
    let types = mode.type_ids().join(" | ");
    format!(
        "{header}\n\n<observation>\n  <type>[ {types} ]</type>\n  <!--\n    {tg}\n  -->\n  <title>{t}</title>\n  <subtitle>{st}</subtitle>\n  <facts>\n    <fact>{f}</fact>\n    <fact>{f}</fact>\n    <fact>{f}</fact>\n  </facts>\n  <!--\n    {fg}\n  -->\n  <narrative>{n}</narrative>\n  <concepts>\n    <concept>{c}</concept>\n    <concept>{c}</concept>\n  </concepts>\n  <!--\n    {cg}\n  -->\n  <files_read>\n    <file>{file}</file>\n    <file>{file}</file>\n  </files_read>\n  <files_modified>\n    <file>{file}</file>\n    <file>{file}</file>\n  </files_modified>\n</observation>\n{ex}\n\n{footer}",
        header = mode.prompt("output_format_header"),
        tg = mode.prompt("type_guidance"),
        t = mode.prompt("xml_title_placeholder"),
        st = mode.prompt("xml_subtitle_placeholder"),
        f = mode.prompt("xml_fact_placeholder"),
        fg = mode.prompt("field_guidance"),
        n = mode.prompt("xml_narrative_placeholder"),
        c = mode.prompt("xml_concept_placeholder"),
        cg = mode.prompt("concept_guidance"),
        file = mode.prompt("xml_file_placeholder"),
        ex = mode.prompt("format_examples"),
        footer = mode.prompt("footer"),
    )
}

/// The observer instructions (claude-mem: `observerInstructions`).
pub fn observer_instructions(mode: &Mode) -> String {
    format!(
        "{}\n\n{}\n\n{}\n\n{}\n\n{}\n\n{}",
        mode.prompt("system_identity"),
        mode.prompt("observer_role"),
        mode.prompt("spatial_awareness"),
        mode.prompt("recording_focus"),
        mode.prompt("skip_guidance"),
        observation_skeleton(mode)
    )
}

fn iso(epoch_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_ms)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default()
}

fn prior_titles_block(titles: &[String]) -> String {
    if titles.is_empty() {
        return String::new();
    }
    let list = titles
        .iter()
        .map(|t| format!("- {t}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "\n<already_recorded>\n{list}\n</already_recorded>\n\nThe titles above are what you have already recorded for this session. Do not record the same fact again.\n"
    )
}

fn similar_memories_block(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let list = lines
        .iter()
        .enumerate()
        .map(|(i, l)| format!("[{}] {l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "\n<existing_memories>\n{list}\n</existing_memories>\n\nThese memories were recorded in earlier sessions of this project. If this tool use only shows what one of them already says, do not record it again: reply with <duplicate_of id=\"N\" /> using its number in brackets, and nothing else. Record an <observation> only for something new, such as a change, a new finding, or a fact that now differs.\n"
    )
}

/// The prompt for one tool event.
pub fn observation_prompt(job: &ObservationJob, mode: &Mode) -> Prompt {
    let request = job
        .user_request
        .as_deref()
        .map(|r| truncate_prompt_text(r, FIELD_MAX_CHARS))
        .unwrap_or_default();
    let day = iso(job.occurred_at_epoch)
        .get(..10)
        .unwrap_or("")
        .to_string();
    let params = prompt_field(&job.tool_input, FIELD_MAX_CHARS);
    let mut outcome_value = job.tool_response.clone();
    if job.failed && !outcome_value.is_object() {
        outcome_value = serde_json::json!({"is_error": true, "error": outcome_value});
    }
    let outcome = prompt_field(&outcome_value, FIELD_MAX_CHARS);
    let redaction_hint = if has_redaction_marker(&(params.clone() + &outcome)) {
        format!("\n{REDACTION_MARKER_HINT}\n")
    } else {
        String::new()
    };
    let cwd = job
        .cwd
        .as_deref()
        .map(|c| format!("\n  <working_directory>{c}</working_directory>"))
        .unwrap_or_default();
    let user = format!(
        "<observed_from_primary_session>\n  <user_request>{request}</user_request>\n  <requested_at>{day}</requested_at>\n</observed_from_primary_session>\n{prior}\n{start}\n\n<observed_from_primary_session>\n  <what_happened>{tool}</what_happened>\n  <occurred_at>{at}</occurred_at>{cwd}\n  <parameters>{params}</parameters>\n  <outcome>{outcome}</outcome>\n</observed_from_primary_session>\n\nIf a <parameters> or <outcome> block above contains an \"<elided chars=... />\" marker, that field was truncated to fit the observer's context window. Describe only what you can see in the kept portion and do not infer details about the elided range.\n{redaction_hint}\nReturn either one or more <observation>...</observation> blocks, or <skip_summary reason=\"noise\" /> if this tool use should be skipped{dup_choice}.\nConcrete debugging findings from logs, queue state, database rows, session routing, or code-path inspection count as durable discoveries and should be recorded.\nNever reply with an empty response, or with prose such as \"Skipping\", \"No substantive tool executions\", or any explanation outside XML. Only <observation> blocks{dup_also} or the <skip_summary /> sentinel complete this tool use; anything else is asked again once, then discarded.{restate}",
        prior = prior_titles_block(&job.recent_titles) + &similar_memories_block(&job.similar_memories),
        start = mode.prompt("header_memory_start"),
        tool = job.tool_name,
        at = iso(job.occurred_at_epoch),
        dup_also = if job.similar_memories.is_empty() {
            ""
        } else {
            ", <duplicate_of id=\"N\" />"
        },
        dup_choice = if job.similar_memories.is_empty() {
            ""
        } else {
            ", or <duplicate_of id=\"N\" /> if it only repeats an existing memory"
        },
        restate = if job.restate_schema {
            format!("\n{OBSERVATION_SCHEMA_REMINDER}")
        } else {
            String::new()
        },
    );
    Prompt {
        system: observer_instructions(mode),
        user,
    }
}

/// The prompt for a summary (claude-mem: `buildSummaryPrompt`), plus the
/// session's observation titles so the model sees what was done even when
/// the last assistant message is short.
pub fn summary_prompt(job: &SummaryJob, mode: &Mode) -> Prompt {
    let last = job
        .last_assistant_message
        .as_deref()
        .map(|m| truncate_prompt_text(m, FIELD_MAX_CHARS))
        .unwrap_or_default();
    let hint = if has_redaction_marker(&last) {
        format!("\n{REDACTION_MARKER_HINT}\n")
    } else {
        String::new()
    };
    let request = job
        .user_request
        .as_deref()
        .map(|r| {
            format!(
                "<user_request>{}</user_request>\n\n",
                truncate_prompt_text(r, FIELD_MAX_CHARS)
            )
        })
        .unwrap_or_default();
    let recorded = if job.observations.is_empty() {
        String::new()
    } else {
        let list = job
            .observations
            .iter()
            .map(|(t, title)| format!("- [{t}] {title}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("<recorded_observations>\n{list}\n</recorded_observations>\n\n")
    };
    let user = format!(
        "--- MODE SWITCH: PROGRESS SUMMARY ---\n⚠️ CRITICAL TAG REQUIREMENT — READ CAREFULLY:\n• You MUST wrap your ENTIRE response in <summary>...</summary> tags.\n• Do NOT use <observation> tags. <observation> output will be DISCARDED and cause a system error.\n• The ONLY accepted root tag is <summary>. Any other root tag is a protocol violation.\n\n{cp}\n{si}\n\n{request}{recorded}{label}\n{last}\n{hint}\n{fmt}\n<summary>\n  <request>{p_req}</request>\n  <investigated>{p_inv}</investigated>\n  <learned>{p_lea}</learned>\n  <completed>{p_com}</completed>\n  <next_steps>{p_nex}</next_steps>\n  <notes>{p_not}</notes>\n</summary>\n\nREMINDER: Your response MUST use <summary> as the root tag, NOT <observation>.\nInclude known progress in at least one of <investigated>, <learned>, <completed>, or <notes>. Neither <request> nor <next_steps>, alone or together, counts as progress. Do not invent progress to fill fields; notes-only summaries are accepted.\nIf there is genuinely nothing to summarize, reply with exactly <skip_summary reason=\"nothing durable\" /> instead of an empty response or prose.\n{footer}",
        cp = mode.prompt("header_summary_checkpoint"),
        si = mode.prompt("summary_instruction"),
        label = mode.prompt("summary_context_label"),
        fmt = mode.prompt("summary_format_instruction"),
        p_req = mode.prompt("xml_summary_request_placeholder"),
        p_inv = mode.prompt("xml_summary_investigated_placeholder"),
        p_lea = mode.prompt("xml_summary_learned_placeholder"),
        p_com = mode.prompt("xml_summary_completed_placeholder"),
        p_nex = mode.prompt("xml_summary_next_steps_placeholder"),
        p_not = mode.prompt("xml_summary_notes_placeholder"),
        footer = mode.prompt("summary_footer"),
    );
    Prompt {
        system: format!(
            "{}\n\n{}",
            mode.prompt("system_identity"),
            mode.prompt("observer_role")
        ),
        user,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_keeps_head_and_tail() {
        let s = "a".repeat(100) + &"b".repeat(100);
        let t = truncate_prompt_text(&s, 100);
        assert!(t.starts_with(&"a".repeat(60)));
        assert!(t.ends_with(&"b".repeat(30)));
        assert!(
            t.contains("<elided chars=\"110\" original_size_chars=\"200\" reason=\"oversize\" />")
        );
        assert_eq!(truncate_prompt_text("short", 100), "short");
    }

    #[test]
    fn images_are_stripped() {
        let big = "A".repeat(5000);
        let v = serde_json::json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": big}},
            {"type": "image", "file": {"base64": big, "type": "image/png"}},
            {"type": "image", "data": big, "mimeType": "image/png"},
            {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{big}")}},
            {"shot": format!("data:image/jpeg;base64,{big}")},
            {"type": "text", "text": "keep"}
        ]);
        let s = strip_image_payloads(&v);
        let text = s.to_string();
        assert!(!text.contains(&big));
        assert!(text.contains("keep"));
        assert!(text.contains("data:image/jpeg;base64,<elided 5000 bytes>"));
    }

    // A long string with a multi-byte character across byte 256 (here an en
    // dash at 254..257) panicked the worker's runners on 2026-12-04, and the
    // queue stood still until its items expired. Cyrillic across byte 5 hit
    // the data URL check the same way.
    #[test]
    fn image_stripping_cuts_on_character_boundaries() {
        let long = format!("{}\u{2013}{}", "a".repeat(254), "b".repeat(2000));
        assert_eq!(
            strip_image_payloads(&serde_json::json!(long)),
            serde_json::json!(long)
        );
        let cyr = "Монгол".repeat(300);
        assert_eq!(
            strip_image_payloads(&serde_json::json!(cyr)),
            serde_json::json!(cyr)
        );
        let v = serde_json::json!([
            {"type": "image", "source": {"url": "Монгол"}},
            {"type": "image_url", "image_url": {"url": "Монгол"}}
        ]);
        assert_eq!(strip_image_payloads(&v), v);
    }

    #[test]
    fn observation_prompt_has_the_event() {
        let mode = Mode::code();
        let job = ObservationJob {
            tool_name: "Edit".into(),
            tool_input: serde_json::json!({"file_path": "/x/a.rs"}),
            tool_response: serde_json::json!("ok"),
            occurred_at_epoch: 1_700_000_000_000,
            user_request: Some("fix it".into()),
            recent_titles: vec!["Earlier".into()],
            ..Default::default()
        };
        let p = observation_prompt(&job, &mode);
        assert!(p.system.contains("<observation>"));
        assert!(p.user.contains("<what_happened>Edit</what_happened>"));
        assert!(p.user.contains("<user_request>fix it</user_request>"));
        assert!(p.user.contains("- Earlier"));
        assert!(p.user.contains("2023-11-14T22:13:20.000Z"));
    }
}
