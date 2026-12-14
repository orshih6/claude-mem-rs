mod common;

use cmr_storage::{
    observation_content_hash, DocKind, Embedding, Error, ExtraTable, NewSession, NewSummary,
    NewToolEvent, NewUserPrompt, ProjectScope, SessionStatus, Store,
};
use common::{observation, session};
use serde_json::json;

#[test]
fn sessions_are_created_once_per_platform_and_content_id() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let new = NewSession {
        content_session_id: "c1".into(),
        project: "alpha".into(),
        cwd: Some("/work/alpha".into()),
        user_prompt: Some("first".into()),
        started_at_epoch: Some(1_000),
        ..Default::default()
    };
    let (s1, created) = db.get_or_create_session(&new).unwrap();
    assert!(created);
    assert_eq!(s1.platform_source, "claude");
    assert_eq!(s1.status, SessionStatus::Active);
    assert_eq!(s1.started_at_epoch, 1_000);
    assert!(!s1.memory_session_id.is_empty());

    let (s2, created) = db
        .get_or_create_session(&NewSession {
            user_prompt: Some("second".into()),
            ..new.clone()
        })
        .unwrap();
    assert!(!created);
    assert_eq!(s2, s1, "an existing session is returned unchanged");

    // Same content id on another platform is another session.
    let (s3, created) = db
        .get_or_create_session(&NewSession {
            platform_source: Some("codex".into()),
            ..new.clone()
        })
        .unwrap();
    assert!(created);
    assert_ne!(s3.id, s1.id);

    assert_eq!(db.session(s1.id).unwrap().unwrap(), s1);
    assert_eq!(
        db.session_by_memory_id(&s1.memory_session_id)
            .unwrap()
            .unwrap(),
        s1
    );
    assert_eq!(db.next_prompt_number(s1.id).unwrap(), 1);
    assert_eq!(db.next_prompt_number(s1.id).unwrap(), 2);

    db.set_session_status(s1.id, SessionStatus::Completed, 5_000)
        .unwrap();
    db.set_session_title(s1.id, Some("Login fix")).unwrap();
    let s = db.session(s1.id).unwrap().unwrap();
    assert_eq!(s.status, SessionStatus::Completed);
    assert_eq!(s.completed_at_epoch, Some(5_000));
    assert_eq!(s.custom_title.as_deref(), Some("Login fix"));
    assert_eq!(s.prompt_counter, 2);

    assert!(matches!(
        db.get_or_create_session(&NewSession {
            content_session_id: " ".into(),
            project: "x".into(),
            ..Default::default()
        }),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn recent_sessions_are_scoped_and_case_insensitive() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    for (i, p) in ["Alpha", "beta", "alpha"].iter().enumerate() {
        db.get_or_create_session(&NewSession {
            content_session_id: format!("c{i}"),
            project: p.to_string(),
            started_at_epoch: Some(i as i64 * 10),
            ..Default::default()
        })
        .unwrap();
    }
    let alpha = db
        .recent_sessions(&ProjectScope::one("ALPHA"), 10, None)
        .unwrap();
    assert_eq!(
        alpha
            .iter()
            .map(|s| s.content_session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["c2", "c0"]
    );
    assert_eq!(
        db.recent_sessions(&ProjectScope::All, 10, None)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        db.recent_sessions(&ProjectScope::many(Vec::<String>::new()), 10, None)
            .unwrap()
            .len(),
        0,
        "an empty project list sees nothing, never everything"
    );
    assert_eq!(
        db.recent_sessions(&ProjectScope::All, 10, Some(15))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(db.projects().unwrap().len(), 2);
}

#[test]
fn observations_write_read_and_dedupe() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");

    let mut new = observation(&s, "Fixed login bug", "The token expired.");
    new.metadata = Some(json!({"source": "test"}));
    new.created_at_epoch = Some(42);
    let first = db.insert_observation(&new).unwrap();
    assert!(first.inserted);

    let o = db.observation(first.id).unwrap().unwrap();
    assert_eq!(o.obs_type, "bugfix");
    assert_eq!(o.title.as_deref(), Some("Fixed login bug"));
    assert_eq!(o.facts, vec!["fact one", "fact two"]);
    assert_eq!(o.concepts, vec!["gotcha"]);
    assert_eq!(o.files_read, vec!["src/auth.rs"]);
    assert_eq!(o.files_modified, vec!["src/login.rs"]);
    assert_eq!(o.metadata, Some(json!({"source": "test"})));
    assert_eq!(o.created_at_epoch, 42);
    assert_eq!(o.occurrence_count, 1);
    assert_eq!(o.generated_by.as_deref(), Some("none"));

    // Same session, title and narrative: no new row.
    let again = db.insert_observation(&new).unwrap();
    assert_eq!(again.id, first.id);
    assert!(!again.inserted);
    assert_eq!(
        db.observation(first.id).unwrap().unwrap().occurrence_count,
        2
    );

    // File index.
    let by_file = db
        .observations_for_file(&ProjectScope::one("alpha"), "src/login.rs", 10)
        .unwrap();
    assert_eq!(by_file.len(), 1);
    assert!(db
        .observations_for_file(&ProjectScope::one("beta"), "src/login.rs", 10)
        .unwrap()
        .is_empty());

    // Empty observations are refused.
    let mut empty = observation(&s, "", "");
    empty.title = None;
    empty.narrative = None;
    assert!(matches!(
        db.insert_observation(&empty),
        Err(Error::Invalid(_))
    ));

    db.bump_relevance(&[first.id, first.id]).unwrap();
    assert_eq!(
        db.observation(first.id).unwrap().unwrap().relevance_count,
        2
    );
}

#[test]
fn content_hash_matches_claude_mem() {
    // Values computed with claude-mem's formula
    // (src/services/sqlite/observations/store.ts) in Node.
    assert_eq!(
        observation_content_hash("mem-1", Some("Fixed login bug"), Some("The token expired.")),
        "2c81871b324bafdc"
    );
    assert_eq!(
        observation_content_hash("mem-1", Some("a\0b"), None),
        "tuple-a730129d06bca7c1ffccefb7506c92588aa1aad28f5a3c92f5710c3327086cab"
    );
}

#[test]
fn observations_are_isolated_per_project() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let a = session(&db, "ca", "alpha");
    let b = session(&db, "cb", "beta");
    let wt = session(&db, "cw", "alpha-worktree");
    let oa = db
        .insert_observation(&observation(&a, "A", "in alpha"))
        .unwrap()
        .id;
    let ob = db
        .insert_observation(&observation(&b, "B", "in beta"))
        .unwrap()
        .id;
    let ow = db
        .insert_observation(&observation(&wt, "W", "in worktree"))
        .unwrap()
        .id;

    let alpha = ProjectScope::one("alpha");
    let ids = |v: Vec<cmr_storage::Observation>| v.into_iter().map(|o| o.id).collect::<Vec<_>>();
    assert_eq!(
        ids(db.recent_observations(&alpha, &[], 10, None).unwrap()),
        vec![oa]
    );
    assert_eq!(
        ids(db.observations_by_ids(&[ob, oa], &alpha).unwrap()),
        vec![oa],
        "out-of-scope ids are dropped"
    );
    assert_eq!(db.count_observations(&ProjectScope::All).unwrap(), 3);

    // A merged project becomes visible to the project it was merged into.
    assert_eq!(db.merge_project("alpha-worktree", "alpha").unwrap(), 1);
    let mut got = ids(db.recent_observations(&alpha, &[], 10, None).unwrap());
    got.sort();
    assert_eq!(got, vec![oa, ow]);
    let strict = ProjectScope::Projects {
        keys: vec!["alpha".into()],
        include_merged: false,
    };
    assert_eq!(
        ids(db.recent_observations(&strict, &[], 10, None).unwrap()),
        vec![oa]
    );

    // Type filter and ordering by id list.
    assert!(db
        .recent_observations(&ProjectScope::All, &["decision".into()], 10, None)
        .unwrap()
        .is_empty());
    assert_eq!(
        ids(db
            .observations_by_ids(&[ow, ob, oa], &ProjectScope::All)
            .unwrap()),
        vec![ow, ob, oa]
    );
}

#[test]
fn summaries_write_and_read() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let id = db
        .insert_summary(&NewSummary {
            memory_session_id: s.memory_session_id.clone(),
            project: "alpha".into(),
            request: Some("Fix login".into()),
            investigated: Some("auth flow".into()),
            learned: Some("tokens expire after 1h".into()),
            completed: Some("refresh added".into()),
            next_steps: Some("add tests".into()),
            notes: None,
            files_read: vec!["src/auth.rs".into()],
            files_edited: vec!["src/login.rs".into()],
            prompt_number: Some(3),
            created_at_epoch: Some(100),
            ..Default::default()
        })
        .unwrap();
    let got = db.summary(id).unwrap().unwrap();
    assert_eq!(got.request.as_deref(), Some("Fix login"));
    assert_eq!(got.files_edited, vec!["src/login.rs"]);
    assert_eq!(got.notes, None);
    assert_eq!(got.prompt_number, Some(3));
    assert_eq!(
        db.summaries_for_session(&s.memory_session_id)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.recent_summaries(&ProjectScope::one("alpha"), 5, None)
            .unwrap()
            .len(),
        1
    );
    assert!(db
        .recent_summaries(&ProjectScope::one("beta"), 5, None)
        .unwrap()
        .is_empty());
    assert_eq!(
        db.summaries_by_ids(&[id], &ProjectScope::All)
            .unwrap()
            .len(),
        1
    );
    assert!(db.delete_summary(id).unwrap());
    assert!(db.summary(id).unwrap().is_none());
}

