//! Privacy tags and secret redaction, applied in the hook process before
//! anything is stored or sent to a provider.
//!
//! Tag stripping follows claude-mem's `src/utils/tag-stripping.ts`: a block
//! is removed only when a real close tag exists, a close pairs with the
//! earliest still-open tag of its name, and nested or overlapping blocks
//! are merged. An unclosed `<private>` in prose is left alone.
//!
//! Redaction follows `src/utils/redaction.ts`: the same pattern names and the
//! same `<redacted type='name'/>` marker. Rust's `regex` has no look-around,
//! so each pattern matches its key or prefix too and only the secret part is
//! replaced. Generic `KEY=value` patterns are on by default here (claude-mem:
//! opt-in), see DESIGN.md 3.12.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::config::PrivacyConfig;

/// Tags whose blocks never reach memory: claude-mem's list plus our own
/// injected context tag.
pub const TAG_NAMES: &[&str] = &[
    "private",
    "claude-mem-context",
    "cmr-context",
    "system_instruction",
    "system-instruction",
    "persisted-output",
    "system-reminder",
];

/// Removes every balanced memory-tag block. Returns the text and how many
/// blocks were removed.
pub fn strip_memory_tags(input: &str) -> (String, usize) {
    if !input.contains('<') {
        return (input.to_string(), 0);
    }
    let bytes = input.as_bytes();
    let len = bytes.len();
    // next_gt[j] = index of the first '>' at or after j.
    let mut next_gt = vec![len; len + 1];
    for j in (0..len).rev() {
        next_gt[j] = if bytes[j] == b'>' { j } else { next_gt[j + 1] };
    }
    struct Open {
        start: usize,
        attr_end: usize,
    }
    let mut opens: Vec<(&str, Vec<Open>, usize)> =
        TAG_NAMES.iter().map(|n| (*n, Vec::new(), 0)).collect();
    let mut removed: Vec<(usize, usize)> = Vec::new();
    let mut total = 0;
    let mut i = 0;
    let is_name_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
    let is_name_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Close tag: </name\s*>
        if i + 1 < len && bytes[i + 1] == b'/' && i + 2 < len && is_name_start(bytes[i + 2]) {
            let mut j = i + 2;
            while j < len && is_name_char(bytes[j]) {
                j += 1;
            }
            let name = &input[i + 2..j];
            let mut k = j;
            while k < len && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < len && bytes[k] == b'>' {
                let end = k + 1;
                if let Some(entry) = opens.iter_mut().find(|(n, _, _)| *n == name) {
                    if entry.2 < entry.1.len() {
                        let open = &entry.1[entry.2];
                        if i >= open.attr_end {
                            removed.push((open.start, end));
                            entry.2 += 1;
                            total += 1;
                        }
                    }
                }
                i = end;
                continue;
            }
        }
        // Open tag: <name
        if i + 1 < len && is_name_start(bytes[i + 1]) {
            let mut j = i + 1;
            while j < len && is_name_char(bytes[j]) {
                j += 1;
            }
            let name = &input[i + 1..j];
            if let Some(entry) = opens.iter_mut().find(|(n, _, _)| *n == name) {
                entry.1.push(Open {
                    start: i,
                    attr_end: next_gt[j],
                });
                i = j;
                continue;
            }
        }
        i += 1;
    }
    if removed.is_empty() {
        return (input.to_string(), 0);
    }
    removed.sort();
    let mut out = String::with_capacity(len);
    let mut cursor = 0;
    for (start, end) in removed {
        if start > cursor {
            out.push_str(&input[cursor..start]);
        }
        if end > cursor {
            cursor = end;
        }
    }
    out.push_str(&input[cursor..]);
    (out, total)
}

/// Redaction marker for a pattern name.
pub fn marker(name: &str) -> String {
    format!("<redacted type='{name}'/>")
}

/// Fields over this many characters are replaced whole (fail closed), as in
/// claude-mem.
pub const MAX_REDACT_CHARS: usize = 1024 * 1024;
pub const OVERSIZE_MARKER: &str = "<redacted type='oversize'/>";

struct Pattern {
    name: String,
    re: Regex,
    /// Capture group holding the secret; 0 = the whole match.
    group: usize,
    /// The secret must contain a letter (generic patterns).
    needs_letter: bool,
    /// Reject a match followed by a word character.
    word_end: bool,
}

fn p(name: &str, re: &str) -> Pattern {
    Pattern {
        name: name.into(),
        re: Regex::new(re).unwrap_or_else(|e| panic!("pattern {name}: {e}")),
        group: 0,
        needs_letter: false,
        word_end: false,
    }
}

