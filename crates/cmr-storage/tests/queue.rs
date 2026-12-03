mod common;

use std::process::Command;

use cmr_storage::{Error, NewWork, ProjectScope, RetryPolicy, Store, WorkKind, WorkStatus};
use common::{observation, session};
use serde_json::json;

const LEASE: i64 = 60_000;
const DAY: i64 = 24 * 60 * 60 * 1000;

fn work(session_id: i64, key: Option<&str>, now: i64) -> NewWork {
    NewWork {
        session_id,
        kind: WorkKind::Observation,
        dedup_key: key.map(str::to_string),
        payload: json!({"tool_name": "Read", "tool_use_id": key}),
        now_epoch: now,
    }
}

#[test]
fn enqueue_dedupes_by_key() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let a = db.enqueue(&work(s.id, Some("toolu_1"), 1)).unwrap();
    let b = db.enqueue(&work(s.id, Some("toolu_1"), 2)).unwrap();
    let c = db.enqueue(&work(s.id, None, 3)).unwrap();
    let d = db.enqueue(&work(s.id, None, 4)).unwrap();
    assert!(!a.duplicate);
    assert!(b.duplicate);
    assert_eq!(a.id, b.id);
    assert!(!c.duplicate && !d.duplicate && c.id != d.id);
    assert_eq!(db.queue_stats().unwrap().pending, 3);
    let item = db.work_item(a.id).unwrap().unwrap();
    assert_eq!(item.payload["tool_name"], "Read");
    assert_eq!(item.kind, WorkKind::Observation);
}

#[test]
fn claims_in_order_one_per_session_and_sessions_in_parallel() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s1 = session(&db, "c1", "alpha");
    let s2 = session(&db, "c2", "alpha");
    let a1 = db.enqueue(&work(s1.id, Some("a1"), 1)).unwrap().id;
    let a2 = db.enqueue(&work(s1.id, Some("a2"), 2)).unwrap().id;
    let b1 = db.enqueue(&work(s2.id, Some("b1"), 3)).unwrap().id;

    let first = db.claim_next("w", 10, LEASE).unwrap().unwrap();
    assert_eq!(first.id, a1);
    assert_eq!(first.status, WorkStatus::Processing);
    assert_eq!(first.lease_owner.as_deref(), Some("w"));
    // a2 waits for a1 (same session); b1 is free.
    let second = db.claim_next("w", 10, LEASE).unwrap().unwrap();
    assert_eq!(second.id, b1);
    assert!(db.claim_next("w", 10, LEASE).unwrap().is_none());

    db.complete_work(a1, "w").unwrap();
    assert_eq!(db.claim_next("w", 10, LEASE).unwrap().unwrap().id, a2);

    // Per-session claim.
    let s3 = session(&db, "c3", "alpha");
    let c1 = db.enqueue(&work(s3.id, None, 4)).unwrap().id;
    assert!(db
        .claim_next_for_session(s1.id, "w", 10, LEASE)
        .unwrap()
        .is_none());
    assert_eq!(
        db.claim_next_for_session(s3.id, "w", 10, LEASE)
            .unwrap()
            .unwrap()
            .id,
        c1
    );
}

#[test]
fn completing_in_a_transaction_stores_the_result_exactly_once() {
    let mut store = Store::open_in_memory().unwrap();
    let s = session(&store.db(), "c1", "alpha");
    let id = store.db().enqueue(&work(s.id, Some("t1"), 1)).unwrap().id;
    let item = store.db().claim_next("w", 2, LEASE).unwrap().unwrap();
    assert_eq!(item.id, id);

    // Failing after the insert rolls back both the result and the dequeue.
    let res: cmr_storage::Result<()> = store.transaction(|db| {
        db.insert_observation(&observation(&s, "T", "n"))?;
        db.complete_work(item.id, "w")?;
        Err(Error::Invalid("crash before commit".into()))
    });
    assert!(res.is_err());
    assert_eq!(
        store.db().count_observations(&ProjectScope::All).unwrap(),
        0
    );
    assert_eq!(store.db().queue_stats().unwrap().processing, 1);

    store
        .transaction(|db| {
            db.insert_observation(&observation(&s, "T", "n"))?;
            db.complete_work(item.id, "w")
        })
        .unwrap();
    assert_eq!(
        store.db().count_observations(&ProjectScope::All).unwrap(),
        1
    );
    assert_eq!(store.db().queue_stats().unwrap(), Default::default());
}

