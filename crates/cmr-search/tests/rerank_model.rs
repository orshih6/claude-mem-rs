//! Runs the real reranker when `CMR_RERANK_MODEL_DIR` points at a fetched
//! copy. Ignored by default: tests never download model weights.

#![cfg(feature = "onnx")]

use cmr_search::models::RERANK_MINILM_L6_V2;
use cmr_search::onnx::OnnxReranker;
use cmr_search::rerank::Reranker;

#[test]
#[ignore]
fn matches_the_model_card_example() {
    let Ok(dir) = std::env::var("CMR_RERANK_MODEL_DIR") else {
        return;
    };
    let r = OnnxReranker::load(std::path::Path::new(&dir), &RERANK_MINILM_L6_V2).unwrap();
    let s = r
        .score(
            "How many people live in Berlin?",
            &[
                "Berlin had a population of 3,520,031 registered inhabitants in an area of 891.82 square kilometers.",
                "Berlin is well known for its museums.",
            ],
        )
        .unwrap();
    eprintln!("scores {s:?}");
    // The model card's example: [8.607138, -4.320078].
    assert!((s[0] - 8.607).abs() < 0.05, "{s:?}");
    assert!((s[1] + 4.320).abs() < 0.05, "{s:?}");
    let long = "Fixed the worker queue stall caused by a panic in prompts.rs when slicing text. "
        .repeat(12);
    let passages: Vec<&str> = (0..30).map(|_| long.as_str()).collect();
    let t = std::time::Instant::now();
    r.score("why did the queue stall", &passages).unwrap();
    eprintln!("30 passages of 256 pieces: {:?}", t.elapsed());
}
