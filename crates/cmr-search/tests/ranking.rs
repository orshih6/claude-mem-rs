//! Ranking with the deterministic fake embedder: keyword search with no
//! model, hybrid fusion, filters, scope, date order, and back-fill.

use cmr_search::backfill::backfill_all;
use cmr_search::{Categories, FakeEmbedder, Filters, OrderBy, SearchRequest, Searcher, Strategy};
use cmr_storage::{
    now_ms, NewObservation, NewSession, NewSummary, NewUserPrompt, ProjectScope, Store,
};

struct Seed {
    store: Store,
    session: String,
    session_id: i64,
}

fn seed(project: &str) -> Seed {
    let store = Store::open_in_memory().unwrap();
    let (s, _) = store
        .db()
        .get_or_create_session(&NewSession {
            content_session_id: format!("c-{project}"),
            project: project.into(),
            ..Default::default()
        })
        .unwrap();
    Seed {
        session: s.memory_session_id.clone(),
        session_id: s.id,
        store,
    }
}

fn obs(seed: &Seed, project: &str, title: &str, narrative: &str, ty: &str, age_days: i64) -> i64 {
    obs_full(seed, project, title, narrative, ty, age_days, &[], &[])
}

#[allow(clippy::too_many_arguments)]
fn obs_full(
    seed: &Seed,
    project: &str,
    title: &str,
    narrative: &str,
    ty: &str,
    age_days: i64,
    concepts: &[&str],
    files: &[&str],
) -> i64 {
    seed.store
        .db()
        .insert_observation(&NewObservation {
            memory_session_id: seed.session.clone(),
            project: project.into(),
            obs_type: ty.into(),
            title: Some(title.into()),
            narrative: Some(narrative.into()),
            concepts: concepts.iter().map(|s| s.to_string()).collect(),
            files_modified: files.iter().map(|s| s.to_string()).collect(),
            created_at_epoch: Some(now_ms() - age_days * 86_400_000),
            ..Default::default()
        })
        .unwrap()
        .id
}

fn ids(r: &cmr_search::SearchResults) -> Vec<i64> {
    r.observations.iter().map(|o| o.id).collect()
}

fn req(q: &str, project: &str) -> SearchRequest {
    SearchRequest::new(Some(q.into()), Filters::new(ProjectScope::one(project)))
}

#[test]
fn keyword_search_works_with_no_model() {
    let s = seed("shop");
    let a = obs(
        &s,
        "shop",
        "Raised the login timeout",
        "Changed timeout from 5 to 30 seconds",
        "change",
        1,
    );
    let _b = obs(
        &s,
        "shop",
        "Read the cart module",
        "Nothing about logins",
        "discovery",
        1,
    );
    let searcher = Searcher::new(s.store.db(), None);
    let r = searcher.search(&req("login timeout", "shop")).unwrap();
    assert_eq!(r.strategy, Some(Strategy::Keyword));
    assert_eq!(ids(&r), vec![a]);
    // Punctuation and FTS syntax are searched as text, never an error.
    let r = searcher
        .search(&req("\"timeout\" AND (NEAR* -x", "shop"))
        .unwrap();
    assert!(r.total() <= 2);
}

#[test]
fn any_word_fallback_for_questions() {
    let s = seed("shop");
    let a = obs(
        &s,
        "shop",
        "Raised the login timeout",
        "five to thirty seconds",
        "change",
        1,
    );
    let searcher = Searcher::new(s.store.db(), None);
    // Not every word is in one record: all-words finds nothing, any-word
    // (3+ words) finds the record.
    let r = searcher
        .search(&req("when did we change the login timeout value", "shop"))
        .unwrap();
    assert_eq!(ids(&r), vec![a]);
    // Two words stay a keyword query (all words required).
    let r = searcher.search(&req("login unicorn", "shop")).unwrap();
    assert!(r.observations.is_empty());
}

