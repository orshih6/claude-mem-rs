//! Per-project scoping.
//!
//! Every read of memory takes a [`ProjectScope`]. There is no read that
//! silently returns every project: a caller that wants that must say
//! [`ProjectScope::All`]. Project keys compare case-insensitively (ASCII),
//! like claude-mem (`src/services/sqlite/project-read-keys.ts`).

/// Which projects a read may see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectScope {
    /// Only these project keys. Rows merged into one of them
    /// (`merged_into_project`) are included when `include_merged` is set.
    Projects {
        keys: Vec<String>,
        include_merged: bool,
    },
    /// Every project. For the viewer, admin commands and export only.
    All,
}

impl ProjectScope {
    /// One project, including rows merged into it.
    pub fn one(key: impl Into<String>) -> Self {
        ProjectScope::Projects {
            keys: vec![key.into()],
            include_merged: true,
        }
    }

    /// Several projects, including rows merged into them.
    pub fn many<I, S>(keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        ProjectScope::Projects {
            keys: keys.into_iter().map(Into::into).collect(),
            include_merged: true,
        }
    }

    /// Builds the SQL condition for a table alias, appending its parameters.
    /// `has_merged` says whether the table has a `merged_into_project` column.
    /// Public so the search crate can combine it with its own filters; the
    /// parameters are positional (`?`), so append them in order.
    pub fn sql(&self, alias: &str, has_merged: bool, params: &mut Vec<String>) -> String {
        match self {
            ProjectScope::All => "1".to_string(),
            ProjectScope::Projects {
                keys,
                include_merged,
            } => {
                let keys: Vec<&String> = keys.iter().filter(|k| !k.trim().is_empty()).collect();
                if keys.is_empty() {
                    return "0".to_string();
                }
                let marks = vec!["?"; keys.len()].join(", ");
                let mut sql = format!("{alias}.project COLLATE NOCASE IN ({marks})");
                params.extend(keys.iter().map(|k| k.to_string()));
                if *include_merged && has_merged {
                    sql = format!(
                        "({sql} OR {alias}.merged_into_project COLLATE NOCASE IN ({marks}))"
                    );
                    params.extend(keys.iter().map(|k| k.to_string()));
                }
                sql
            }
        }
    }
}

impl ProjectScope {
    /// True when the scope can see nothing (no non-empty key).
    pub fn is_empty(&self) -> bool {
        match self {
            ProjectScope::All => false,
            ProjectScope::Projects { keys, .. } => keys.iter().all(|k| k.trim().is_empty()),
        }
    }
}
