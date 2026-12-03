mod common;

use cmem_storage::{DocKind, FtsQuery, MatchMode, NewSummary, NewUserPrompt, ProjectScope, Store};
use common::{observation, session};

fn ids(hits: Vec<cmem_storage::FtsHit>) -> Vec<i64> {
    hits.into_iter().map(|h| h.id).collect()
}

#[test]
fn query_building_is_safe() {
    assert_eq!(FtsQuery::from_text("   ", MatchMode::All), None);
    assert_eq!(FtsQuery::from_text("!!! ---", MatchMode::All), None);
    assert_eq!(
        FtsQuery::from_text("login bug", MatchMode::All)
            .unwrap()
            .as_str(),
        "\"login\" AND \"bug\""
    );
    assert_eq!(
        FtsQuery::from_text("login bug", MatchMode::Any)
            .unwrap()
            .as_str(),
        "\"login\" OR \"bug\""
    );

    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    // Text full of FTS5 syntax must not error.
    for nasty in [
        "\"unbalanced",
        "NEAR(a b)",
        "title:foo",
        "a* -b OR AND",
        "(( a ((",
        "x'); DROP TABLE observations; --",
    ] {
        let q = FtsQuery::from_text(nasty, MatchMode::Any).unwrap();
        db.fts_search(DocKind::Observation, &q, &ProjectScope::All, 10)
            .unwrap_or_else(|e| panic!("query {nasty:?} failed: {e}"));
    }
    // A raw expression with bad syntax returns an error, not a panic.
    assert!(db
        .fts_search(
            DocKind::Observation,
            &FtsQuery::raw("\"open"),
            &ProjectScope::All,
            10
        )
        .is_err());
}