fn pg(name: &str, re: &str, group: usize) -> Pattern {
    Pattern {
        group,
        ..p(name, re)
    }
}

fn pw(name: &str, re: &str) -> Pattern {
    Pattern {
        word_end: true,
        ..p(name, re)
    }
}

const OPT_QUOTE: &str = r#"(?:\\{0,3}["'])?"#;
const SPACE: &str = r"\s{0,8}";
const GENERIC_VALUE: &str = r"[A-Za-z0-9_.\-+/=~@#$%^*!?]{8,}";

fn keyed(key: &str, value: &str) -> String {
    format!(r"({key}{OPT_QUOTE}{SPACE}[=:]{SPACE}{OPT_QUOTE})({value})")
}

fn builtin_patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            pg(
                "cookie_header",
                &format!(r#"(?i)(\b(?:set-)?cookie{OPT_QUOTE}{SPACE}[=:]{SPACE}(?:\[{SPACE})?{OPT_QUOTE})([^ \t\\\n\r"'`<][^\\\n\r"'`<]{{3,}})"#),
                2,
            ),
            pg(
                "url_credentials",
                r#"(?i)(\b[a-z][a-z0-9+.-]*://[^\s:/@'"<>]*:)([^\s/@'"<>${][^\s/@'"<>]*)@"#,
                2,
            ),
            p("aws_access_key", r"(?:AKIA|ASIA)[0-9A-Z]{16}"),
            pg(
                "aws_secret_key",
                &format!("(?i){}", keyed(r"(?:aws_secret_access_key|\bSecretAccessKey)", "[A-Za-z0-9/+=]{40}")),
                2,
            ),
            pg(
                "aws_session_token",
                &format!("(?i){}", keyed(r"\b(?:aws_session_token|SessionToken)", "[A-Za-z0-9/+=]{100,}")),
                2,
            ),
            pw("github_pat", r"\bgh[oprsu]_[A-Za-z0-9]{36}|\bgithub_pat_[A-Za-z0-9_]{82}"),
            pw("anthropic_key", r"\bsk-ant-[A-Za-z0-9_-]{20,}"),
            pw("openai_key", r"\bsk-[A-Za-z0-9_-]{20,}"),
            pw("slack_token", r"\b(?:xox[abeprs]|xapp)-[A-Za-z0-9-]{10,}"),
            pw("jwt", r"\beyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+"),
            p(
                "private_key_pem",
                r"-----BEGIN (?:RSA |DSA |EC |OPENSSH |PGP |ENCRYPTED )?PRIVATE KEY(?: BLOCK)?-----(?s:.*?)-----END (?:RSA |DSA |EC |OPENSSH |PGP |ENCRYPTED )?PRIVATE KEY(?: BLOCK)?-----",
            ),
            pw("stripe_key", r"\b(?:(?:sk|pk|rk)_(?:live|test)_[A-Za-z0-9]{24,}|whsec_[A-Za-z0-9]{32,})"),
            pw("google_api_key", r"\bAIza[0-9A-Za-z_-]{35}"),
            pw("google_oauth_token", r"\bya29\.(?:c\.)?[0-9A-Za-z_-]{20,}"),
            pw("gitlab_token", r"\bgl(?:pat|dt|rt)-[A-Za-z0-9_-]{20,}(?:\.[A-Za-z0-9_-]+)*"),
            pw("huggingface_token", r"\bhf_[A-Za-z0-9]{30,}"),
            pw("npm_token", r"\bnpm_[A-Za-z0-9]{36}"),
            pw("docker_pat", r"\bdckr_pat_[A-Za-z0-9_-]{27,}"),
            pw("linear_key", r"\blin_api_[A-Za-z0-9]{40}"),
            pw("notion_token", r"\b(?:ntn_[A-Za-z0-9]{46}|secret_[A-Za-z0-9]{43})"),
            pw("sendgrid_key", r"\bSG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}"),
            pw("digitalocean_token", r"\bdo[opr]_v1_[a-f0-9]{64}"),
            pw("shopify_token", r"\bshp(?:at|ca|pa|ss)_[a-fA-F0-9]{32}"),
            pw("pypi_token", r"\bpypi-AgE[A-Za-z0-9_-]{50,}"),
            pw("databricks_token", r"\bdapi[a-f0-9]{32}(?:-\d)?"),
            pw("vault_token", r"\b(?:hvs\.[A-Za-z0-9_-]{90,120}|hvb\.[A-Za-z0-9_-]{138,300})"),
            pw("nvidia_nim_key", r"\bnvapi-[A-Za-z0-9_-]{32,}"),
            pw("groq_key", r"\bgsk_[A-Za-z0-9]{52}"),
            pw("xai_key", r"\bxai-[A-Za-z0-9_]{80}"),
            pw("perplexity_key", r"\bpplx-[A-Za-z0-9]{48}"),
            pw("supabase_token", r"\bsbp_[a-f0-9]{40}"),
            pw("sentry_token", r"\b(?:sntryu_[a-f0-9]{64}|sntrys_[A-Za-z0-9+/]{20,}={0,2}_[A-Za-z0-9+/]{43})"),
            pw("grafana_token", r"\b(?:glsa_[A-Za-z0-9]{32}_[A-Fa-f0-9]{8}|glc_[A-Za-z0-9+/]{32,400}={0,2})"),
            pw("postman_key", r"\bPMAK-[a-f0-9]{24}-[a-f0-9]{34}"),
            pw("pulumi_token", r"\bpul-[a-f0-9]{40}"),
            pw("doppler_token", r"\bdp\.pt\.[A-Za-z0-9]{43}"),
            pw("heroku_key", r"\bHRKU-AA[0-9A-Za-z_-]{58}"),
            pw("atlassian_token", r"\bATATT3[A-Za-z0-9_=-]{186}"),
            pg(
                "slack_webhook",
                r"((?i:hooks\.slack\.com)/(?:services|workflows|triggers)/T[A-Z0-9]+/[A-Z0-9]+/(?:[0-9]+/)?)([A-Za-z0-9]{20,})",
                2,
            ),
            pg(
                "discord_webhook",
                r"((?i:(?:(?:ptb|canary)\.)?discord(?:app)?\.com)/api/(?:v\d+/)?webhooks/[0-9]{17,20}/)([A-Za-z0-9_-]{60,})",
                2,
            ),
        ]
    })
}

