//! What a `NEAR` page holds and how its rows are scored, whichever read the
//! planner picks.
#![cfg(feature = "persistence")]

use std::collections::{HashMap, HashSet};

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, StorageMode};

fn database(metric: DistanceMetric, points: Vec<Point>) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("temporary database");
    let db = Database::open(dir.path()).expect("open");
    let dimension = points[0].vector.len();
    db.create_vector_collection_with_options("rows", dimension, metric, StorageMode::Full)
        .expect("create");
    db.get_vector_collection("rows")
        .expect("collection")
        .upsert(points)
        .expect("upsert");
    (dir, db)
}

/// The ids and score bits of `SELECT * FROM rows WHERE vector NEAR $q {tail}`.
fn page(db: &Database, q: &[f32], tail: &str) -> Vec<(u64, u32)> {
    let sql = format!("SELECT * FROM rows WHERE vector NEAR $q {tail}");
    let query = Parser::parse(&sql).expect("parse");
    let params = HashMap::from([("q".to_owned(), json!(q))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .into_iter()
        .map(|r| (r.point.id, r.score.to_bits()))
        .collect()
}

/// 128 rows the graph of `metric` gives one score for the query `[1, 0]`,
/// and whose stored vectors give 128.
fn tied(metric: DistanceMetric) -> Vec<Point> {
    (1..=128_u16)
        .map(|id| {
            let step = f32::from(id);
            let vector = if metric == DistanceMetric::Cosine {
                vec![1e-10 * step, 1.0]
            } else {
                vec![1e-12 * step, 0.0]
            };
            Point::new(u64::from(id), vector, None)
        })
        .collect()
}

/// The graph ties every row of the fixture, so the cut of a page of 70
/// falls inside the tie: the page holds the 70 best rows by stored score,
/// as the ordered scan of the same statement ranks them, and not the 70 the
/// walk met first. The walk covers the index before it stops reading
/// deeper, so the page is exact.
#[test]
fn a_page_cut_among_rows_the_graph_ties_holds_the_best_by_stored_score() {
    let q = [1.0, 0.0];
    for metric in [DistanceMetric::Cosine, DistanceMetric::Jaccard] {
        let (_dir, db) = database(metric, tied(metric));
        let whole = page(&db, &q, "ORDER BY similarity() DESC, id ASC LIMIT 128");
        let scores: HashSet<u32> = whole.iter().map(|&(_, score)| score).collect();
        assert_eq!(
            scores.len(),
            128,
            "{metric:?}: the stored vectors tell the rows apart"
        );
        for with in [
            "",
            " WITH (mode = 'fast')",
            " WITH (mode = 'accurate')",
            " WITH (mode = 'adaptive:32:512')",
            " WITH (ef_search = 64)",
        ] {
            let bare = page(
                &db,
                &q,
                &format!("ORDER BY similarity() DESC LIMIT 70{with}"),
            );
            assert_eq!(bare, whole[..70], "{metric:?} LIMIT 70{with}");
        }
    }
}

const ROWS: u64 = 300;

/// A row of pseudo-random coordinates: no two rows tie.
fn spread(id: u64) -> Vec<f32> {
    (0..8_u64)
        .map(|axis| {
            let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("below 1000")) / 1_000.0 + 0.001
        })
        .collect()
}

/// `ROWS` rows: `wide` matches them all and has no index, `half` one in two,
/// `rank` one alone, both indexed.
fn filterable(metric: DistanceMetric) -> (TempDir, Database) {
    let points = (1..=ROWS)
        .map(|id| {
            let payload = json!({ "wide": 1, "half": id % 2, "rank": id });
            Point::new(id, spread(id), Some(payload))
        })
        .collect();
    let (dir, db) = database(metric, points);
    let rows = db.get_vector_collection("rows").expect("collection");
    rows.create_index("half").expect("index half");
    rows.create_index("rank").expect("index rank");
    (dir, db)
}

/// `rerank` chooses the score of a filtered `NEAR` as of an unfiltered one:
/// the graph's under `rerank=false`, the stored vector's under
/// `rerank=true` — whether the filter is judged after the search, restricts
/// the graph walk through its index, or is scanned row by row.
#[test]
fn a_filtered_near_honours_its_rerank_option() {
    let (_dir, db) = filterable(DistanceMetric::Cosine);
    let q = spread(1_000);
    let every = format!("ORDER BY similarity() DESC LIMIT {ROWS}");
    let scores = |rerank: bool| -> HashMap<u64, u32> {
        page(&db, &q, &format!("{every} WITH (rerank={rerank})"))
            .into_iter()
            .collect()
    };
    let (graph, stored) = (scores(false), scores(true));
    assert_eq!(graph.len(), 300);
    assert_ne!(
        graph, stored,
        "the graph rounds what the stored vectors score"
    );
    for filter in ["wide = 1", "half = 0", "rank = 7"] {
        for key in ["similarity() DESC", "similarity() DESC, id ASC"] {
            for (rerank, expected) in [(false, &graph), (true, &stored)] {
                let tail = format!("AND {filter} ORDER BY {key} LIMIT 20 WITH (rerank={rerank})");
                let rows = page(&db, &q, &tail);
                assert!(!rows.is_empty(), "{tail}");
                for (id, score) in rows {
                    assert_eq!(expected[&id], score, "row {id}: {tail}");
                }
            }
        }
    }
}

/// Under Euclidean, `DotProduct` and Hamming the graph's score is the stored
/// vector's: a row carries one score whatever the depth and the sort key,
/// as under the rounded metrics.
#[test]
fn a_row_of_an_unrounded_metric_carries_the_same_score_at_every_limit() {
    let q = spread(1_000);
    for metric in [
        DistanceMetric::Euclidean,
        DistanceMetric::DotProduct,
        DistanceMetric::Hamming,
    ] {
        let (_dir, db) = filterable(metric);
        let whole: HashMap<u64, u32> =
            page(&db, &q, "ORDER BY similarity() DESC, id ASC LIMIT 300")
                .into_iter()
                .collect();
        assert_eq!(whole.len(), 300, "{metric:?}");
        for limit in [5, 100, 200, 300] {
            let bare = page(
                &db,
                &q,
                &format!("ORDER BY similarity() DESC LIMIT {limit}"),
            );
            assert_eq!(bare.len(), limit, "{metric:?} LIMIT {limit}");
            for (id, score) in bare {
                assert_eq!(whole[&id], score, "{metric:?} LIMIT {limit}: row {id}");
            }
        }
    }
}

/// `OFFSET` under the bare key cuts a window out of the page the same
/// statement returns without it.
#[test]
fn an_offset_page_under_a_bare_key_is_a_window_of_the_whole_page() {
    let (_dir, db) = filterable(DistanceMetric::Cosine);
    let q = spread(1_000);
    let whole = page(&db, &q, "ORDER BY similarity() DESC, id ASC LIMIT 300");
    assert_eq!(whole.len(), 300);
    for (limit, offset) in [(10, 0), (10, 25), (50, 100), (120, 170), (20, 280)] {
        let tail = format!("ORDER BY similarity() DESC LIMIT {limit} OFFSET {offset}");
        assert_eq!(
            page(&db, &q, &tail),
            whole[offset..offset + limit],
            "{tail}"
        );
    }
}

/// A `LIMIT` above the number of rows returns every row, each with its
/// stored vector's score.
#[test]
fn a_limit_above_the_index_returns_every_row() {
    let (_dir, db) = filterable(DistanceMetric::Cosine);
    let q = spread(1_000);
    let whole = page(&db, &q, "ORDER BY similarity() DESC, id ASC LIMIT 300");
    for limit in [301, 600, 1_000] {
        let tail = format!("ORDER BY similarity() DESC LIMIT {limit}");
        assert_eq!(page(&db, &q, &tail), whole, "{tail}");
    }
}

/// `rerank=true` returns the stored vectors' scores at every depth and
/// under both keys: the scores of the statement without the option.
#[test]
fn a_forced_rerank_returns_stored_scores_at_every_limit_and_key() {
    let (_dir, db) = filterable(DistanceMetric::Cosine);
    let q = spread(1_000);
    let whole: HashMap<u64, u32> = page(&db, &q, "ORDER BY similarity() DESC, id ASC LIMIT 300")
        .into_iter()
        .collect();
    for key in ["similarity() DESC", "similarity() DESC, id ASC"] {
        for limit in [5, 100, 200, 300] {
            let tail = format!("ORDER BY {key} LIMIT {limit} WITH (rerank=true)");
            let rows = page(&db, &q, &tail);
            assert_eq!(rows.len(), limit, "{tail}");
            for (id, score) in rows {
                assert_eq!(whole[&id], score, "row {id}: {tail}");
            }
        }
    }
}

/// Rows whose stored vectors are the same have the same stored score: a cut
/// among them is read through and broken by ascending id, as the ordered
/// scan breaks it.
#[test]
fn a_cut_among_rows_the_stored_score_ties_is_broken_by_id() {
    let points = (1..=200_u64)
        .map(|id| Point::new(id, spread(id % 4), None))
        .collect();
    let (_dir, db) = database(DistanceMetric::Cosine, points);
    let q = spread(1_000);
    let whole = page(&db, &q, "ORDER BY similarity() DESC, id ASC LIMIT 200");
    let scores: HashSet<u32> = whole.iter().map(|&(_, score)| score).collect();
    assert_eq!(scores.len(), 4, "four vectors, four scores");
    for limit in [1, 10, 75, 120] {
        let tail = format!("ORDER BY similarity() DESC LIMIT {limit}");
        assert_eq!(page(&db, &q, &tail), whole[..limit], "{tail}");
    }
}

/// A quantized storage mode keeps the vector the index scores a row on: a
/// row carries the score it has in a collection that stores it in full, at
/// a short page and at a deep one. (The fixture is below the size at which
/// a quantized graph walk engages; the engaged walk is pinned on the graph
/// itself.)
#[test]
fn a_storage_mode_scores_a_row_as_full_storage_does() {
    let q = spread(1_000);
    let rows = || {
        (1..=ROWS)
            .map(|id| Point::new(id, spread(id), None))
            .collect()
    };
    let (_dir, full) = database(DistanceMetric::Cosine, rows());
    let reference: HashMap<u64, u32> =
        page(&full, &q, "ORDER BY similarity() DESC, id ASC LIMIT 300")
            .into_iter()
            .collect();
    for mode in [StorageMode::SQ8, StorageMode::Binary, StorageMode::RaBitQ] {
        let dir = tempfile::tempdir().expect("temporary database");
        let db = Database::open(dir.path()).expect("open");
        db.create_vector_collection_with_options("rows", 8, DistanceMetric::Cosine, mode)
            .expect("create");
        db.get_vector_collection("rows")
            .expect("collection")
            .upsert(rows())
            .expect("upsert");
        for limit in [5, 200] {
            let tail = format!("ORDER BY similarity() DESC LIMIT {limit}");
            let got = page(&db, &q, &tail);
            assert_eq!(got.len(), limit, "{mode:?} {tail}");
            for (id, score) in got {
                assert_eq!(reference[&id], score, "{mode:?} row {id}: {tail}");
            }
        }
    }
}
