//! The data directory and the files in it.

use std::path::{Path, PathBuf};

/// Env variable that overrides the data directory.
pub const DATA_DIR_ENV: &str = "CMR_DATA_DIR";

/// Where cmr keeps its database, config, lock, token and logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir {
    root: PathBuf,
}

impl DataDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        DataDir { root: root.into() }
    }

    /// `explicit` (a `--data-dir` flag), else `CMR_DATA_DIR`, else `~/.cmr`.
    pub fn resolve(explicit: Option<&Path>) -> Self {
        if let Some(p) = explicit {
            return DataDir::new(p);
        }
        if let Some(p) = std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
            return DataDir::new(PathBuf::from(p));
        }
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        DataDir::new(home.join(".cmr"))
    }

    /// Creates the directory (mode 0700 on Unix) if it is missing.
    pub fn ensure(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::create_dir_all(self.logs_dir())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.toml")
    }
    pub fn db_path(&self) -> PathBuf {
        self.root.join("memory.db")
    }
    pub fn lock_path(&self) -> PathBuf {
        self.root.join("worker.lock")
    }
    pub fn worker_json_path(&self) -> PathBuf {
        self.root.join("worker.json")
    }
    pub fn token_path(&self) -> PathBuf {
        self.root.join("token")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn worker_log_path(&self) -> PathBuf {
        self.logs_dir().join("worker.log")
    }
    pub fn hook_log_path(&self) -> PathBuf {
        self.logs_dir().join("hooks.log")
    }
    pub fn modes_dir(&self) -> PathBuf {
        self.root.join("modes")
    }

    /// The API token, created on first use (random, mode 0600).
    pub fn token(&self) -> std::io::Result<String> {
        let path = self.token_path();
        if let Ok(t) = std::fs::read_to_string(&path) {
            let t = t.trim().to_string();
            if !t.is_empty() {
                return Ok(t);
            }
        }
        self.ensure()?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        write_private(&path, &token)?;
        Ok(token)
    }
}

/// Writes a file readable only by its owner, atomically (temp file, rename).
pub fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(contents.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// Appends one line to a log file, prefixed with a UTC timestamp. Errors are
/// ignored: logging never breaks a hook.
/// Keeps a log bounded: past 5 MB it becomes `<name>.log.1` (replacing an
/// older one) and a new file starts.
pub fn rotate_log(path: &Path) {
    if std::fs::metadata(path)
        .map(|m| m.len() > 5 * 1024 * 1024)
        .unwrap_or(false)
    {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
}

pub fn append_log(path: &Path, line: &str) {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    rotate_log(path);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
        let _ = writeln!(f, "{ts} {line}");
    }
}