/// Generic patterns: keys that name a secret, in config-shaped positions.
fn generic_patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let g = |name: &str, re: String| Pattern {
            needs_letter: true,
            ..pg(name, &re, 2)
        };
        vec![
            g(
                "generic_password",
                format!("(?i){}", keyed(r"\b\w*(?:password|passwd|_pwd)", GENERIC_VALUE)),
            ),
            // `*_TOKEN`, `*_SECRET`, `*_API_KEY` and friends in any keyed style.
            g(
                "generic_token",
                format!(
                    "(?i){}",
                    keyed(
                        r"\b\w*_(?:token|secret|api_?key|access_key|private_key|client_secret)",
                        GENERIC_VALUE
                    )
                ),
            ),
            // Bare `token`/`secret`/`api_key` only as a quoted JSON key with a
            // quoted value, or an env-style assignment with no spaces.
            g(
                "generic_token",
                format!(
                    r#"(?i)(\\{{0,3}}["'](?:token|secret|api_key|apikey)\\{{0,3}}["']{SPACE}:{SPACE}\\{{0,3}}["'])({GENERIC_VALUE})"#
                ),
            ),
            g(
                "generic_token",
                format!(r#"(?i)((?:^|[\s?&])(?:token|secret|api_key|apikey)={OPT_QUOTE})({GENERIC_VALUE})"#),
            ),
            g(
                "generic_token",
                format!(r#"(?i)(--(?:[a-z0-9]+[-_])*(?:token|secret|api[-_]key|password)(?:=|[ \t]{{1,8}}){OPT_QUOTE})({GENERIC_VALUE})"#),
            ),
            g(
                "bearer_token",
                format!(r"(?i)(\bAuthorization{OPT_QUOTE}{SPACE}:{SPACE}{OPT_QUOTE}Bearer{SPACE})({GENERIC_VALUE})"),
            ),
            g(
                "basic_auth",
                format!(r"(?i)(\bAuthorization{OPT_QUOTE}{SPACE}:{SPACE}{OPT_QUOTE}Basic{SPACE})({GENERIC_VALUE})"),
            ),
        ]
    })
}

/// Key names whose string value in a JSON object is a secret.
fn secret_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:\w*_)?(?:password|passwd|pwd|token|secret|api_?key|access_key|private_key|client_secret|authorization)$")
            .expect("secret key regex")
    })
}

/// A compiled redaction setup.
pub struct Redactor {
    enabled: bool,
    disabled: Vec<String>,
    custom: Vec<Pattern>,
}

