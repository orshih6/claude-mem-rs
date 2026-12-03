//! Checks the real model, when one has already been fetched. Ignored by
//! default and never downloads: run it with
//! `CMR_TEST_MODEL_DIR=<data>/models/all-MiniLM-L6-v2 cargo test -p cmr-search --test onnx_model -- --ignored`.

#![cfg(feature = "onnx")]

use cmr_search::embed::cosine;
use cmr_search::models::MINILM_L6_V2;
use cmr_search::onnx::OnnxEmbedder;
use cmr_search::Embedder;

#[test]
#[ignore = "needs a fetched model in CMR_TEST_MODEL_DIR"]
fn minilm_ranks_paraphrases_above_unrelated_text() {
    let Ok(dir) = std::env::var("CMR_TEST_MODEL_DIR") else {
        eprintln!("CMR_TEST_MODEL_DIR not set; skipping");
        return;
    };
    let t0 = std::time::Instant::now();
    let e = OnnxEmbedder::load(std::path::Path::new(&dir), &MINILM_L6_V2).unwrap();
    eprintln!("load: {:?}", t0.elapsed());
    let t1 = std::time::Instant::now();
    let v = e
        .embed(&[
            "A man is eating food.",
            "A man is eating a piece of bread.",
            "The girl is carrying a baby.",
            "Postgres ran out of connections under load",
            "database connection pool exhausted",
        ])
        .unwrap();
    eprintln!("embed 5: {:?}", t1.elapsed());
    assert_eq!(v[0].len(), 384);
    let n: f32 = v[0].iter().map(|x| x * x).sum();
    assert!((n - 1.0).abs() < 1e-3);
    let food = cosine(&v[0], &v[1]);
    let other = cosine(&v[0], &v[2]);
    let db = cosine(&v[3], &v[4]);
    let cross = cosine(&v[0], &v[4]);
    eprintln!("food {food:.3} other {other:.3} db {db:.3} cross {cross:.3}");
    assert!(food > 0.6, "{food}");
    assert!(other < 0.3, "{other}");
    assert!(db > 0.4, "{db}");
    assert!(cross < 0.25, "{cross}");
}