#[test]
fn a_lost_lease_blocks_completion() {
    let mut store = Store::open_in_memory().unwrap();
    let s = session(&store.db(), "c1", "alpha");
    store.db().enqueue(&work(s.id, None, 0)).unwrap();
    let item = store.db().claim_next("old", 0, 100).unwrap().unwrap();

    // The lease runs out; another worker takes the item.
    let again = store.db().claim_next("new", 200, LEASE).unwrap().unwrap();
    assert_eq!(again.id, item.id);
    assert_eq!(again.lease_owner.as_deref(), Some("new"));

    // The first worker wakes up: it must not store its result.
    let res = store.transaction(|db| {
        db.insert_observation(&observation(&s, "dup", "dup"))?;
        db.complete_work(item.id, "old")
    });
    assert!(matches!(res, Err(Error::LeaseLost(_))));
    assert_eq!(
        store.db().count_observations(&ProjectScope::All).unwrap(),
        0
    );
    assert!(matches!(
        store.db().renew_lease(item.id, "old", 300, LEASE),
        Err(Error::LeaseLost(_))
    ));
    store.db().renew_lease(item.id, "new", 300, LEASE).unwrap();
    store.db().complete_work(item.id, "new").unwrap();
}

#[test]
fn failures_back_off_then_stop() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let policy = RetryPolicy {
        max_attempts: 3,
        base_delay_ms: 1_000,
        max_delay_ms: 1_500,
    };
    assert_eq!(policy.delay_ms(1), 1_000);
    assert_eq!(policy.delay_ms(2), 1_500);
    let id = db.enqueue(&work(s.id, None, 0)).unwrap().id;

    let mut now = 0;
    for attempt in 1..=3 {
        let item = db.claim_next("w", now, LEASE).unwrap().unwrap();
        assert_eq!(item.id, id);
        let status = db
            .fail_work(id, "w", "provider down", now, &policy)
            .unwrap();
        let item = db.work_item(id).unwrap().unwrap();
        assert_eq!(item.attempts, attempt);
        assert_eq!(item.last_error.as_deref(), Some("provider down"));
        if attempt < 3 {
            assert_eq!(status, WorkStatus::Pending);
            // Not claimable before the backoff ends.
            assert!(db.claim_next("w", now + 1, LEASE).unwrap().is_none());
            now = item.available_at_epoch;
        } else {
            assert_eq!(status, WorkStatus::Failed);
        }
    }
    // A failed item is never handed out again by itself.
    assert!(db.claim_next("w", now + DAY, LEASE).unwrap().is_none());
    assert_eq!(db.queue_stats().unwrap().failed, 1);
    assert_eq!(db.work_items(WorkStatus::Failed, 10).unwrap().len(), 1);

    // Only an explicit retry brings it back.
    assert!(db.retry_failed(id, now).unwrap());
    let item = db.claim_next("w", now, LEASE).unwrap().unwrap();
    assert_eq!(item.attempts, 0);
    db.release_work(id, "w", now + 10).unwrap();
    assert!(db.claim_next("w", now, LEASE).unwrap().is_none());
    assert!(db.claim_next("w", now + 10, LEASE).unwrap().is_some());
    assert!(matches!(
        db.fail_work(id, "someone-else", "x", now, &policy),
        Err(Error::LeaseLost(_))
    ));
}

