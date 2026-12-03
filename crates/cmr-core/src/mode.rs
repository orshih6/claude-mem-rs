//! Modes: observation types, concepts and prompt text, in claude-mem's mode
//! JSON format (`plugin/modes/*.json`). The `code` mode is built in.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::paths::DataDir;

/// claude-mem's `plugin/modes/code.json`, unchanged (credited in NOTICE).
pub const CODE_MODE_JSON: &str = include_str!("../modes/code.json");

#[derive(Debug, Clone, Deserialize)]
pub struct ObservationType {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub emoji: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Concept {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Mode {
    #[serde(skip)]
    pub id: String,
    pub name: String,
    pub observation_types: Vec<ObservationType>,
    pub observation_concepts: Vec<Concept>,
    pub prompts: BTreeMap<String, String>,
}

impl Mode {
    pub fn code() -> Mode {
        let mut m: Mode = serde_json::from_str(CODE_MODE_JSON).expect("built-in code mode");
        m.id = "code".into();
        m
    }

    /// `code`, or `<data>/modes/<name>.json`. Falls back to `code` when the
    /// file is missing or invalid, so a hook never fails on a bad mode file.
    pub fn load(data: &DataDir, name: &str) -> Mode {
        if name == "code" || name.is_empty() {
            return Mode::code();
        }
        let path = data.modes_dir().join(format!("{name}.json"));
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Mode::code();
        };
        match serde_json::from_str::<Mode>(&text) {
            Ok(mut m) if !m.observation_types.is_empty() => {
                // Missing prompt keys come from the code mode.
                for (k, v) in Mode::code().prompts {
                    m.prompts.entry(k).or_insert(v);
                }
                m.id = name.to_string();
                m
            }
            _ => Mode::code(),
        }
    }

    pub fn prompt(&self, key: &str) -> &str {
        self.prompts.get(key).map(String::as_str).unwrap_or("")
    }

    pub fn type_ids(&self) -> Vec<String> {
        self.observation_types
            .iter()
            .map(|t| t.id.clone())
            .collect()
    }

    pub fn concept_ids(&self) -> Vec<String> {
        self.observation_concepts
            .iter()
            .map(|c| c.id.clone())
            .collect()
    }

    /// The type's emoji; `•` for a type the mode does not know.
    pub fn emoji(&self, type_id: &str) -> &str {
        self.observation_types
            .iter()
            .find(|t| t.id == type_id)
            .map(|t| t.emoji.as_str())
            .filter(|e| !e.is_empty())
            .unwrap_or("•")
    }

    pub fn first_type(&self) -> &str {
        self.observation_types
            .first()
            .map(|t| t.id.as_str())
            .unwrap_or("discovery")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_mode_loads() {
        let m = Mode::code();
        assert_eq!(m.type_ids().len(), 9);
        assert_eq!(m.emoji("bugfix"), "●");
        assert_eq!(m.emoji("nope"), "•");
        assert!(m.concept_ids().contains(&"gotcha".to_string()));
        assert!(!m.prompt("system_identity").is_empty());
    }
}