#[test]
fn prompts_keep_private_turns_without_text() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let p1 = db
        .insert_prompt(&NewUserPrompt {
            session_id: s.id,
            prompt_number: 1,
            prompt_text: Some("fix the login bug".into()),
            created_at_epoch: Some(10),
        })
        .unwrap();
    let p2 = db
        .insert_prompt(&NewUserPrompt {
            session_id: s.id,
            prompt_number: 2,
            prompt_text: Some("   ".into()),
            created_at_epoch: Some(20),
        })
        .unwrap();
    // Repeating a turn returns the first row.
    let p1_again = db
        .insert_prompt(&NewUserPrompt {
            session_id: s.id,
            prompt_number: 1,
            prompt_text: Some("different".into()),
            created_at_epoch: Some(30),
        })
        .unwrap();
    assert_eq!(p1_again, p1);

    let first = db.prompt(p1).unwrap().unwrap();
    assert_eq!(first.prompt_text.as_deref(), Some("fix the login bug"));
    assert!(!first.is_private);
    assert_eq!(first.content_session_id, "c1");
    let private = db.prompt_for_turn(s.id, 2).unwrap().unwrap();
    assert_eq!(private.id, p2);
    assert!(private.is_private);
    assert_eq!(private.prompt_text, None);

    assert_eq!(db.prompts_for_session(s.id).unwrap().len(), 2);
    assert_eq!(
        db.recent_prompts(&ProjectScope::one("alpha"), 10)
            .unwrap()
            .len(),
        2
    );
    assert!(db
        .recent_prompts(&ProjectScope::one("beta"), 10)
        .unwrap()
        .is_empty());

    assert!(matches!(
        db.insert_prompt(&NewUserPrompt {
            session_id: 999,
            prompt_number: 1,
            prompt_text: Some("x".into()),
            created_at_epoch: None
        }),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn tool_events_are_stored_once_and_linked() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let ev = NewToolEvent {
        session_id: s.id,
        project: "alpha".into(),
        tool_use_id: "toolu_1".into(),
        tool_name: "Read".into(),
        tool_input: Some(r#"{"file_path":"src/auth.rs"}"#.into()),
        tool_response: Some("fn main() {}".into()),
        ..Default::default()
    };
    let id = db.insert_tool_event(&ev).unwrap();
    assert_eq!(db.insert_tool_event(&ev).unwrap(), id);
    let obs = db
        .insert_observation(&observation(&s, "Read auth", "Looked at auth"))
        .unwrap()
        .id;
    assert_eq!(
        db.link_tool_events(s.id, &["toolu_1".into()], obs).unwrap(),
        1
    );
    let linked = db.tool_events_for_observation(obs).unwrap();
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].tool_name, "Read");
    assert_eq!(db.tool_events_for_session(s.id).unwrap().len(), 1);

    // Deleting the observation keeps the raw event but unlinks it.
    db.delete_observation(obs).unwrap();
    assert_eq!(
        db.tool_events_for_session(s.id).unwrap()[0].observation_id,
        None
    );
}

