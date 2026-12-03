//! The `none` provider: observations and summaries without a model.
//!
//! One observation per tool event. The type comes from the tool (edits are
//! `change`, reads and searches are `discovery`), the title from the tool and
//! its main argument ("Edited src/login.rs", "Ran cargo test (failed)"),
//! facts from the arguments and the first lines of the result, files from
//! known path arguments, and the narrative from the (already redacted)
//! input and output, cut. A `Read` of a file the session already read is
//! skipped as noise. Everything is searchable by keyword.

use async_trait::async_trait;
use cmr_core::jobs::{ObservationJob, SummaryJob};
use cmr_core::parser::{ParsedObservation, ParsedSummary};
use cmr_core::Mode;
use serde_json::Value;

use crate::{Compressor, Observed, ProviderError, Summarized};

pub struct NoneProvider {
    mode: Mode,
}

impl NoneProvider {
    pub fn new(mode: Mode) -> Self {
        NoneProvider { mode }
    }

    fn pick_type(&self, wanted: &str) -> String {
        if self.mode.type_ids().iter().any(|t| t == wanted) {
            wanted.to_string()
        } else {
            self.mode.first_type().to_string()
        }
    }

    fn pick_concepts(&self, wanted: &[&str]) -> Vec<String> {
        let known = self.mode.concept_ids();
        wanted
            .iter()
            .filter(|c| known.iter().any(|k| k == *c))
            .map(|c| c.to_string())
            .collect()
    }
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn one_line(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    cut(line, max)
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}...", text.chars().take(max).collect::<String>())
    }
}

fn rel(path: &str, cwd: Option<&str>) -> String {
    if let Some(c) = cwd {
        let c = c.trim_end_matches('/');
        if let Some(r) = path.strip_prefix(c).and_then(|r| r.strip_prefix('/')) {
            if !r.is_empty() {
                return r.to_string();
            }
        }
    }
    path.to_string()
}