#[test]
fn keyword_search_matches_word_forms() {
    let s = seed("shop");
    let a = obs(
        &s,
        "shop",
        "Added the reinforcement migration",
        "The tests were failing on the old schema",
        "change",
        1,
    );
    let b = obs(&s, "shop", "Монгол хэлний тест", "Кирилл үсэг", "change", 1);
    let searcher = Searcher::new(s.store.db(), None);
    // Porter stemming (migration 4): other forms of English words match.
    for q in ["migrations", "failed test", "reinforcing"] {
        let r = searcher.search(&req(q, "shop")).unwrap();
        assert_eq!(ids(&r), vec![a], "{q}");
    }
    // Cyrillic words are indexed whole, as before.
    let r = searcher.search(&req("Монгол", "shop")).unwrap();
    assert_eq!(ids(&r), vec![b]);
}

#[test]
fn any_word_drops_common_words_by_their_stem() {
    let s = seed("shop");
    for n in 0..10 {
        obs(
            &s,
            "shop",
            &format!("Ran migrations {n}"),
            "schema",
            "change",
            1,
        );
    }
    let a = obs(
        &s,
        "shop",
        "Raised the login timeout",
        "thirty seconds",
        "change",
        1,
    );
    let searcher = Searcher::new(s.store.db(), None);
    // "migration" is in most rows (as the stem of "migrations"), so the
    // any-word fallback drops it and only the login record is left.
    let r = searcher
        .search(&req("migration login timeout unicorn", "shop"))
        .unwrap();
    assert_eq!(ids(&r), vec![a]);
}

#[test]
fn cjk_queries_match_substrings() {
    let s = seed("shop");
    let a = obs(&s, "shop", "修改了项目配置", "更新", "change", 1);
    let searcher = Searcher::new(s.store.db(), None);
    let r = searcher.search(&req("项目", "shop")).unwrap();
    assert_eq!(ids(&r), vec![a]);
}

/// The step's "done" check: a planted semantic match (no shared word with
/// the query) ranks above an unrelated record that has the keyword.
#[test]
fn hybrid_ranks_a_semantic_match_above_an_unrelated_keyword_match() {
    let s = seed("shop");
    let unrelated = obs(
        &s,
        "shop",
        "Bakery recipe database",
        "Sourdough rye croissants baguettes brioche focaccia pretzels bagels muffins scones \
         cookies tarts eclairs macarons waffles crepes; the oven timeout beeps twice",
        "discovery",
        1,
    );
    let semantic = obs(
        &s,
        "shop",
        "Postgres queries hit the deadline",
        "Slow joins under load",
        "bugfix",
        2, // older, so recency cannot be what puts it first
    );
    let _noise = obs(
        &s,
        "shop",
        "Renamed the cart module",
        "pure refactor",
        "refactor",
        1,
    );
    let fake = FakeEmbedder::with_synonyms(&[
        &["database", "postgres", "db"],
        &["timeout", "deadline", "slow"],
    ]);
    assert_eq!(backfill_all(&s.store.db(), &fake, 16).unwrap(), 3);

    // Keyword only: the semantic match shares no word and is not found.
    let kw = Searcher::new(s.store.db(), None)
        .search(&req("database timeout", "shop"))
        .unwrap();
    assert_eq!(ids(&kw), vec![unrelated]);

    let mut searcher = Searcher::new(s.store.db(), Some(&fake));
    searcher.options.min_similarity = 0.4;
    let r = searcher.search(&req("database timeout", "shop")).unwrap();
    assert_eq!(r.strategy, Some(Strategy::Hybrid));
    assert_eq!(ids(&r), vec![semantic, unrelated], "semantic match first");
}

#[test]
fn hybrid_keeps_records_found_by_both_legs_on_top() {
    let s = seed("shop");
    let both = obs(
        &s,
        "shop",
        "Login timeout raised",
        "auth deadline to 30s",
        "change",
        3,
    );
    let vec_only = obs(&s, "shop", "Signin deadline", "slow auth", "discovery", 1);
    let kw_only = obs(
        &s,
        "shop",
        "Login page colours",
        "timeout of the css build",
        "change",
        1,
    );
    let fake = FakeEmbedder::with_synonyms(&[
        &["login", "signin", "auth"],
        &["timeout", "deadline", "slow"],
    ]);
    backfill_all(&s.store.db(), &fake, 16).unwrap();
    let mut searcher = Searcher::new(s.store.db(), Some(&fake));
    searcher.options.min_similarity = 0.5;
    let r = searcher.search(&req("login timeout", "shop")).unwrap();
    let got = ids(&r);
    assert_eq!(got[0], both, "{got:?}");
    assert!(got.contains(&vec_only) && got.contains(&kw_only), "{got:?}");
}

