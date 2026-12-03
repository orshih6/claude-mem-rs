//! The crash-safe work queue.
//!
//! Hooks hand events to the worker; the worker writes each one here before
//! it answers, so a crash or restart loses nothing. A worker takes an item
//! with a time-limited lease ([`Db::claim_next`]), does the work, and then
//! removes the item in the same transaction that stores the result
//! ([`Db::complete_work`]). If the worker dies, the lease runs out and the
//! item is handed out again; [`Db::recover_queue`] also resets every lease at
//! start-up, because only one worker runs per data directory.
//!
//! Bounds, so that an outage can never turn into an unbounded backlog of
//! LLM calls later:
//! - every item has a maximum number of attempts ([`RetryPolicy`]); after
//!   that it is marked `failed` and is never retried by itself;
//! - items older than a maximum age are marked `failed` with reason
//!   `expired` by [`Db::recover_queue`] instead of being processed;
//! - an item may carry a dedup key (the tool_use_id), so a hook that fires
//!   twice queues the work once.
//!
//! Items of one session are handed out in order, one at a time: an item is
//! not claimable while an earlier item of the same session is being worked
//! on. Different sessions run in parallel.

use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::{Db, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkKind {
    /// Compress one tool event into observations.
    Observation,
    /// Write a session summary.
    Summarize,
}

impl WorkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkKind::Observation => "observation",
            WorkKind::Summarize => "summarize",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "observation" => Some(WorkKind::Observation),
            "summarize" => Some(WorkKind::Summarize),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkStatus {
    Pending,
    Processing,
    Failed,
}

impl WorkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkStatus::Pending => "pending",
            WorkStatus::Processing => "processing",
            WorkStatus::Failed => "failed",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "processing" => WorkStatus::Processing,
            "failed" => WorkStatus::Failed,
            _ => WorkStatus::Pending,
        }
    }
}

/// A new item to queue. The payload must already be redacted.
#[derive(Debug, Clone)]
pub struct NewWork {
    pub session_id: i64,
    pub kind: WorkKind,
    /// For example the tool_use_id. The same (session, key) is queued once.
    pub dedup_key: Option<String>,
    pub payload: serde_json::Value,
    pub now_epoch: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkItem {
    pub id: i64,
    pub session_id: i64,
    pub kind: WorkKind,
    pub dedup_key: Option<String>,
    pub payload: serde_json::Value,
    pub status: WorkStatus,
    pub attempts: i64,
    pub available_at_epoch: i64,
    pub lease_owner: Option<String>,
    pub lease_expires_epoch: Option<i64>,
    pub last_error: Option<String>,
    pub created_at_epoch: i64,
    pub updated_at_epoch: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnqueueOutcome {
    pub id: i64,
    /// True when an item with the same dedup key was already queued (or
    /// failed); nothing new was added.
    pub duplicate: bool,
}

/// How failures are retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Attempts before an item is marked failed (at least 1).
    pub max_attempts: i64,
    /// Delay before the second attempt; doubles each time.
    pub base_delay_ms: i64,
    /// Upper bound on the delay.
    pub max_delay_ms: i64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_attempts: 3,
            base_delay_ms: 5_000,
            max_delay_ms: 5 * 60_000,
        }
    }
}

