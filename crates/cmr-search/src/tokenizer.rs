//! BERT WordPiece tokenizer (uncased), enough for all-MiniLM-L6-v2.
//!
//! It follows Hugging Face's `BertTokenizer` with `do_lower_case = true`
//! and `tokenize_chinese_chars = true` (the model's `tokenizer_config.json`):
//! clean the text, put spaces around CJK ideographs, split on whitespace,
//! lower-case, strip accents, split off punctuation, then greedy
//! longest-match WordPiece with `##` continuations. Reading only
//! `vocab.txt` keeps the binary free of the `tokenizers` crate and its
//! dependencies.

use std::collections::HashMap;

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

pub struct BertTokenizer {
    vocab: HashMap<String, i64>,
    unk: i64,
    cls: i64,
    sep: i64,
    max_len: usize,
}

const MAX_WORD_CHARS: usize = 100;

impl BertTokenizer {
    /// Builds a tokenizer from the lines of `vocab.txt` (one token per line,
    /// the line number is the id). `max_len` counts [CLS] and [SEP].
    pub fn from_vocab(vocab_txt: &str, max_len: usize) -> Result<BertTokenizer, String> {
        let vocab: HashMap<String, i64> = vocab_txt
            .lines()
            .enumerate()
            .map(|(i, t)| (t.trim_end_matches('\r').to_string(), i as i64))
            .collect();
        let id = |t: &str| {
            vocab
                .get(t)
                .copied()
                .ok_or_else(|| format!("vocab.txt has no {t} token"))
        };
        Ok(BertTokenizer {
            unk: id("[UNK]")?,
            cls: id("[CLS]")?,
            sep: id("[SEP]")?,
            vocab,
            max_len: max_len.max(3),
        })
    }

    /// Token ids with [CLS] and [SEP], cut to `max_len`.
    pub fn encode(&self, text: &str) -> Vec<i64> {
        let mut ids = vec![self.cls];
        'outer: for word in basic_tokens(text) {
            for id in self.wordpiece(&word) {
                if ids.len() >= self.max_len - 1 {
                    break 'outer;
                }
                ids.push(id);
            }
        }
        ids.push(self.sep);
        ids
    }

    /// Word-piece ids of a text, without [CLS] and [SEP], at most `limit`.
    fn pieces(&self, text: &str, limit: usize) -> Vec<i64> {
        let mut ids = Vec::new();
        'outer: for word in basic_tokens(text) {
            for id in self.wordpiece(&word) {
                if ids.len() >= limit {
                    break 'outer;
                }
                ids.push(id);
            }
        }
        ids
    }

    /// A query and a passage as one input for a cross-encoder:
    /// `[CLS] query [SEP] passage [SEP]`, cut to `max_len`. Returns the ids
    /// and the token types (0 for the query part, 1 for the passage). The
    /// query keeps at most half the room; the passage gets the rest.
    pub fn encode_pair(&self, query: &str, passage: &str) -> (Vec<i64>, Vec<i64>) {
        let room = self.max_len.saturating_sub(3);
        let q = self.pieces(query, room / 2);
        let p = self.pieces(passage, room - q.len());
        let mut ids = Vec::with_capacity(q.len() + p.len() + 3);
        ids.push(self.cls);
        ids.extend(&q);
        ids.push(self.sep);
        let first = ids.len();
        ids.extend(&p);
        ids.push(self.sep);
        let mut types = vec![0; first];
        types.resize(ids.len(), 1);
        (ids, types)
    }

    fn wordpiece(&self, word: &str) -> Vec<i64> {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() > MAX_WORD_CHARS {
            return vec![self.unk];
        }
        let mut out = Vec::new();
        let mut start = 0;
        while start < chars.len() {
            let mut end = chars.len();
            let mut found = None;
            while start < end {
                let mut piece: String = chars[start..end].iter().collect();
                if start > 0 {
                    piece.insert_str(0, "##");
                }
                if let Some(id) = self.vocab.get(&piece) {
                    found = Some(*id);
                    break;
                }
                end -= 1;
            }
            match found {
                Some(id) => {
                    out.push(id);
                    start = end;
                }
                None => return vec![self.unk],
            }
        }
        out
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F
        | 0x2B740..=0x2B81F | 0x2B820..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F)
}

fn is_punct(c: char) -> bool {
    // BERT splits ASCII punctuation and Unicode punctuation. std has no
    // Unicode categories, so any non-ASCII character that is not a letter,
    // digit, mark or space is split off too; such a character becomes its
    // own token (usually [UNK]) either way.
    c.is_ascii_punctuation()
        || (!c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace() && !is_combining_mark(c))
}

/// Clean, split, lower-case and strip accents.
pub(crate) fn basic_tokens(text: &str) -> Vec<String> {
    let mut spaced = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\0' || c == '\u{FFFD}' || (c.is_control() && !c.is_whitespace()) {
            continue;
        }
        if c.is_whitespace() {
            spaced.push(' ');
        } else if is_cjk(c) {
            spaced.push(' ');
            spaced.push(c);
            spaced.push(' ');
        } else {
            spaced.push(c);
        }
    }
    let mut out = Vec::new();
    for word in spaced.split(' ').filter(|w| !w.is_empty()) {
        let lowered: String = word
            .to_lowercase()
            .nfd()
            .filter(|c| !is_combining_mark(*c))
            .collect();
        let mut cur = String::new();
        for c in lowered.chars() {
            if is_punct(c) {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(c.to_string());
            } else {
                cur.push(c);
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const VOCAB: &str = "[PAD]\n[UNK]\n[CLS]\n[SEP]\nthe\nlog\n##in\ntime\n##out\n.\nfix\ncafe\n";

    #[test]
    fn splits_like_bert() {
        assert_eq!(
            basic_tokens("Fix the Login-timeout.  Café"),
            vec!["fix", "the", "login", "-", "timeout", ".", "cafe"]
        );
        assert_eq!(basic_tokens("修改了"), vec!["修", "改", "了"]);
    }

    #[test]
    fn wordpiece_encodes_with_continuations() {
        let t = BertTokenizer::from_vocab(VOCAB, 16).unwrap();
        // [CLS] fix the log ##in time ##out . [SEP]
        assert_eq!(
            t.encode("Fix the login timeout."),
            vec![2, 10, 4, 5, 6, 7, 8, 9, 3]
        );
        // Unknown word -> [UNK]; accents stripped.
        assert_eq!(t.encode("zebra Café"), vec![2, 1, 11, 3]);
    }

    #[test]
    fn respects_max_len() {
        let t = BertTokenizer::from_vocab(VOCAB, 4).unwrap();
        assert_eq!(t.encode("the the the the"), vec![2, 4, 4, 3]);
    }

    #[test]
    fn pairs_mark_the_passage_and_share_the_room() {
        let t = BertTokenizer::from_vocab(VOCAB, 16).unwrap();
        // [CLS] fix [SEP] the log ##in [SEP]
        let (ids, types) = t.encode_pair("Fix", "the login");
        assert_eq!(ids, vec![2, 10, 3, 4, 5, 6, 3]);
        assert_eq!(types, vec![0, 0, 0, 1, 1, 1, 1]);
        // A long query keeps at most half of the 13 free places.
        let t = BertTokenizer::from_vocab(VOCAB, 16).unwrap();
        let (ids, types) = t.encode_pair(&"the ".repeat(40), &"fix ".repeat(40));
        assert_eq!(ids.len(), 16);
        assert_eq!(types.iter().filter(|x| **x == 0).count(), 2 + 6);
    }
}