#[test]
fn vector_hits_outside_the_recency_window_are_left_out() {
    let s = seed("shop");
    let old = obs(&s, "shop", "Postgres deadline", "x", "discovery", 200);
    let fake = FakeEmbedder::with_synonyms(&[&["database", "postgres"], &["timeout", "deadline"]]);
    backfill_all(&s.store.db(), &fake, 16).unwrap();
    let searcher = Searcher::new(s.store.db(), Some(&fake));
    let r = searcher.search(&req("database timeout", "shop")).unwrap();
    assert!(r.observations.is_empty());
    // A date filter replaces the window.
    let mut q = req("database timeout", "shop");
    q.filters.date_start = Some(now_ms() - 365 * 86_400_000);
    let r = searcher.search(&q).unwrap();
    assert_eq!(ids(&r), vec![old]);
}

#[test]
fn filters_type_concept_file_and_date() {
    let s = seed("shop");
    let a = obs_full(
        &s,
        "shop",
        "Fix login",
        "login bug",
        "bugfix",
        1,
        &["gotcha"],
        &["/w/shop/src/login.rs"],
    );
    let b = obs_full(
        &s,
        "shop",
        "Login docs",
        "login notes",
        "discovery",
        10,
        &["how-it-works"],
        &["/w/shop/README.md"],
    );
    let searcher = Searcher::new(s.store.db(), None);

    let mut q = req("login", "shop");
    q.filters.obs_types = vec!["bugfix".into()];
    assert_eq!(ids(&searcher.search(&q).unwrap()), vec![a]);

    let mut q = req("login", "shop");
    q.filters.concepts = vec!["how-it-works".into()];
    assert_eq!(ids(&searcher.search(&q).unwrap()), vec![b]);

    let mut q = req("login", "shop");
    q.filters.files = vec!["src\\login.rs".into()];
    assert_eq!(ids(&searcher.search(&q).unwrap()), vec![a]);

    let mut q = req("login", "shop");
    q.filters.date_end = Some(now_ms() - 5 * 86_400_000);
    assert_eq!(ids(&searcher.search(&q).unwrap()), vec![b]);

    // No query: filters alone, newest first.
    let q = SearchRequest::new(None, Filters::new(ProjectScope::one("shop")));
    let r = searcher.search(&q).unwrap();
    assert_eq!(r.strategy, Some(Strategy::FilterOnly));
    assert_eq!(ids(&r), vec![a, b]);
}

#[test]
fn scope_isolates_projects() {
    let s = seed("shop");
    obs(&s, "shop", "Login timeout", "x", "change", 1);
    let searcher = Searcher::new(s.store.db(), None);
    assert!(searcher
        .search(&req("login", "other"))
        .unwrap()
        .observations
        .is_empty());
    let empty = SearchRequest::new(
        Some("login".into()),
        Filters::new(ProjectScope::Projects {
            keys: vec![],
            include_merged: true,
        }),
    );
    assert_eq!(
        searcher.search(&empty).unwrap().total(),
        0,
        "empty scope sees nothing"
    );
}

#[test]
fn date_order_and_paging() {
    let s = seed("shop");
    let old = obs(&s, "shop", "Login one", "x", "change", 3);
    let mid = obs(&s, "shop", "Login two", "x", "change", 2);
    let new = obs(&s, "shop", "Login three", "x", "change", 1);
    let searcher = Searcher::new(s.store.db(), None);
    let mut q = req("login", "shop");
    q.order = OrderBy::DateAsc;
    assert_eq!(ids(&searcher.search(&q).unwrap()), vec![old, mid, new]);
    q.order = OrderBy::DateDesc;
    q.limit = 1;
    q.offset = 1;
    assert_eq!(ids(&searcher.search(&q).unwrap()), vec![mid]);
}