impl RetryPolicy {
    /// Delay after the given number of failed attempts (1 = first failure).
    pub fn delay_ms(&self, attempts: i64) -> i64 {
        let shift = (attempts - 1).clamp(0, 20) as u32;
        self.base_delay_ms
            .saturating_mul(1i64 << shift)
            .min(self.max_delay_ms)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueStats {
    pub pending: i64,
    pub processing: i64,
    pub failed: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryReport {
    /// Items that were being processed when the last worker stopped and are
    /// pending again.
    pub requeued: usize,
    /// Items older than the maximum age, marked failed instead of processed.
    pub expired: usize,
}

const COLUMNS: &str =
    "id, session_id, kind, dedup_key, payload, status, attempts, available_at_epoch, \
     lease_owner, lease_expires_epoch, last_error, created_at_epoch, updated_at_epoch";

fn from_row(r: &Row<'_>) -> rusqlite::Result<WorkItem> {
    let kind: String = r.get(2)?;
    let payload: String = r.get(4)?;
    let status: String = r.get(5)?;
    Ok(WorkItem {
        id: r.get(0)?,
        session_id: r.get(1)?,
        kind: WorkKind::parse(&kind).unwrap_or(WorkKind::Observation),
        dedup_key: r.get(3)?,
        payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
        status: WorkStatus::parse(&status),
        attempts: r.get(6)?,
        available_at_epoch: r.get(7)?,
        lease_owner: r.get(8)?,
        lease_expires_epoch: r.get(9)?,
        last_error: r.get(10)?,
        created_at_epoch: r.get(11)?,
        updated_at_epoch: r.get(12)?,
    })
}

/// SQL for "items that may be claimed now" (?1 = now). An item is ready when
/// it is pending and due, or processing with an expired lease, and no
/// earlier item of its session is still processing under a live lease.
const READY: &str = "(
    ((w.status = 'pending' AND w.available_at_epoch <= ?1)
      OR (w.status = 'processing' AND w.lease_expires_epoch <= ?1))
    AND NOT EXISTS (
        SELECT 1 FROM pending_work e
        WHERE e.session_id = w.session_id AND e.id < w.id
          AND (e.status = 'pending' OR (e.status = 'processing' AND e.lease_expires_epoch > ?1))
    )
)";

impl Db<'_> {
    /// Adds an item. With a dedup key that is already queued, returns the
    /// existing item's id and `duplicate = true`.
    pub fn enqueue(&self, new: &NewWork) -> Result<EnqueueOutcome> {
        let payload = serde_json::to_string(&new.payload)?;
        self.atomic(|| {
            let inserted: Option<i64> = self
                .conn
                .query_row(
                    "INSERT INTO pending_work (session_id, kind, dedup_key, payload, available_at_epoch,
                        created_at_epoch, updated_at_epoch)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5)
                     ON CONFLICT (session_id, dedup_key) WHERE dedup_key IS NOT NULL DO NOTHING
                     RETURNING id",
                    params![
                        new.session_id,
                        new.kind.as_str(),
                        new.dedup_key,
                        payload,
                        new.now_epoch
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            match inserted {
                Some(id) => Ok(EnqueueOutcome {
                    id,
                    duplicate: false,
                }),
                None => {
                    let id = self.conn.query_row(
                        "SELECT id FROM pending_work WHERE session_id = ?1 AND dedup_key = ?2",
                        params![new.session_id, new.dedup_key],
                        |r| r.get(0),
                    )?;
                    Ok(EnqueueOutcome {
                        id,
                        duplicate: true,
                    })
                }
            }
        })
    }

    /// Takes the oldest ready item and leases it to `owner` until
    /// `now + lease_ms`. Returns `None` when nothing is ready.
    pub fn claim_next(
        &self,
        owner: &str,
        now_epoch: i64,
        lease_ms: i64,
    ) -> Result<Option<WorkItem>> {
        self.claim_where("1", None, owner, now_epoch, lease_ms)
    }

    /// Like [`Db::claim_next`], limited to one session.
    pub fn claim_next_for_session(
        &self,
        session_id: i64,
        owner: &str,
        now_epoch: i64,
        lease_ms: i64,
    ) -> Result<Option<WorkItem>> {
        self.claim_where(
            "w.session_id = ?4",
            Some(session_id),
            owner,
            now_epoch,
            lease_ms,
        )
    }

    fn claim_where(
        &self,
        extra: &str,
        session_id: Option<i64>,
        owner: &str,
        now_epoch: i64,
        lease_ms: i64,
    ) -> Result<Option<WorkItem>> {
        let sql = format!(
            "UPDATE pending_work SET status = 'processing', lease_owner = ?2, lease_expires_epoch = ?3,
                updated_at_epoch = ?1
             WHERE id = (SELECT w.id FROM pending_work w WHERE {READY} AND {extra} ORDER BY w.id LIMIT 1)
             RETURNING {COLUMNS}"
        );
        let expires = now_epoch.saturating_add(lease_ms.max(1));
        let item = match session_id {
            Some(sid) => self
                .conn
                .query_row(&sql, params![now_epoch, owner, expires, sid], from_row)
                .optional()?,
            None => self
                .conn
                .query_row(&sql, params![now_epoch, owner, expires], from_row)
                .optional()?,
        };
        Ok(item)
    }

    /// Extends a lease that is still held by `owner`.
    pub fn renew_lease(&self, id: i64, owner: &str, now_epoch: i64, lease_ms: i64) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE pending_work SET lease_expires_epoch = ?3, updated_at_epoch = ?4
             WHERE id = ?1 AND status = 'processing' AND lease_owner = ?2",
            params![id, owner, now_epoch.saturating_add(lease_ms), now_epoch],
        )?;
        if n == 0 {
            return Err(Error::LeaseLost(id));
        }
        Ok(())
    }

    /// Removes a finished item. Call it in the same transaction that stores
    /// the result, so the result is stored exactly once. Fails with
    /// [`Error::LeaseLost`] (and the caller's transaction should roll back)
    /// if the item is no longer leased to `owner`.
    pub fn complete_work(&self, id: i64, owner: &str) -> Result<()> {
        let n = self.conn.execute(
            "DELETE FROM pending_work WHERE id = ?1 AND status = 'processing' AND lease_owner = ?2",
            params![id, owner],
        )?;
        if n == 0 {
            return Err(Error::LeaseLost(id));
        }
        Ok(())
    }

    /// Records a failed attempt. The item is retried later (with backoff)
    /// until `policy.max_attempts`, then marked failed. Returns the new
    /// status.
    pub fn fail_work(
        &self,
        id: i64,
        owner: &str,
        error: &str,
        now_epoch: i64,
        policy: &RetryPolicy,
    ) -> Result<WorkStatus> {
        self.atomic(|| {
            let attempts: i64 = self
                .conn
                .query_row(
                    "SELECT attempts FROM pending_work WHERE id = ?1 AND status = 'processing' AND lease_owner = ?2",
                    params![id, owner],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::LeaseLost(id))?;
            let attempts = attempts + 1;
            let status = if attempts >= policy.max_attempts.max(1) {
                WorkStatus::Failed
            } else {
                WorkStatus::Pending
            };
            self.conn.execute(
                "UPDATE pending_work SET status = ?2, attempts = ?3, last_error = ?4,
                    available_at_epoch = ?5, lease_owner = NULL, lease_expires_epoch = NULL,
                    updated_at_epoch = ?6
                 WHERE id = ?1",
                params![
                    id,
                    status.as_str(),
                    attempts,
                    error,
                    now_epoch.saturating_add(policy.delay_ms(attempts)),
                    now_epoch
                ],
            )?;
            Ok(status)
        })
    }

    /// Gives an item back without counting an attempt (for example on a
    /// clean shutdown, or when the provider is paused). It becomes ready at
    /// `available_at_epoch`.
    pub fn release_work(&self, id: i64, owner: &str, available_at_epoch: i64) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE pending_work SET status = 'pending', lease_owner = NULL, lease_expires_epoch = NULL,
                available_at_epoch = ?3, updated_at_epoch = ?3
             WHERE id = ?1 AND status = 'processing' AND lease_owner = ?2",
            params![id, owner, available_at_epoch],
        )?;
        if n == 0 {
            return Err(Error::LeaseLost(id));
        }
        Ok(())
    }

    /// Run once when a worker starts, while it holds the data directory
    /// lock. Every item still marked processing belonged to a worker that is
    /// gone: it becomes pending again (its attempt is not counted, because
    /// the crash was not the item's fault). Items created before
    /// `now - max_age_ms` are marked failed with reason `expired`.
    pub fn recover_queue(&self, now_epoch: i64, max_age_ms: i64) -> Result<RecoveryReport> {
        self.atomic(|| {
            let cutoff = now_epoch.saturating_sub(max_age_ms);
            let expired = self.conn.execute(
                "UPDATE pending_work SET status = 'failed', last_error = 'expired',
                    lease_owner = NULL, lease_expires_epoch = NULL, updated_at_epoch = ?1
                 WHERE status IN ('pending', 'processing') AND created_at_epoch < ?2",
                params![now_epoch, cutoff],
            )?;
            let requeued = self.conn.execute(
                "UPDATE pending_work SET status = 'pending', lease_owner = NULL, lease_expires_epoch = NULL,
                    available_at_epoch = MIN(available_at_epoch, ?1), updated_at_epoch = ?1
                 WHERE status = 'processing'",
                params![now_epoch],
            )?;
            Ok(RecoveryReport { requeued, expired })
        })
    }

    /// Puts a failed item back in the queue (an explicit user action).
    pub fn retry_failed(&self, id: i64, now_epoch: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE pending_work SET status = 'pending', attempts = 0, last_error = NULL,
                available_at_epoch = ?2, created_at_epoch = ?2, updated_at_epoch = ?2
             WHERE id = ?1 AND status = 'failed'",
            params![id, now_epoch],
        )? == 1)
    }

    /// Deletes items with the given status (for `queue clear`). Returns the
    /// number removed.
    pub fn clear_queue(&self, status: WorkStatus) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM pending_work WHERE status = ?1",
            [status.as_str()],
        )?)
    }

    pub fn work_item(&self, id: i64) -> Result<Option<WorkItem>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM pending_work WHERE id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    /// Items with a given status, oldest first.
    pub fn work_items(&self, status: WorkStatus, limit: usize) -> Result<Vec<WorkItem>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pending_work WHERE status = ?1 ORDER BY id LIMIT {limit}"
        ))?;
        let rows = stmt.query_map([status.as_str()], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Items of a session that are still to do (pending or processing),
    /// optionally of one kind.
    pub fn open_work_for_session(&self, session_id: i64, kind: Option<WorkKind>) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM pending_work WHERE session_id = ?1
               AND status IN ('pending', 'processing') AND (?2 IS NULL OR kind = ?2)",
            params![session_id, kind.map(|k| k.as_str())],
            |r| r.get(0),
        )?)
    }

    /// The earliest time a pending item becomes ready, if any is pending.
    pub fn next_available_epoch(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MIN(available_at_epoch) FROM pending_work WHERE status = 'pending'",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn queue_stats(&self) -> Result<QueueStats> {
        let mut stats = QueueStats::default();
        let mut stmt = self
            .conn
            .prepare("SELECT status, COUNT(*) FROM pending_work GROUP BY status")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (status, n) = row?;
            match WorkStatus::parse(&status) {
                WorkStatus::Pending => stats.pending = n,
                WorkStatus::Processing => stats.processing = n,
                WorkStatus::Failed => stats.failed = n,
            }
        }
        Ok(stats)
    }
}