#[test]
fn embeddings_round_trip_and_follow_their_document() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let a = session(&db, "ca", "alpha");
    let b = session(&db, "cb", "beta");
    let oa = db
        .insert_observation(&observation(&a, "A", "alpha text"))
        .unwrap()
        .id;
    let ob = db
        .insert_observation(&observation(&b, "B", "beta text"))
        .unwrap()
        .id;
    let e = Embedding {
        doc_kind: DocKind::Observation,
        doc_id: oa,
        model: "fake-3".into(),
        vector: vec![0.5, -1.25, 3.0],
        content_hash: "h".into(),
    };
    db.put_embedding(&e).unwrap();
    db.put_embedding(&Embedding {
        doc_id: ob,
        ..e.clone()
    })
    .unwrap();
    assert_eq!(
        db.embedding(DocKind::Observation, oa, "fake-3")
            .unwrap()
            .unwrap(),
        e
    );

    let in_alpha = db
        .embeddings_in_scope(DocKind::Observation, "fake-3", &ProjectScope::one("alpha"))
        .unwrap();
    assert_eq!(in_alpha, vec![(oa, vec![0.5, -1.25, 3.0])]);
    assert_eq!(
        db.observations_missing_embedding("other", &ProjectScope::All, 10)
            .unwrap(),
        vec![oa, ob]
    );
    assert!(db
        .observations_missing_embedding("fake-3", &ProjectScope::All, 10)
        .unwrap()
        .is_empty());

    // Replacing keeps one row.
    db.put_embedding(&Embedding {
        vector: vec![1.0, 2.0, 3.0],
        ..e.clone()
    })
    .unwrap();
    assert_eq!(
        db.embedding(DocKind::Observation, oa, "fake-3")
            .unwrap()
            .unwrap()
            .vector,
        vec![1.0, 2.0, 3.0]
    );

    // Deleting the document deletes its vector.
    db.delete_observation(oa).unwrap();
    assert!(db
        .embedding(DocKind::Observation, oa, "fake-3")
        .unwrap()
        .is_none());
    assert_eq!(db.delete_embeddings_for_model("fake-3").unwrap(), 1);
    assert!(matches!(
        db.put_embedding(&Embedding {
            vector: vec![],
            ..e
        }),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn deleting_a_session_removes_everything_it_owns() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let keep = session(&db, "c2", "alpha");
    db.insert_observation(&observation(&s, "A", "a")).unwrap();
    db.insert_observation(&observation(&keep, "K", "k"))
        .unwrap();
    db.insert_summary(&NewSummary {
        memory_session_id: s.memory_session_id.clone(),
        project: "alpha".into(),
        request: Some("r".into()),
        ..Default::default()
    })
    .unwrap();
    db.insert_prompt(&NewUserPrompt {
        session_id: s.id,
        prompt_number: 1,
        prompt_text: Some("p".into()),
        created_at_epoch: None,
    })
    .unwrap();
    db.enqueue(&cmr_storage::NewWork {
        session_id: s.id,
        kind: cmr_storage::WorkKind::Observation,
        dedup_key: None,
        payload: json!({}),
        now_epoch: 1,
    })
    .unwrap();

    assert!(db.delete_session(s.id).unwrap());
    let count = |sql: &str| -> i64 { store.connection().query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM observations"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM observation_files"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM summaries"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM user_prompts"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM pending_work"), 0);
}

#[test]
fn legacy_rows_extra_columns_and_kv() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let row = json!({"id": 7, "route_key": "chat-1", "status": "sent"});
    db.put_legacy_row("telegram_wrapups", "7", &row).unwrap();
    db.put_legacy_row("telegram_wrapups", "7", &row).unwrap();
    db.put_legacy_row("sync_state", "cursor", &json!({"k": "cursor", "v": "42"}))
        .unwrap();
    assert_eq!(
        db.legacy_rows("telegram_wrapups").unwrap(),
        vec![("7".to_string(), row)]
    );

    let s = session(&db, "c1", "alpha");
    let extra = json!({"worker_port": 37777, "observed_billing": "max"});
    db.set_extra(ExtraTable::Sessions, s.id, &extra).unwrap();
    assert_eq!(db.extra(ExtraTable::Sessions, s.id).unwrap(), Some(extra));
    assert_eq!(db.extra(ExtraTable::Observations, 12345).unwrap(), None);

    assert_eq!(db.kv_get("missing").unwrap(), None);
    db.kv_set("k", "1").unwrap();
    db.kv_set("k", "2").unwrap();
    assert_eq!(db.kv_get("k").unwrap().as_deref(), Some("2"));
}

#[test]
fn transaction_rolls_back_on_error() {
    let mut store = Store::open_in_memory().unwrap();
    let s = session(&store.db(), "c1", "alpha");
    let res: cmr_storage::Result<()> = store.transaction(|db| {
        db.insert_observation(&observation(&s, "A", "a"))?;
        Err(Error::Invalid("boom".into()))
    });
    assert!(res.is_err());
    assert_eq!(
        store.db().count_observations(&ProjectScope::All).unwrap(),
        0
    );
    assert_eq!(
        store
            .connection()
            .query_row("SELECT COUNT(*) FROM observation_files", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

/// A new row is seeded with its creation day; an exact duplicate on a later
/// day re-confirms it, a second one that day does not, and the history keeps
/// the last ten days (claude-mem's persist.ts and strength.ts).
#[test]
fn duplicates_reinforce_the_stored_row() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "shop");
    let day = 86_400_000_i64;
    let t0 = 1_780_000_000_000_i64; // 2026-05-28
    let mut new = observation(&s, "Login timeout fixed", "Raised the timeout.");
    new.created_at_epoch = Some(t0);
    let first = db.insert_observation(&new).unwrap();
    assert!(first.inserted);
    let row = db.observation(first.id).unwrap().unwrap();
    assert_eq!(row.reinforcement_dates, vec!["2026-05-28"]);

    for k in 1..=12 {
        new.created_at_epoch = Some(t0 + k * day);
        let again = db.insert_observation(&new).unwrap();
        assert_eq!((again.id, again.inserted), (first.id, false));
    }
    // Same day again: no change.
    assert!(!db.reinforce_observation(first.id, t0 + 12 * day).unwrap());
    let row = db.observation(first.id).unwrap().unwrap();
    assert_eq!(row.reinforcement_dates.len(), 10);
    assert_eq!(row.reinforcement_dates.first().unwrap(), "2026-05-31");
    assert_eq!(row.reinforcement_dates.last().unwrap(), "2026-06-09");
    let last: String = db
        .connection()
        .query_row(
            "SELECT last_reinforced FROM observations WHERE id = ?1",
            [first.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(last, "2026-06-09");
    // A missing row is not an error.
    assert!(!db.reinforce_observation(999_999, t0).unwrap());
}

/// Expiry (migration 5): an expired row leaves the context queries but
/// stays stored, listed and readable by id.
#[test]
fn expired_observations_leave_context_but_stay_stored() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "shop");
    let scope = ProjectScope::one("shop");
    let mut old = observation(&s, "Deploy freeze", "No deploys this week.");
    old.files_modified = vec!["src/deploy.rs".into()];
    old.expires_at = Some("2020-01-31".into());
    let old = db.insert_observation(&old).unwrap().id;
    let mut later = observation(&s, "Freeze next year", "Planned.");
    later.files_modified = vec!["src/deploy.rs".into()];
    later.expires_at = Some(" 2999-12-31 ".into());
    let later = db.insert_observation(&later).unwrap().id;
    let mut plain = observation(&s, "Deploy script", "Runs the release.");
    plain.files_modified = vec!["src/deploy.rs".into()];
    let plain = db.insert_observation(&plain).unwrap().id;

    let ids = |v: Vec<cmr_storage::Observation>| {
        let mut v: Vec<i64> = v.into_iter().map(|o| o.id).collect();
        v.sort();
        v
    };
    assert_eq!(
        ids(db.recent_live_observations(&scope, &[], 10).unwrap()),
        vec![later, plain]
    );
    assert_eq!(
        ids(db
            .observations_for_file(&scope, "src/deploy.rs", 10)
            .unwrap()),
        vec![later, plain]
    );
    assert_eq!(
        ids(db.recent_observations(&scope, &[], 10, None).unwrap()),
        vec![old, later, plain]
    );
    let row = db.observation(old).unwrap().unwrap();
    assert_eq!(row.expires_at.as_deref(), Some("2020-01-31"));
    assert!(row.is_expired_on("2020-02-01"));
    assert!(!row.is_expired_on("2020-01-31"));
    assert_eq!(
        db.observation(later)
            .unwrap()
            .unwrap()
            .expires_at
            .as_deref(),
        Some("2999-12-31"),
        "trimmed"
    );

    // Cleared, it is back; set, it goes.
    assert!(db.set_observation_expiry(old, None).unwrap());
    assert!(db
        .set_observation_expiry(plain, Some("2020-01-01"))
        .unwrap());
    assert_eq!(
        ids(db.recent_live_observations(&scope, &[], 10).unwrap()),
        vec![old, later]
    );
    assert!(!db.set_observation_expiry(999, None).unwrap());
    assert!(matches!(
        db.set_observation_expiry(old, Some("next week")),
        Err(Error::Invalid(_))
    ));
    let mut bad = observation(&s, "Bad date", "x");
    bad.expires_at = Some("31/01/2020".into());
    assert!(matches!(
        db.insert_observation(&bad),
        Err(Error::Invalid(_))
    ));

    // A repeat with an expiry sets it; a repeat without one keeps it.
    let mut again = observation(&s, "Deploy script", "Runs the release.");
    again.expires_at = Some("2030-01-01".into());
    assert_eq!(db.insert_observation(&again).unwrap().id, plain);
    again.expires_at = None;
    db.insert_observation(&again).unwrap();
    assert_eq!(
        db.observation(plain)
            .unwrap()
            .unwrap()
            .expires_at
            .as_deref(),
        Some("2030-01-01")
    );
}

#[test]
fn observation_names_are_indexed_when_stored_and_for_old_rows() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    let id = db
        .insert_observation(&observation(&s, "Set oauth_token_file", "In config.rs."))
        .unwrap()
        .id;
    let links = |name: &str| {
        db.entity_links(&[name.to_string()], &ProjectScope::one("alpha"))
            .unwrap()
    };
    assert_eq!(
        links("oauth_token_file"),
        vec![("oauth_token_file".into(), id)]
    );
    assert_eq!(links("login.rs").len(), 1, "file names count");
    assert!(db
        .entity_links(&["oauth_token_file".into()], &ProjectScope::one("beta"))
        .unwrap()
        .is_empty());
    assert_eq!(db.count_missing_entities().unwrap(), 0);
    // A row from before the index (or older rules) is picked up later.
    store
        .connection()
        .execute_batch(
            "DELETE FROM observation_entities; UPDATE observations SET entities_version = NULL;",
        )
        .unwrap();
    assert!(links("oauth_token_file").is_empty());
    assert_eq!(db.count_missing_entities().unwrap(), 1);
    assert_eq!(db.index_missing_entities(10).unwrap(), 1);
    assert_eq!(db.index_missing_entities(10).unwrap(), 0);
    assert_eq!(links("oauth_token_file").len(), 1);
}

#[test]
fn indexing_names_waits_for_another_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = Store::open(&path).unwrap();
    let db = store.db();
    let s = session(&db, "c1", "alpha");
    db.insert_observation(&observation(&s, "Set oauth_token_file", "In config.rs."))
        .unwrap();
    store
        .connection()
        .execute_batch(
            "DELETE FROM observation_entities; UPDATE observations SET entities_version = NULL;",
        )
        .unwrap();
    // Another process takes the write lock, writes, and commits a moment
    // later, while indexing has already started.
    let other = Store::open(&path).unwrap();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let c = other.connection();
        c.execute_batch("BEGIN IMMEDIATE; INSERT INTO kv (key, value) VALUES ('k', 'v');")
            .unwrap();
        locked_tx.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        c.execute_batch("COMMIT").unwrap();
    });
    locked_rx.recv().unwrap();
    assert_eq!(db.index_missing_entities(10).unwrap(), 1);
    writer.join().unwrap();
    assert_eq!(db.count_missing_entities().unwrap(), 0);
}
