//! Project naming, after claude-mem's `src/utils/project-name.ts` (path mode).
//!
//! Inside a git checkout the repository root names the project, so every
//! subdirectory shares one key. A linked worktree gets `<parent>/<worktree>`
//! and also reads its parent's memory. Outside git, the nearest directory
//! with a `.claude-mem-project` or `.claude-mem.json` marker names it, else
//! the working directory. Git is found by looking for `.git` on disk, not by
//! running `git`, so a hook stays fast.

use std::path::{Path, PathBuf};

pub const UNKNOWN_PROJECT: &str = "unknown-project";
const MARKERS: &[&str] = &[".claude-mem-project", ".claude-mem.json"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectContext {
    /// The key new rows are written under.
    pub primary: String,
    /// Every key a read in this project may see (primary first).
    pub all: Vec<String>,
    /// The directory that names the project (git root or marker root).
    pub root: PathBuf,
}

impl ProjectContext {
    pub fn scope(&self) -> cmr_storage::ProjectScope {
        cmr_storage::ProjectScope::many(self.all.iter().cloned())
    }
}

fn basename(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| UNKNOWN_PROJECT.to_string())
}

/// Resolves the project for a working directory.
pub fn project_for(cwd: &Path) -> ProjectContext {
    if cwd.as_os_str().is_empty() {
        return ProjectContext {
            primary: UNKNOWN_PROJECT.into(),
            all: vec![UNKNOWN_PROJECT.into()],
            root: PathBuf::new(),
        };
    }
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        let git = d.join(".git");
        if git.is_dir() {
            let name = basename(d);
            return ProjectContext {
                primary: name.clone(),
                all: vec![name],
                root: d.to_path_buf(),
            };
        }
        if git.is_file() {
            return worktree_context(d, &git);
        }
        dir = d.parent();
    }
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        if MARKERS.iter().any(|m| d.join(m).exists()) {
            let name = basename(d);
            return ProjectContext {
                primary: name.clone(),
                all: vec![name],
                root: d.to_path_buf(),
            };
        }
        dir = d.parent();
    }
    let name = basename(cwd);
    ProjectContext {
        primary: name.clone(),
        all: vec![name],
        root: cwd.to_path_buf(),
    }
}

/// `.git` is a file: a linked worktree (`gitdir: <repo>/.git/worktrees/<n>`)
/// or a submodule (`gitdir: <super>/.git/modules/<path>`).
fn worktree_context(root: &Path, git_file: &Path) -> ProjectContext {
    let own = basename(root);
    let plain = ProjectContext {
        primary: own.clone(),
        all: vec![own.clone()],
        root: root.to_path_buf(),
    };
    let Ok(text) = std::fs::read_to_string(git_file) else {
        return plain;
    };
    let Some(gitdir) = text.lines().find_map(|l| l.strip_prefix("gitdir:")) else {
        return plain;
    };
    let gitdir = gitdir.trim();
    let gitdir = if Path::new(gitdir).is_absolute() {
        PathBuf::from(gitdir)
    } else {
        root.join(gitdir)
    };
    let s = gitdir.to_string_lossy().replace('\\', "/");
    if let Some(idx) = s.find("/.git/worktrees/") {
        let parent = basename(Path::new(&s[..idx]));
        let key = if parent == own {
            parent.clone()
        } else {
            format!("{parent}/{own}")
        };
        let mut all = vec![key.clone()];
        if parent != key {
            all.push(parent);
        }
        return ProjectContext {
            primary: key,
            all,
            root: root.to_path_buf(),
        };
    }
    if let Some(idx) = s.find("/.git/modules/") {
        let superproject = Path::new(&s[..idx]);
        let parent = basename(superproject);
        let leaf = root
            .strip_prefix(superproject)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| own.clone());
        let key = format!("{parent}/{leaf}");
        return ProjectContext {
            primary: key.clone(),
            all: vec![key],
            root: root.to_path_buf(),
        };
    }
    plain
}

/// Glob match with `*` and `?` (claude-mem: CLAUDE_MEM_EXCLUDED_PROJECTS).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// True when the project or the directory matches an exclusion pattern.
pub fn is_excluded(patterns: &[String], project: &str, cwd: &Path) -> bool {
    let cwd = cwd.to_string_lossy();
    patterns
        .iter()
        .filter(|p| !p.trim().is_empty())
        .any(|p| glob_match(p.trim(), project) || glob_match(p.trim(), &cwd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_root_names_the_project() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("myrepo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        let p = project_for(&repo.join("src/deep"));
        assert_eq!(p.primary, "myrepo");
        assert_eq!(p.root, repo);
    }

    #[test]
    fn worktree_gets_compound_key() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("main");
        std::fs::create_dir_all(repo.join(".git/worktrees/feat")).unwrap();
        let wt = d.path().join("feat");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}/.git/worktrees/feat\n", repo.display()),
        )
        .unwrap();
        let p = project_for(&wt);
        assert_eq!(p.primary, "main/feat");
        assert_eq!(p.all, vec!["main/feat", "main"]);
    }

    #[test]
    fn marker_and_plain_dirs() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("proj");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join(".claude-mem-project"), "").unwrap();
        assert_eq!(project_for(&root.join("a/b")).primary, "proj");
        let plain = d.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(project_for(&plain).primary, "plain");
    }

    #[test]
    fn globs() {
        assert!(glob_match("secret-*", "secret-work"));
        assert!(glob_match("*/clients/*", "/home/a/clients/x"));
        assert!(!glob_match("secret-*", "public"));
        assert!(glob_match("a?c", "abc"));
        assert!(is_excluded(&["tmp*".into()], "tmpproj", Path::new("/x")));
    }
}