#[test]
fn observations_are_found_ranked_and_scoped() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let a = session(&db, "ca", "alpha");
    let b = session(&db, "cb", "beta");
    let strong = db
        .insert_observation(&observation(
            &a,
            "Token refresh fixes login",
            "Login failed because the token expired. Login now refreshes the token.",
        ))
        .unwrap()
        .id;
    let weak = db
        .insert_observation(&observation(
            &a,
            "Refactor config",
            "Moved login settings to config.",
        ))
        .unwrap()
        .id;
    let other = db
        .insert_observation(&observation(&b, "Login page", "Built the login page."))
        .unwrap()
        .id;

    let q = FtsQuery::from_text("login", MatchMode::All).unwrap();
    let alpha = db
        .fts_search(DocKind::Observation, &q, &ProjectScope::one("alpha"), 10)
        .unwrap();
    assert_eq!(ids(alpha.clone()), vec![strong, weak], "best match first");
    assert!(alpha[0].score >= alpha[1].score);
    assert!(alpha.iter().all(|h| h.project == "alpha"));

    let all = db
        .fts_search(DocKind::Observation, &q, &ProjectScope::All, 10)
        .unwrap();
    assert_eq!(all.len(), 3);
    assert!(ids(all).contains(&other));

    // All words must match in All mode; Any widens.
    let both = FtsQuery::from_text("token config", MatchMode::All).unwrap();
    assert!(db
        .fts_search(DocKind::Observation, &both, &ProjectScope::All, 10)
        .unwrap()
        .is_empty());
    let either = FtsQuery::from_text("token config", MatchMode::Any).unwrap();
    assert_eq!(
        db.fts_search(DocKind::Observation, &either, &ProjectScope::All, 10)
            .unwrap()
            .len(),
        2
    );

    // Facts and concepts are indexed too; diacritics fold (unicode61).
    let fact = FtsQuery::from_text("gotcha", MatchMode::All).unwrap();
    assert_eq!(
        db.fts_search(DocKind::Observation, &fact, &ProjectScope::All, 10)
            .unwrap()
            .len(),
        3
    );
    let mut cafe = observation(&a, "Café menu", "Résumé of the café");
    cafe.facts = vec![];
    let cafe_id = db.insert_observation(&cafe).unwrap().id;
    let q = FtsQuery::from_text("cafe resume", MatchMode::All).unwrap();
    assert_eq!(
        ids(db
            .fts_search(DocKind::Observation, &q, &ProjectScope::All, 10)
            .unwrap()),
        vec![cafe_id]
    );

    // Limit is honoured.
    let q = FtsQuery::from_text("login", MatchMode::All).unwrap();
    assert_eq!(
        db.fts_search(DocKind::Observation, &q, &ProjectScope::All, 1)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn index_follows_updates_and_deletes() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let a = session(&db, "ca", "alpha");
    let id = db
        .insert_observation(&observation(&a, "Original title", "about zebras"))
        .unwrap()
        .id;
    let zebra = FtsQuery::from_text("zebras", MatchMode::All).unwrap();
    let giraffe = FtsQuery::from_text("giraffes", MatchMode::All).unwrap();
    assert_eq!(
        db.fts_search(DocKind::Observation, &zebra, &ProjectScope::All, 10)
            .unwrap()
            .len(),
        1
    );

    store
        .connection()
        .execute(
            "UPDATE observations SET narrative = 'about giraffes' WHERE id = ?1",
            [id],
        )
        .unwrap();
    assert!(db
        .fts_search(DocKind::Observation, &zebra, &ProjectScope::All, 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        db.fts_search(DocKind::Observation, &giraffe, &ProjectScope::All, 10)
            .unwrap()
            .len(),
        1
    );

    // A bookkeeping update must not disturb the index.
    db.bump_relevance(&[id]).unwrap();
    db.fts_integrity_check().unwrap();

    db.delete_observation(id).unwrap();
    assert!(db
        .fts_search(DocKind::Observation, &giraffe, &ProjectScope::All, 10)
        .unwrap()
        .is_empty());
    db.fts_integrity_check().unwrap();
    db.fts_rebuild().unwrap();
    db.fts_integrity_check().unwrap();
}

#[test]
fn summaries_and_prompts_are_searchable() {
    let store = Store::open_in_memory().unwrap();
    let db = store.db();
    let a = session(&db, "ca", "alpha");
    let b = session(&db, "cb", "beta");
    let sid = db
        .insert_summary(&NewSummary {
            memory_session_id: a.memory_session_id.clone(),
            project: "alpha".into(),
            request: Some("Migrate database".into()),
            learned: Some("postgres needs a vacuum".into()),
            ..Default::default()
        })
        .unwrap();
    let q = FtsQuery::from_text("vacuum", MatchMode::All).unwrap();
    assert_eq!(
        ids(db
            .fts_search(DocKind::Summary, &q, &ProjectScope::one("alpha"), 5)
            .unwrap()),
        vec![sid]
    );
    assert!(db
        .fts_search(DocKind::Summary, &q, &ProjectScope::one("beta"), 5)
        .unwrap()
        .is_empty());

    let pa = db
        .insert_prompt(&NewUserPrompt {
            session_id: a.id,
            prompt_number: 1,
            prompt_text: Some("please add dark mode".into()),
            created_at_epoch: None,
        })
        .unwrap();
    db.insert_prompt(&NewUserPrompt {
        session_id: b.id,
        prompt_number: 1,
        prompt_text: Some("dark mode for beta".into()),
        created_at_epoch: None,
    })
    .unwrap();
    // A private turn has no text and is never found.
    db.insert_prompt(&NewUserPrompt {
        session_id: a.id,
        prompt_number: 2,
        prompt_text: None,
        created_at_epoch: None,
    })
    .unwrap();
    let q = FtsQuery::from_text("dark mode", MatchMode::All).unwrap();
    assert_eq!(
        ids(db
            .fts_search(DocKind::Prompt, &q, &ProjectScope::one("alpha"), 5)
            .unwrap()),
        vec![pa]
    );
    assert_eq!(
        db.fts_search(DocKind::Prompt, &q, &ProjectScope::All, 5)
            .unwrap()
            .len(),
        2
    );
    db.fts_integrity_check().unwrap();
}
