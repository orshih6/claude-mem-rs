//! The worker's lock and `worker.json`, shared by the worker, the hooks and
//! the CLI.
//!
//! One worker per data directory: it holds an exclusive advisory lock on
//! `worker.lock` for its whole life (`File::try_lock`). The OS drops the
//! lock when the process dies, whatever the cause, so there is no stale-PID
//! logic. `worker.json` says where it listens.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::paths::{write_private, DataDir};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerInfo {
    pub pid: u32,
    pub host: String,
    pub port: u16,
    pub version: String,
    pub started_at_epoch: i64,
}

impl WorkerInfo {
    pub fn read(data: &DataDir) -> Option<WorkerInfo> {
        let text = std::fs::read_to_string(data.worker_json_path()).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn write(&self, data: &DataDir) -> std::io::Result<()> {
        write_private(
            &data.worker_json_path(),
            &serde_json::to_string_pretty(self).unwrap_or_default(),
        )
    }

    /// Host to connect to (a wildcard bind is reached on loopback).
    pub fn connect_host(&self) -> String {
        match self.host.as_str() {
            "0.0.0.0" | "" => "127.0.0.1".into(),
            "::" => "::1".into(),
            h => h.into(),
        }
    }
}

/// Opens (creating) the lock file.
fn open_lock(data: &DataDir) -> std::io::Result<File> {
    data.ensure()?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.lock_path())
}

/// Takes the worker lock. `Ok(None)` when another process holds it. Keep the
/// returned file open for as long as the worker runs.
pub fn try_take_worker_lock(data: &DataDir) -> std::io::Result<Option<File>> {
    let f = open_lock(data)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// True when a worker holds the lock of this data directory.
pub fn worker_is_running(data: &DataDir) -> bool {
    let Ok(f) = open_lock(data) else {
        return false;
    };
    match f.try_lock() {
        Ok(()) => {
            let _ = f.unlock();
            false
        }
        Err(_) => true,
    }
}

/// A tiny blocking HTTP/1.1 request with a hard deadline, for hooks and the
/// CLI (no HTTP client library in the hook path). Returns the status and
/// body.
pub fn http_request(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
    timeout: Duration,
) -> std::io::Result<(u16, String)> {
    let addr: SocketAddr = (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::other("no address"))?;
    let mut s = TcpStream::connect_timeout(&addr, timeout)?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    let body = body.unwrap_or("");
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes())?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::other("bad HTTP response"))?;
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Ok((status, body))
}

/// A remote worker named by `worker.url` (a shared server, for example the
/// Docker image). Plain `http://host[:port][/prefix]` only: put the server
/// on a private network (WireGuard, Tailscale) or behind an SSH tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWorker {
    pub host: String,
    pub port: u16,
    /// Path prefix without a trailing slash ("" for none).
    pub base: String,
    pub token: String,
}

impl RemoteWorker {
    /// `None` when `worker.url` is empty (local mode). An error when it is
    /// set but unusable: bad URL, https, or no token in `worker.token_env`.
    pub fn from_config(cfg: &crate::Config) -> Result<Option<RemoteWorker>, String> {
        let url = cfg.worker.url.trim();
        if url.is_empty() {
            return Ok(None);
        }
        let rest = if let Some(r) = url.strip_prefix("http://") {
            r
        } else if url.starts_with("https://") {
            return Err("worker.url: https is not supported by the hook client; reach the server over a private network or an SSH tunnel with http://".into());
        } else {
            return Err(format!("worker.url {url:?} must start with http://"));
        };
        let (authority, base) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].trim_end_matches('/').to_string()),
            None => (rest, String::new()),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (
                h.trim_start_matches('[').trim_end_matches(']').to_string(),
                p.parse::<u16>()
                    .map_err(|_| format!("worker.url: bad port {p:?}"))?,
            ),
            _ => (authority.to_string(), 80),
        };
        if host.is_empty() {
            return Err("worker.url has no host".into());
        }
        let env = cfg.worker.token_env.trim();
        if env.is_empty() {
            return Err("worker.url is set but worker.token_env is empty: name the env variable that holds the server's token".into());
        }
        let token = std::env::var(env)
            .ok()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| format!("worker.url is set but ${env} is empty"))?;
        Ok(Some(RemoteWorker {
            host,
            port,
            base,
            token: token.trim().to_string(),
        }))
    }

    /// One request to the remote worker. Returns the status and body.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
    ) -> std::io::Result<(u16, String)> {
        http_request(
            &self.host,
            self.port,
            method,
            &format!("{}{path}", self.base),
            Some(&self.token),
            body,
            timeout,
        )
    }
}

/// The token a local client uses to call this data directory's worker:
/// the operator's token from `worker.token_env` when one is set (a worker
/// on a non-loopback address, such as the Docker image), else the token
/// file.
pub fn local_token(data: &DataDir, cfg: &crate::Config) -> std::io::Result<String> {
    let env = cfg.worker.token_env.trim();
    if !env.is_empty() && cfg.worker.url.trim().is_empty() {
        if let Some(t) = std::env::var(env).ok().filter(|t| t.trim().len() >= 16) {
            return Ok(t.trim().to_string());
        }
    }
    data.token()
}

/// Tells a running worker to look at the queue now. Best effort, 200 ms.
pub fn nudge_worker(data: &DataDir) -> bool {
    let Some(info) = WorkerInfo::read(data) else {
        return false;
    };
    let Ok(token) = data.token() else {
        return false;
    };
    matches!(
        http_request(
            &info.connect_host(),
            info.port,
            "POST",
            "/api/v1/nudge",
            Some(&token),
            None,
            Duration::from_millis(200),
        ),
        Ok((200..=299, _))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_worker_urls() {
        let mut cfg = crate::Config::default();
        assert_eq!(RemoteWorker::from_config(&cfg).unwrap(), None);
        cfg.worker.url = "https://mem.example".into();
        cfg.worker.token_env = "CMR_TEST_REMOTE_TOKEN_A".into();
        assert!(RemoteWorker::from_config(&cfg)
            .unwrap_err()
            .contains("https"));
        cfg.worker.url = "http://10.0.0.5:37777/cmr/".into();
        assert!(RemoteWorker::from_config(&cfg)
            .unwrap_err()
            .contains("CMR_TEST_REMOTE_TOKEN_A"));
        cfg.worker.token_env = "PATH".into();
        let r = RemoteWorker::from_config(&cfg).unwrap().unwrap();
        assert_eq!(
            (r.host.as_str(), r.port, r.base.as_str()),
            ("10.0.0.5", 37777, "/cmr")
        );
        cfg.worker.url = "http://mem.lan".into();
        let r = RemoteWorker::from_config(&cfg).unwrap().unwrap();
        assert_eq!(
            (r.host.as_str(), r.port, r.base.as_str()),
            ("mem.lan", 80, "")
        );
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let d = tempfile::tempdir().unwrap();
        let data = DataDir::new(d.path());
        assert!(!worker_is_running(&data));
        let held = try_take_worker_lock(&data).unwrap().expect("first lock");
        assert!(worker_is_running(&data));
        assert!(try_take_worker_lock(&data).unwrap().is_none());
        drop(held);
        assert!(!worker_is_running(&data));
    }
}