/// The response as text: Bash's stdout and stderr, a string, or JSON.
fn response_text(v: &Value) -> String {
    let v = match v {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| v.clone()),
        other => other.clone(),
    };
    match &v {
        Value::String(s) => s.clone(),
        Value::Object(m) => {
            let mut parts = Vec::new();
            for key in [
                "stdout", "stderr", "error", "output", "content", "result", "text",
            ] {
                if let Some(x) = m.get(key) {
                    match x {
                        Value::String(s) if !s.trim().is_empty() => parts.push(s.clone()),
                        Value::Array(a) => {
                            for item in a {
                                if let Some(t) = item.get("text").and_then(Value::as_str) {
                                    parts.push(t.to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(f) = m
                .get("file")
                .and_then(|f| f.get("content"))
                .and_then(Value::as_str)
            {
                parts.push(f.to_string());
            }
            if parts.is_empty() {
                serde_json::to_string(&v).unwrap_or_default()
            } else {
                parts.join("\n")
            }
        }
        Value::Null => String::new(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn input_value(v: &Value) -> Value {
    match v {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| v.clone()),
        other => other.clone(),
    }
}

#[async_trait]
impl Compressor for NoneProvider {
    fn id(&self) -> String {
        "none".into()
    }

    async fn observe(&self, job: &ObservationJob) -> Result<Observed, ProviderError> {
        Ok(self.observe_sync(job))
    }

    async fn summarize(&self, job: &SummaryJob) -> Result<Summarized, ProviderError> {
        Ok(self.summarize_sync(job))
    }
}

impl NoneProvider {
    pub fn observe_sync(&self, job: &ObservationJob) -> Observed {
        let input = input_value(&job.tool_input);
        let cwd = job.cwd.as_deref();
        let tool = job.tool_name.as_str();
        let file = s(&input, "file_path").or_else(|| s(&input, "notebook_path"));
        let failed = job.failed
            || job
                .tool_response
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let mut files_read = Vec::new();
        let mut files_modified = Vec::new();
        let (kind, title, concepts): (&str, String, Vec<&str>) = match tool {
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "str_replace_based_edit_tool" => {
                let f = file.unwrap_or("a file");
                if let Some(f) = file {
                    files_modified.push(f.to_string());
                }
                let verb = match tool {
                    "Write" => "Wrote",
                    "NotebookEdit" => "Edited notebook",
                    _ => "Edited",
                };
                (
                    "change",
                    format!("{verb} {}", rel(f, cwd)),
                    vec!["what-changed"],
                )
            }
            "Read" => {
                let Some(f) = file else {
                    return Observed::Skipped(Some("read without a path".into()));
                };
                if job.files_already_read.iter().any(|r| r == f) {
                    return Observed::Skipped(Some("file already read in this session".into()));
                }
                files_read.push(f.to_string());
                (
                    "discovery",
                    format!("Read {}", rel(f, cwd)),
                    vec!["how-it-works"],
                )
            }
            "Grep" => {
                let pat = s(&input, "pattern").unwrap_or("");
                let where_ = s(&input, "path")
                    .map(|p| format!(" in {}", rel(p, cwd)))
                    .unwrap_or_default();
                (
                    "discovery",
                    format!("Searched for \"{}\"{where_}", cut(pat, 60)),
                    vec!["how-it-works"],
                )
            }
            "Glob" => {
                let pat = s(&input, "pattern").unwrap_or("");
                (
                    "discovery",
                    format!("Listed files matching {}", cut(pat, 80)),
                    vec!["how-it-works"],
                )
            }
            "LS" => {
                let p = s(&input, "path").unwrap_or(".");
                (
                    "discovery",
                    format!("Listed {}", rel(p, cwd)),
                    vec!["how-it-works"],
                )
            }
            "Bash" => {
                let cmd = s(&input, "command").unwrap_or("");
                (
                    "discovery",
                    format!("Ran {}", one_line(cmd, 80)),
                    if failed {
                        vec!["problem-solution"]
                    } else {
                        vec!["how-it-works"]
                    },
                )
            }
            "WebFetch" => (
                "discovery",
                format!(
                    "Fetched {}",
                    s(&input, "url").map(|u| cut(u, 100)).unwrap_or_default()
                ),
                vec!["how-it-works"],
            ),
            "WebSearch" => (
                "discovery",
                format!(
                    "Searched the web for \"{}\"",
                    s(&input, "query").map(|q| cut(q, 80)).unwrap_or_default()
                ),
                vec!["how-it-works"],
            ),
            "Task" | "Agent" => (
                "discovery",
                format!(
                    "Delegated: {}",
                    s(&input, "description")
                        .or_else(|| s(&input, "prompt"))
                        .map(|d| one_line(d, 80))
                        .unwrap_or_default()
                ),
                vec!["how-it-works"],
            ),
            _ => {
                let main = file
                    .map(|f| rel(f, cwd))
                    .or_else(|| {
                        ["path", "query", "pattern", "url", "command", "name"]
                            .iter()
                            .find_map(|k| s(&input, k))
                            .map(|v| one_line(v, 60))
                    })
                    .map(|m| format!(" {m}"))
                    .unwrap_or_default();
                if let Some(f) = file {
                    files_read.push(f.to_string());
                }
                (
                    "discovery",
                    format!("Used {tool}{main}"),
                    vec!["how-it-works"],
                )
            }
        };
        let title = if failed {
            format!("{title} (failed)")
        } else {
            title
        };

        let mut facts = Vec::new();
        if let Value::Object(m) = &input {
            for (k, v) in m.iter().take(6) {
                let text = match v {
                    Value::String(s) => one_line(s, 160),
                    Value::Null => continue,
                    other => cut(&other.to_string(), 160),
                };
                if !text.is_empty() {
                    facts.push(format!("{k}: {text}"));
                }
            }
        }
        let out = response_text(&job.tool_response);
        for line in out.lines().map(str::trim).filter(|l| !l.is_empty()).take(3) {
            facts.push(cut(line, 200));
        }
        let input_text = serde_json::to_string_pretty(&input).unwrap_or_default();
        let narrative = format!(
            "{tool} {}.\nInput:\n{}\nOutput:\n{}",
            if failed { "failed" } else { "succeeded" },
            cmr_core::prompts::truncate_prompt_text(&input_text, 1500),
            cmr_core::prompts::truncate_prompt_text(&out, 1500),
        );
        Observed::Observations(vec![ParsedObservation {
            obs_type: self.pick_type(kind),
            title: Some(title),
            subtitle: s(&input, "description").map(|d| one_line(d, 160)),
            facts,
            narrative: Some(narrative),
            concepts: self.pick_concepts(&concepts),
            files_read,
            files_modified,
        }])
    }

    pub fn summarize_sync(&self, job: &SummaryJob) -> Summarized {
        let changed: Vec<&str> = job
            .observations
            .iter()
            .filter(|(t, _)| matches!(t.as_str(), "change" | "feature" | "bugfix" | "refactor"))
            .map(|(_, title)| title.as_str())
            .collect();
        let looked: Vec<&str> = job
            .observations
            .iter()
            .filter(|(t, _)| !matches!(t.as_str(), "change" | "feature" | "bugfix" | "refactor"))
            .map(|(_, title)| title.as_str())
            .collect();
        let list = |items: &[&str]| -> Option<String> {
            if items.is_empty() {
                return None;
            }
            let mut v: Vec<&str> = Vec::new();
            for i in items {
                if !v.contains(i) {
                    v.push(i);
                }
            }
            let more = v.len().saturating_sub(12);
            let mut text = v.into_iter().take(12).collect::<Vec<_>>().join("; ");
            if more > 0 {
                text.push_str(&format!("; and {more} more"));
            }
            Some(text)
        };
        let notes = job
            .last_assistant_message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| cut(m, 600));
        let summary = ParsedSummary {
            request: job
                .user_request
                .as_deref()
                .map(|r| one_line(r, 200))
                .filter(|r| !r.is_empty()),
            investigated: list(&looked),
            learned: None,
            completed: list(&changed),
            next_steps: None,
            notes,
            skipped: false,
            skip_reason: None,
        };
        if summary.has_progress() {
            Summarized::Summary(summary)
        } else {
            Summarized::Skipped(Some("nothing recorded".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p() -> NoneProvider {
        NoneProvider::new(Mode::code())
    }

    fn job(tool: &str, input: Value, response: Value) -> ObservationJob {
        ObservationJob {
            tool_name: tool.into(),
            tool_input: input,
            tool_response: response,
            cwd: Some("/w/proj".into()),
            occurred_at_epoch: 1,
            ..Default::default()
        }
    }

    fn one(o: Observed) -> ParsedObservation {
        match o {
            Observed::Observations(mut v) => v.remove(0),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn edit_is_a_change() {
        let o = one(p().observe_sync(&job(
            "Edit",
            json!({"file_path": "/w/proj/src/login.rs", "old_string": "a", "new_string": "b"}),
            json!({"filePath": "/w/proj/src/login.rs"}),
        )));
        assert_eq!(o.obs_type, "change");
        assert_eq!(o.title.as_deref(), Some("Edited src/login.rs"));
        assert_eq!(o.files_modified, vec!["/w/proj/src/login.rs"]);
        assert_eq!(o.concepts, vec!["what-changed"]);
    }

    #[test]
    fn failed_bash() {
        let mut j = job(
            "Bash",
            json!({"command": "cargo test\n--quiet", "description": "Run tests"}),
            json!({"stdout": "", "stderr": "error: 2 tests failed"}),
        );
        j.failed = true;
        let o = one(p().observe_sync(&j));
        assert_eq!(o.title.as_deref(), Some("Ran cargo test (failed)"));
        assert_eq!(o.subtitle.as_deref(), Some("Run tests"));
        assert!(o.facts.iter().any(|f| f.contains("2 tests failed")));
        assert_eq!(o.concepts, vec!["problem-solution"]);
    }

    #[test]
    fn reread_is_skipped() {
        let mut j = job("Read", json!({"file_path": "/w/proj/a.rs"}), json!("x"));
        assert!(matches!(p().observe_sync(&j), Observed::Observations(_)));
        j.files_already_read = vec!["/w/proj/a.rs".into()];
        assert!(matches!(p().observe_sync(&j), Observed::Skipped(_)));
    }

    #[test]
    fn summary_from_titles() {
        let s = match p().summarize_sync(&SummaryJob {
            user_request: Some("Fix login\nplease".into()),
            observations: vec![
                ("discovery".into(), "Read src/a.rs".into()),
                ("change".into(), "Edited src/a.rs".into()),
            ],
            last_assistant_message: Some("Fixed it.".into()),
            ..Default::default()
        }) {
            Summarized::Summary(s) => s,
            o => panic!("{o:?}"),
        };
        assert_eq!(s.request.as_deref(), Some("Fix login"));
        assert_eq!(s.completed.as_deref(), Some("Edited src/a.rs"));
        assert_eq!(s.investigated.as_deref(), Some("Read src/a.rs"));
        assert_eq!(s.notes.as_deref(), Some("Fixed it."));
        assert!(matches!(
            p().summarize_sync(&SummaryJob::default()),
            Summarized::Skipped(_)
        ));
    }
}