#[test]
fn summaries_and_prompts_are_searched_too() {
    let s = seed("shop");
    let db = s.store.db();
    let sum = db
        .insert_summary(&NewSummary {
            memory_session_id: s.session.clone(),
            project: "shop".into(),
            request: Some("Fix the checkout rounding".into()),
            ..Default::default()
        })
        .unwrap();
    let p = db
        .insert_prompt(&NewUserPrompt {
            session_id: s.session_id,
            prompt_number: 1,
            prompt_text: Some("why is checkout rounding wrong".into()),
            ..Default::default()
        })
        .unwrap();
    let searcher = Searcher::new(db, None);
    let r = searcher.search(&req("checkout rounding", "shop")).unwrap();
    assert_eq!(
        r.summaries.iter().map(|x| x.id).collect::<Vec<_>>(),
        vec![sum]
    );
    assert_eq!(r.prompts.iter().map(|x| x.id).collect::<Vec<_>>(), vec![p]);
    let mut q = req("checkout rounding", "shop");
    q.categories = Categories {
        observations: true,
        summaries: false,
        prompts: true,
    };
    assert!(searcher.search(&q).unwrap().summaries.is_empty());
}

#[test]
fn backfill_covers_every_kind_and_deleted_rows_lose_their_vectors() {
    let s = seed("shop");
    let a = obs(&s, "shop", "Login timeout", "x", "change", 1);
    s.store
        .db()
        .insert_summary(&NewSummary {
            memory_session_id: s.session.clone(),
            project: "shop".into(),
            request: Some("r".into()),
            ..Default::default()
        })
        .unwrap();
    let fake = FakeEmbedder::new();
    assert_eq!(backfill_all(&s.store.db(), &fake, 1).unwrap(), 2);
    assert_eq!(
        backfill_all(&s.store.db(), &fake, 1).unwrap(),
        0,
        "nothing left"
    );
    assert_eq!(s.store.db().count_missing_embeddings("fake-64").unwrap(), 0);
    s.store.db().delete_observation_report(a).unwrap();
    let n: i64 = s
        .store
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM embeddings WHERE doc_kind = 'observation'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn entity_boost_lifts_the_memory_that_names_the_same_file() {
    let s = seed("shop");
    // Ranks first on words alone: "ranking" three times, "engine rs" as
    // plain words, but it never names the file.
    let a = obs(
        &s,
        "shop",
        "Ranking ranking ranking",
        "Ranking notes: the engine rs numbers, ranking again.",
        "discovery",
        1,
    );
    let b = obs_full(
        &s,
        "shop",
        "Changed the ranking",
        "Edited engine.rs to sort hits.",
        "change",
        1,
        &[],
        &["crates/cmr-search/src/engine.rs"],
    );
    let mut searcher = Searcher::new(s.store.db(), None);
    searcher.options.entity_boost = 0.0;
    let r = searcher.search(&req("ranking engine.rs", "shop")).unwrap();
    assert_eq!(ids(&r), vec![a, b], "words alone");
    searcher.options.entity_boost = 0.5;
    let r = searcher.search(&req("ranking engine.rs", "shop")).unwrap();
    assert_eq!(ids(&r), vec![b, a], "with the boost");
    // Hybrid search reorders the same way.
    let fake = FakeEmbedder::default();
    backfill_all(&s.store.db(), &fake, 16).unwrap();
    let mut hybrid = Searcher::new(s.store.db(), Some(&fake));
    hybrid.options.min_similarity = 0.0;
    let r = hybrid.search(&req("ranking engine.rs", "shop")).unwrap();
    assert_eq!(r.strategy, Some(Strategy::Hybrid));
    assert_eq!(ids(&r)[0], b);
    // A date order is left alone.
    let mut by_date = req("ranking engine.rs", "shop");
    by_date.order = OrderBy::DateAsc;
    assert_eq!(ids(&searcher.search(&by_date).unwrap()), vec![a, b]);
}

#[test]
fn a_name_many_memories_share_lifts_each_less() {
    let s = seed("shop");
    let rare = obs(
        &s,
        "shop",
        "Fixed oauth_token_file",
        "Read it.",
        "bugfix",
        1,
    );
    let mut common = Vec::new();
    for i in 0..60 {
        common.push(obs(
            &s,
            "shop",
            &format!("Note {i}"),
            &format!("Ran it under Docker, step {i}."),
            "change",
            1,
        ));
    }
    let searcher = Searcher::new(s.store.db(), None);
    let all: std::collections::HashSet<i64> = common.iter().copied().chain([rare]).collect();
    let f = Filters::new(ProjectScope::one("shop"));
    let b = searcher
        .entity_boosts("oauth_token_file", &f, &all)
        .unwrap();
    let full = 0.5 / 61.0;
    assert!((b[&rare] - full).abs() < 1e-12);
    let b = searcher.entity_boosts("Docker", &f, &all).unwrap();
    // 60 memories: weight 1 / (1 + 0.001 * 59^2), about 0.22.
    let w = b[&common[0]] / full;
    assert!((w - 1.0 / (1.0 + 0.001 * 59.0 * 59.0)).abs() < 1e-9, "{w}");
    // Another project's memories are not counted or lifted.
    let other = Filters::new(ProjectScope::one("elsewhere"));
    assert!(searcher
        .entity_boosts("oauth_token_file", &other, &all)
        .unwrap()
        .is_empty());
}

/// Scores by a word in the text: gamma 3, beta 2, anything else 1.
struct ByWord;

impl cmr_search::rerank::Reranker for ByWord {
    fn model_id(&self) -> &str {
        "by-word"
    }
    fn score(&self, _query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        Ok(passages
            .iter()
            .map(|p| {
                if p.contains("gamma") {
                    3.0
                } else if p.contains("beta") {
                    2.0
                } else {
                    1.0
                }
            })
            .collect())
    }
}

struct Broken;

impl cmr_search::rerank::Reranker for Broken {
    fn model_id(&self) -> &str {
        "broken"
    }
    fn score(&self, _query: &str, _passages: &[&str]) -> Result<Vec<f32>, String> {
        Err("model failed".into())
    }
}

#[test]
fn the_reranker_reorders_the_best_candidates() {
    let s = seed("shop");
    let a = obs(&s, "shop", "Cache cache cache", "alpha", "change", 1);
    let b = obs(&s, "shop", "Cache cache", "beta", "change", 1);
    let c = obs(&s, "shop", "Cache", "gamma", "change", 1);
    let mut searcher = Searcher::new(s.store.db(), None);
    let r = searcher.search(&req("cache", "shop")).unwrap();
    assert_eq!(ids(&r), vec![a, b, c], "keyword order");
    assert!(!r.reranked);

    // Fused with the reranker's order (c, b, a): a and c tie, the higher
    // reranker score (c) wins, then a, then b.
    let by_word = ByWord;
    searcher.reranker = Some(&by_word);
    let r = searcher.search(&req("cache", "shop")).unwrap();
    assert_eq!(ids(&r), vec![c, a, b]);
    assert!(r.reranked);

    // A one-result page is still chosen from the reranked pool.
    let mut one = req("cache", "shop");
    one.limit = 1;
    assert_eq!(ids(&searcher.search(&one).unwrap()), vec![c]);

    // Only the best `rerank_candidates` move; the rest keep their places.
    searcher.options.rerank_candidates = 2;
    let r = searcher.search(&req("cache", "shop")).unwrap();
    assert_eq!(ids(&r), vec![b, a, c]);
    searcher.options.rerank_candidates = 20;

    // Date order is left alone.
    let mut by_date = req("cache", "shop");
    by_date.order = OrderBy::DateDesc;
    let r = searcher.search(&by_date).unwrap();
    assert!(!r.reranked);

    // A failing reranker keeps the order instead of failing the search.
    let broken = Broken;
    searcher.reranker = Some(&broken);
    assert_eq!(
        ids(&searcher.search(&req("cache", "shop")).unwrap()),
        vec![a, b, c]
    );
}