#[test]
fn recovery_after_simulated_crash_requeues_work() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let (sid, first, second);
    {
        let store = Store::open(&path).unwrap();
        let db = store.db();
        let s = session(&db, "c1", "alpha");
        sid = s.id;
        first = db.enqueue(&work(s.id, Some("t1"), 1_000)).unwrap().id;
        second = db.enqueue(&work(s.id, Some("t2"), 1_000)).unwrap().id;
        let claimed = db
            .claim_next("dead-worker", 1_000, 10 * LEASE)
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, first);
        // The worker "crashes": the store is dropped with the item still
        // marked processing and nothing completed.
    }

    let store = Store::open(&path).unwrap();
    let db = store.db();
    assert_eq!(db.queue_stats().unwrap().processing, 1);
    // Before recovery the lease is still valid, so nothing can be claimed.
    assert!(db.claim_next("new", 2_000, LEASE).unwrap().is_none());

    let report = db.recover_queue(2_000, DAY).unwrap();
    assert_eq!(report.requeued, 1);
    assert_eq!(report.expired, 0);
    let item = db.claim_next("new", 2_000, LEASE).unwrap().unwrap();
    assert_eq!(item.id, first, "order is kept after recovery");
    assert_eq!(item.attempts, 0, "a crash does not count as an attempt");
    assert_eq!(item.session_id, sid);
    db.complete_work(first, "new").unwrap();
    assert_eq!(
        db.claim_next("new", 2_000, LEASE).unwrap().unwrap().id,
        second
    );
}

#[test]
fn recovery_expires_old_work() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let old = db.enqueue(&work(s.id, None, 0)).unwrap().id;
    let fresh = db.enqueue(&work(s.id, None, 2 * DAY)).unwrap().id;
    db.claim_next("w", 0, LEASE).unwrap();
    let report = db.recover_queue(2 * DAY + 1, DAY).unwrap();
    assert_eq!(report.expired, 1);
    let old = db.work_item(old).unwrap().unwrap();
    assert_eq!(old.status, WorkStatus::Failed);
    assert_eq!(old.last_error.as_deref(), Some("expired"));
    assert_eq!(
        db.claim_next("w", 2 * DAY + 1, LEASE).unwrap().unwrap().id,
        fresh
    );
    assert_eq!(db.clear_queue(WorkStatus::Failed).unwrap(), 1);
}

/// Runs in a child process: claims an item and aborts without unwinding,
/// like a worker killed in the middle of a job.
#[test]
fn crash_child() {
    let Ok(path) = std::env::var("CMEM_TEST_CRASH_DB") else {
        return;
    };
    let store = Store::open(&path).unwrap();
    let item = store
        .db()
        .claim_next("child", 1_000, 10 * LEASE)
        .unwrap()
        .unwrap();
    assert_eq!(item.status, WorkStatus::Processing);
    std::process::abort();
}

#[test]
fn recovery_after_a_real_process_abort() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let id = {
        let store = Store::open(&path).unwrap();
        let s = session(&store.db(), "c1", "alpha");
        store
            .db()
            .enqueue(&work(s.id, Some("t1"), 1_000))
            .unwrap()
            .id
    };

    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child", "--nocapture", "--test-threads=1"])
        .env("CMEM_TEST_CRASH_DB", &path)
        .status()
        .unwrap();
    assert!(!status.success(), "the child must have aborted");

    let store = Store::open(&path).unwrap();
    let db = store.db();
    let item = db.work_item(id).unwrap().unwrap();
    assert_eq!(item.status, WorkStatus::Processing);
    assert_eq!(item.lease_owner.as_deref(), Some("child"));

    assert_eq!(db.recover_queue(2_000, DAY).unwrap().requeued, 1);
    let again = db.claim_next("parent", 2_000, LEASE).unwrap().unwrap();
    assert_eq!(again.id, id);
    db.complete_work(id, "parent").unwrap();
    assert_eq!(db.queue_stats().unwrap(), Default::default());
}

#[test]
fn open_work_and_next_available() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    assert_eq!(db.next_available_epoch().unwrap(), None);
    db.enqueue(&work(s.id, Some("a"), 10)).unwrap();
    db.enqueue(&NewWork {
        kind: WorkKind::Summarize,
        ..work(s.id, Some("b"), 5)
    })
    .unwrap();
    assert_eq!(db.open_work_for_session(s.id, None).unwrap(), 2);
    assert_eq!(
        db.open_work_for_session(s.id, Some(WorkKind::Summarize))
            .unwrap(),
        1
    );
    assert_eq!(db.next_available_epoch().unwrap(), Some(5));
}