impl Redactor {
    pub fn new(cfg: &PrivacyConfig) -> Redactor {
        let custom = cfg
            .custom_patterns
            .iter()
            .filter(|c| !c.name.is_empty())
            .filter_map(|c| Regex::new(&c.regex).ok().map(|re| (c, re)))
            .map(|(c, re)| Pattern {
                name: c.name.clone(),
                re,
                group: 0,
                needs_letter: false,
                word_end: false,
            })
            .collect();
        Redactor {
            enabled: cfg.redact,
            disabled: cfg.disabled_patterns.clone(),
            custom,
        }
    }

    pub fn disabled() -> Redactor {
        Redactor {
            enabled: false,
            disabled: Vec::new(),
            custom: Vec::new(),
        }
    }

    /// Redacts secrets in a piece of text.
    pub fn redact(&self, input: &str) -> String {
        if !self.enabled || input.is_empty() {
            return input.to_string();
        }
        if input.chars().count() > MAX_REDACT_CHARS {
            return OVERSIZE_MARKER.to_string();
        }
        let mut text = input.to_string();
        let all = self
            .custom
            .iter()
            .chain(builtin_patterns().iter())
            .chain(generic_patterns().iter());
        for pat in all {
            if self.disabled.iter().any(|d| d == &pat.name) {
                continue;
            }
            text = apply(pat, &text);
        }
        text
    }

    /// Strips memory tags and redacts one string, like claude-mem's
    /// `stripMemoryTags` (the result is trimmed when a tag was removed).
    pub fn clean_text(&self, input: &str) -> String {
        let (stripped, n) = strip_memory_tags(input);
        let stripped = if n > 0 {
            stripped.trim().to_string()
        } else {
            stripped
        };
        self.redact(&stripped)
    }

