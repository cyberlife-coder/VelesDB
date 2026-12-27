#![cfg(all(test, feature = "persistence"))]
//! EXPLAIN ANALYZE reports the filter strategy the executor *actually ran*.
//!
//! The value is recorded at the dispatch site itself (lot 3.2a), so these
//! tests pin the ground truth against corpora whose selectivities are exact
//! by construction:
//!
//! - `<= 1%`, with quality overrides or not → exact brute-force scan
//!   (`PreFilterExact`);
//! - mid selectivity → bitmap-constrained HNSW (`PreFilter`);
//! - `> 80%` with quality overrides → `PostFilter`;
//! - `> 80%` WITHOUT overrides → still `PreFilter`: the no-override path
//!   walks within the bitmap even there — precisely the plan/execution
//!   divergence this field exists to surface;
//! - a filter no index answers that leaves every index answer short of the
//!   `LIMIT` → the filter-first exact scan (`FilterFirstExact`);
//! - a collection the cost model scans rather than searches (six points)
//!   → the same filter-first exact scan, reported at that size too;
//! - no filtered vector search ran → nothing: a NEAR without a filter, an
//!   ordered scan, MATCH and compound queries.

#![allow(clippy::cast_precision_loss)]

use serde_json::json;
use std::collections::HashMap;
use tempfile::TempDir;
use velesdb_core::velesql::{FilterStrategy, Parser};
use velesdb_core::{Database, DistanceMetric, Point};

const N: u64 = 1_000;
const DIM: usize = 16;

/// Builds a database with one collection: three indexed tag fields whose
/// `"y"` population is an id prefix (exact selectivities 1%, 10%, 90%).
fn setup() -> (Database, TempDir) {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open database");
    db.create_collection("docs", DIM, DistanceMetric::Cosine)
        .expect("create collection");
    let collection = db.get_vector_collection("docs").expect("get collection");

    for field in ["b_rare", "b_mid", "b_wide"] {
        collection.create_index(field).expect("create index");
    }

    let points: Vec<Point> = (0..N)
        .map(|id| {
            let payload = json!({
                "b_rare": if id < N / 100 { "y" } else { "n" },  // 1%
                "b_mid": if id < N / 10 { "y" } else { "n" },    // 10%
                "b_wide": if id < N * 9 / 10 { "y" } else { "n" }, // 90%
                "u_two": if id < 2 { "y" } else { "n" },          // 2 rows, unindexed
            });
            let mut vector: Vec<f32> = (0..DIM)
                .map(|d| ((id as f32) * 0.13 + (d as f32) * 0.07).cos())
                .collect();
            let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
            for x in &mut vector {
                *x /= norm;
            }
            Point::new(id, vector, Some(payload))
        })
        .collect();
    collection.upsert(points).expect("upsert");
    (db, dir)
}

fn query_params() -> HashMap<String, serde_json::Value> {
    let v: Vec<f32> = (0..DIM).map(|d| (d as f32 * 0.1).sin()).collect();
    let mut params = HashMap::new();
    params.insert("v".to_string(), json!(v));
    params
}

/// Runs EXPLAIN ANALYZE through the Database facade and returns the
/// executed strategy the response carries.
fn analyzed_strategy(db: &Database, sql: &str) -> Option<FilterStrategy> {
    let query = Parser::parse(sql).expect("parse");
    let output = db
        .explain_analyze_query(&query, &query_params())
        .expect("explain analyze");
    let stats = output.actual_stats.expect("ANALYZE carries actual stats");
    stats.executed_filter_strategy
}

#[test]
fn reports_exact_scan_for_rare_band_whatever_the_options() {
    let (db, _dir) = setup();
    for options in ["", " WITH (mode='balanced')", " WITH (ef_search=64)"] {
        let strategy = analyzed_strategy(
            &db,
            &format!("SELECT * FROM docs WHERE vector NEAR $v AND b_rare = 'y' LIMIT 5{options}"),
        );
        assert_eq!(strategy, Some(FilterStrategy::PreFilterExact), "{options}");
    }
}

/// A filter no index answers, passing 2 of 1 000 rows, leaves every index
/// answer short of `LIMIT 5`: the read falls back to the filter-first scan
/// of the rows the filter passes, returns both, and EXPLAIN ANALYZE says
/// which path ran, with and without quality overrides.
#[test]
fn reports_the_filter_first_scan_a_short_filtered_read_falls_back_to() {
    let (db, _dir) = setup();
    for with in ["", " WITH (mode='balanced')"] {
        let sql = format!("SELECT * FROM docs WHERE vector NEAR $v AND u_two = 'y' LIMIT 5{with}");
        let query = Parser::parse(&sql).expect("parse");
        let output = db
            .explain_analyze_query(&query, &query_params())
            .expect("explain analyze");
        let stats = output.actual_stats.expect("ANALYZE carries actual stats");
        assert_eq!(stats.actual_rows, 2, "{sql}");
        assert_eq!(
            stats.executed_filter_strategy,
            Some(FilterStrategy::FilterFirstExact),
            "{sql}"
        );
    }
}

