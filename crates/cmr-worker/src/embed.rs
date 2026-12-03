//! Background embedding: gives every observation, summary and prompt a
//! vector when an embedder is configured. Woken after each stored result
//! and by nudges; also back-fills every older record the first time a model
//! is enabled. Embedding runs off the database lock, in batches.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use cmr_search::backfill::{embed_docs, pending, store_vectors};
use cmr_search::models::load_embedder;

use crate::runner::with_db;
use crate::{log, WorkerState};

const BATCH: usize = 32;

fn set_note(state: &WorkerState, note: &str) {
    if let Ok(mut n) = state.embed_note.lock() {
        *n = note.to_string();
    }
}

pub async fn run_loop(state: Arc<WorkerState>) {
    let mut shutdown = state.shutdown.subscribe();
    let (data, cfg) = (state.data.clone(), state.config.search.clone());
    let choice = match tokio::task::spawn_blocking(move || load_embedder(&data, &cfg)).await {
        Ok(c) => c,
        Err(e) => {
            log(&format!("embedder: {e}"));
            return;
        }
    };
    set_note(&state, &choice.note);
    log(&format!("embedder: {}", choice.note));
    let Some(embedder) = choice.embedder else {
        return;
    };
    let model = embedder.model_id().to_string();
    let mut announced = false;
    loop {
        if *shutdown.borrow() {
            return;
        }
        let m = model.clone();
        let docs = match with_db(&state, move |s| {
            pending(&s.db(), &m, BATCH).map_err(cmr_storage::Error::Invalid)
        })
        .await
        {
            Ok(d) => d,
            Err(e) => {
                log(&format!("embedder: reading records failed: {e}"));
                Vec::new()
            }
        };
        if docs.is_empty() {
            state.embed_backlog.store(0, Ordering::SeqCst);
            if announced {
                log("embedder: every record has a vector");
                announced = false;
            }
            tokio::select! {
                _ = state.embed_wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                _ = shutdown.changed() => {}
            }
            continue;
        }
        let m = model.clone();
        let left = with_db(&state, move |s| s.db().count_missing_embeddings(&m))
            .await
            .unwrap_or(0);
        state.embed_backlog.store(left, Ordering::SeqCst);
        if !announced && left > BATCH as i64 {
            log(&format!("embedder: back-filling {left} record(s)"));
            announced = true;
        }
        let e = embedder.clone();
        let docs2 = docs.clone();
        let result = tokio::task::spawn_blocking(move || embed_docs(e.as_ref(), &docs2))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        let vecs = match result {
            Ok(v) => v,
            Err(err) => {
                // A model that fails once fails again: stop rather than spin.
                let msg = format!("embedding failed ({err}); vectors paused until the next start");
                log(&format!("embedder: {msg}"));
                set_note(&state, &msg);
                state.embed_backlog.store(-1, Ordering::SeqCst);
                return;
            }
        };
        let m = model.clone();
        if let Err(e) = with_db(&state, move |s| {
            store_vectors(&s.db(), &m, &docs, &vecs).map_err(cmr_storage::Error::Invalid)
        })
        .await
        {
            log(&format!("embedder: storing vectors failed: {e}"));
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
}
