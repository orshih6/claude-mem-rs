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
