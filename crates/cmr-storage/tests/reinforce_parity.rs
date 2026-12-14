//! cmr's ACT-R math against claude-mem's own.
//!
//! The fixture is written by `scripts/compare-reinforce/run.sh`: claude-mem
//! v17.2.0 (in a container with no network) stored 91 days of observations
//! with dedup on, re-confirming 20 durable facts through its real write path,
//! then scored every row with `blendedScore` and ranked the newest-first pool
//! with `rankByStrength`, for several alphas and counts, at a fixed "today".

use cmr_storage::reinforce::{blended_score, parse_dates, rank_by_strength, Rankable};
use serde_json::Value;

struct Row {
    title: String,
    created: i64,
    dates: Vec<String>,
}

impl Rankable for Row {
    fn created_at_epoch(&self) -> i64 {
        self.created
    }
    fn reinforcement_dates(&self) -> &[String] {
        &self.dates
    }
}

fn fixture() -> (Value, Vec<Row>) {
    let raw = include_str!("fixtures/reinforce-claude-mem.json");
    let v: Value = serde_json::from_str(raw).unwrap();
    let rows = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| Row {
            title: r["title"].as_str().unwrap().to_string(),
            created: r["created_at_epoch"].as_i64().unwrap(),
            dates: parse_dates(r["reinforcement_dates"].as_str()),
        })
        .collect();
    (v, rows)
}

#[test]
fn scores_match_claude_mem() {
    let (v, rows) = fixture();
    let today = v["today_ms"].as_i64().unwrap();
    let mut reinforced = 0;
    for (row, src) in rows.iter().zip(v["rows"].as_array().unwrap()) {
        if row.dates.len() > 1 {
            reinforced += 1;
        }
        for (alpha, want) in src["scores"].as_object().unwrap() {
            let a: f64 = alpha.parse().unwrap();
            let got = blended_score(row, today, a);
            let want = want.as_f64().unwrap();
            assert!(
                (got - want).abs() < 1e-12,
                "{} alpha {a}: cmr {got}, claude-mem {want}",
                row.title
            );
        }
    }
    assert!(reinforced >= 10, "the fixture has reinforced rows");
}

#[test]
fn ranking_matches_claude_mem() {
    let (v, _) = fixture();
    let today = v["today_ms"].as_i64().unwrap();
    for (key, want) in v["ranked"].as_object().unwrap() {
        let (a, c) = key
            .strip_prefix("alpha=")
            .and_then(|k| k.split_once(",count="))
            .unwrap();
        let (_, pool) = fixture();
        let got: Vec<String> =
            rank_by_strength(pool, c.parse().unwrap(), a.parse().unwrap(), today)
                .into_iter()
                .map(|r| r.title)
                .collect();
        let want: Vec<String> = want
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().to_string())
            .collect();
        assert_eq!(got, want, "{key}");
    }
}