#[test]
fn reports_bitmap_prefilter_for_mid_band_with_overrides() {
    let (db, _dir) = setup();
    let strategy = analyzed_strategy(
        &db,
        "SELECT * FROM docs WHERE vector NEAR $v AND b_mid = 'y' LIMIT 5 WITH (mode='balanced')",
    );
    assert_eq!(strategy, Some(FilterStrategy::PreFilter));
}

#[test]
fn reports_post_filter_for_wide_band_with_overrides() {
    let (db, _dir) = setup();
    let strategy = analyzed_strategy(
        &db,
        "SELECT * FROM docs WHERE vector NEAR $v AND b_wide = 'y' LIMIT 5 WITH (mode='balanced')",
    );
    assert_eq!(strategy, Some(FilterStrategy::PostFilter));
}

#[test]
fn scoring_an_ordered_scan_reports_only_a_filter_dispatch_that_ran() {
    let (db, _dir) = setup();
    let near = "SELECT * FROM docs WHERE vector NEAR $v AND b_wide = 'y'";
    let hint = "LIMIT 5 WITH (mode='balanced')";
    assert_eq!(
        analyzed_strategy(&db, &format!("{near} {hint}")),
        Some(FilterStrategy::PostFilter)
    );
    for key in ["similarity()", "similarity(vector, $v)"] {
        let sorted = format!("{near} ORDER BY {key} ASC {hint}");
        assert_eq!(analyzed_strategy(&db, &sorted), None, "{sorted}");
    }
}

/// The divergence this field exists to surface: without quality overrides
/// the executor walks within the bitmap even at 90% selectivity, where the
/// override path post-filters.
#[test]
fn no_override_path_runs_bitmap_even_on_wide_band() {
    let (db, _dir) = setup();
    let strategy = analyzed_strategy(
        &db,
        "SELECT * FROM docs WHERE vector NEAR $v AND b_wide = 'y' LIMIT 5",
    );
    assert_eq!(strategy, Some(FilterStrategy::PreFilter));
}

#[test]
fn pure_near_reports_nothing() {
    let (db, _dir) = setup();
    let strategy = analyzed_strategy(&db, "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5");
    assert_eq!(strategy, None, "no filter → no pre/post-filter notion");
}

#[test]
fn compound_query_reports_nothing() {
    let (db, _dir) = setup();
    let strategy = analyzed_strategy(
        &db,
        "SELECT * FROM docs WHERE vector NEAR $v AND b_mid = 'y' LIMIT 5 \
         UNION SELECT * FROM docs WHERE vector NEAR $v AND b_rare = 'y' LIMIT 5",
    );
    assert_eq!(
        strategy, None,
        "several selects → a single strategy would be ambiguous"
    );
}

/// Stats persisted by older versions (no such field) must load unchanged,
/// and a `None` strategy must not appear in the serialized JSON.
#[test]
fn actual_stats_serde_is_backward_compatible() {
    let legacy =
        r#"{"actual_rows":3,"actual_time_ms":1.5,"loops":1,"nodes_visited":0,"edges_traversed":0}"#;
    let stats: velesdb_core::velesql::ActualStats =
        serde_json::from_str(legacy).expect("legacy JSON must deserialize");
    assert_eq!(stats.executed_filter_strategy, None);

    let round = serde_json::to_string(&stats).expect("serialize");
    assert!(
        !round.contains("executed_filter_strategy"),
        "None must stay absent from the wire"
    );
}

/// Six points, `x = id`, no index: the cost-based planner answers a NEAR
/// with a filter by scanning the rows the filter passes and scoring only
/// those (`ExecutionStrategy::GraphFirst`) — the filter-first exact scan,
/// reported as such at this size as at any other.
#[test]
fn a_tiny_collection_reports_the_filter_first_scan_it_ran() {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open database");
    db.create_collection("tiny", 4, DistanceMetric::Cosine)
        .expect("create collection");
    let collection = db.get_vector_collection("tiny").expect("get collection");
    collection
        .upsert((1..=6_u8).map(|id| {
            let vector = vec![1.0, f32::from(id) * 0.1, 0.0, 0.0];
            Point::new(u64::from(id), vector, Some(json!({ "x": id })))
        }))
        .expect("upsert");
    let mut params = HashMap::new();
    params.insert("v".to_string(), json!([1.0, 0.1, 0.0, 0.0]));
    let analyze = |sql: &str| {
        let query = Parser::parse(sql).expect("parse");
        let output = db
            .explain_analyze_query(&query, &params)
            .expect("explain analyze");
        output.actual_stats.expect("ANALYZE carries actual stats")
    };

    let filtered = analyze("SELECT * FROM tiny WHERE vector NEAR $v AND x > 4 LIMIT 5");
    assert_eq!(filtered.actual_rows, 2);
    assert_eq!(
        filtered.executed_filter_strategy,
        Some(FilterStrategy::FilterFirstExact)
    );
    let pure = analyze("SELECT * FROM tiny WHERE vector NEAR $v LIMIT 5");
    assert_eq!(pure.executed_filter_strategy, None, "no filter ran");
}