    /// Cleans every string in a JSON value, and redacts whole values whose
    /// key names a secret (`{"DB_PASSWORD": "..."}`).
    pub fn clean_json(&self, value: &Value) -> Value {
        match value {
            Value::String(s) => Value::String(self.clean_text(s)),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.clean_json(v)).collect()),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| {
                        let v = match v {
                            Value::String(s)
                                if self.enabled
                                    && !self.disabled.iter().any(|d| d == "generic_token")
                                    && secret_key_re().is_match(k)
                                    && s.chars().count() >= 8
                                    && !s.starts_with("<redacted") =>
                            {
                                Value::String(marker("generic_token"))
                            }
                            other => self.clean_json(other),
                        };
                        (k.clone(), v)
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

fn apply(pat: &Pattern, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in pat.re.captures_iter(text) {
        let Some(m) = caps.get(pat.group) else {
            continue;
        };
        let whole = caps.get(0).expect("group 0");
        if pat.word_end {
            if let Some(c) = text[whole.end()..].chars().next() {
                if c.is_alphanumeric() || c == '_' {
                    continue;
                }
            }
        }
        let secret = m.as_str();
        if pat.needs_letter && !secret.chars().any(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        if secret.starts_with("<redacted") {
            continue;
        }
        if m.start() < last {
            continue;
        }
        out.push_str(&text[last..m.start()]);
        out.push_str(&marker(&pat.name));
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

/// True when text carries a redaction marker, raw or XML-escaped.
pub fn has_redaction_marker(text: &str) -> bool {
    text.contains("<redacted type='") || text.contains("&lt;redacted type=")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Redactor {
        Redactor::new(&PrivacyConfig::default())
    }

    // Cases from claude-mem's tests/utils/tag-stripping.test.ts.
    #[test]
    fn strips_balanced_tags() {
        assert_eq!(strip_memory_tags("a <private>secret</private> b").0, "a  b");
        assert_eq!(
            strip_memory_tags("<private>x</private><system-reminder>y</system-reminder>z").0,
            "z"
        );
        assert_eq!(
            strip_memory_tags("<private attr=\"1\">x</private >ok").0,
            "ok"
        );
    }

    #[test]
    fn unclosed_tag_is_kept() {
        let s = "explain how <private> works";
        assert_eq!(strip_memory_tags(s).0, s);
    }

    #[test]
    fn nested_and_misnested() {
        assert_eq!(
            strip_memory_tags("a<private>b<private>c</private>d</private>e").0,
            "ae"
        );
        // Outer never closed: the inner completed block still goes.
        assert_eq!(strip_memory_tags("<private>a<private>b</private>c").0, "c");
        // A close tag inside the opener's attribute text is not a close.
        assert_eq!(
            strip_memory_tags(r#"<private note="</private>">s</private>t"#).0,
            "t"
        );
        // Mis-nested: the outer close takes everything opened inside it.
        assert_eq!(
            strip_memory_tags("<private>a<system-reminder>b</private>c</system-reminder>d").0,
            "d"
        );
    }

    #[test]
    fn other_tags_untouched() {
        let s = "<div>x</div> <privately>y</privately>";
        assert_eq!(strip_memory_tags(s).0, s);
    }

    #[test]
    fn no_quadratic_blowup() {
        let s = "<private ".repeat(50_000);
        let t = std::time::Instant::now();
        let _ = strip_memory_tags(&s);
        assert!(t.elapsed().as_secs() < 2);
    }

    // Cases modelled on claude-mem's tests/utils/redaction.test.ts.
    #[test]
    fn vendor_keys() {
        let r = on();
        let gh = format!("ghp_{}", "a".repeat(36));
        assert_eq!(
            r.redact(&format!("token {gh} end")),
            "token <redacted type='github_pat'/> end"
        );
        let ant = format!("sk-ant-{}", "b".repeat(30));
        assert_eq!(r.redact(&ant), "<redacted type='anthropic_key'/>");
        let oa = format!("sk-{}", "c".repeat(30));
        assert_eq!(r.redact(&oa), "<redacted type='openai_key'/>");
        assert_eq!(
            r.redact("AKIAABCDEFGHIJKLMNOP"),
            "<redacted type='aws_access_key'/>"
        );
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----";
        assert_eq!(r.redact(pem), "<redacted type='private_key_pem'/>");
    }

    #[test]
    fn url_and_cookie() {
        let r = on();
        assert_eq!(
            r.redact("postgres://app:hunter22@db/prod"),
            "postgres://app:<redacted type='url_credentials'/>@db/prod"
        );
        assert_eq!(
            r.redact("Cookie: sessionid=abcdef123"),
            "Cookie: <redacted type='cookie_header'/>"
        );
        // A placeholder is kept.
        assert_eq!(
            r.redact("postgres://app:${PASS}@db"),
            "postgres://app:${PASS}@db"
        );
    }

    #[test]
    fn generic_keys() {
        let r = on();
        assert_eq!(
            r.redact("DB_PASSWORD=hunter2hunter2"),
            "DB_PASSWORD=<redacted type='generic_password'/>"
        );
        assert_eq!(
            r.redact("export GITHUB_TOKEN=abcd1234efgh"),
            "export GITHUB_TOKEN=<redacted type='generic_token'/>"
        );
        assert_eq!(
            r.redact(r#"{"api_key": "abcdefgh1234"}"#),
            r#"{"api_key": "<redacted type='generic_token'/>"}"#
        );
        assert_eq!(
            r.redact("curl -H 'Authorization: Bearer abcdefgh12345'"),
            "curl -H 'Authorization: Bearer <redacted type='bearer_token'/>'"
        );
        // Numbers and code identifiers are not secrets.
        assert_eq!(r.redact("MAX_TOKENS=40964096"), "MAX_TOKENS=40964096");
        assert_eq!(
            r.redact("let token = get_token();"),
            "let token = get_token();"
        );
        assert_eq!(r.redact("password: String,"), "password: String,");
    }

    #[test]
    fn json_keys_and_strings() {
        let r = on();
        let v = serde_json::json!({
            "command": "echo hi <private>x</private>",
            "env": {"DB_PASSWORD": "supersecret", "PATH": "/usr/bin"},
            "out": format!("key ghp_{}", "z".repeat(36)),
        });
        let c = r.clean_json(&v);
        assert_eq!(c["command"], "echo hi");
        assert_eq!(c["env"]["DB_PASSWORD"], "<redacted type='generic_token'/>");
        assert_eq!(c["env"]["PATH"], "/usr/bin");
        assert_eq!(c["out"], "key <redacted type='github_pat'/>");
    }

    #[test]
    fn disabled_and_custom() {
        let r = Redactor::disabled();
        let s = format!("ghp_{}", "a".repeat(36));
        assert_eq!(r.redact(&s), s);
        let cfg = PrivacyConfig {
            custom_patterns: vec![crate::config::CustomPattern {
                name: "ticket".into(),
                regex: r"TICKET-\d+".into(),
            }],
            disabled_patterns: vec!["github_pat".into()],
            ..Default::default()
        };
        let r = Redactor::new(&cfg);
        assert_eq!(
            r.redact(&format!("TICKET-12 {s}")),
            format!("<redacted type='ticket'/> {s}")
        );
    }

    #[test]
    fn marker_is_never_reredacted() {
        let r = on();
        let once = r.redact("API_TOKEN=abcdefgh1234");
        assert_eq!(r.redact(&once), once);
    }
}
