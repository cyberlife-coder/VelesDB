//! A `NEAR` row carries the score of its stored vector at every depth, and
//! `similarity()` scores that same stored form; under Cosine it orders rows
//! differently from their original vectors.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, StorageMode};

fn collection(
    metric: DistanceMetric,
    mode: StorageMode,
    points: Vec<Point>,
) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("temporary database");
    let db = Database::open(dir.path()).expect("open");
    db.create_vector_collection_with_options("rows", points[0].vector.len(), metric, mode)
        .expect("create");
    db.get_vector_collection("rows")
        .expect("collection")
        .upsert(points)
        .expect("upsert");
    (dir, db)
}

fn run(db: &Database, q: &[f32], tail: &str) -> Vec<(u64, u32)> {
    let sql = format!("SELECT * FROM rows WHERE {tail}");
    let query = Parser::parse(&sql).expect("parse");
    let params = HashMap::from([("q".to_owned(), json!(q))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .into_iter()
        .map(|r| (r.point.id, r.score.to_bits()))
        .collect()
}

fn cosine_points() -> Vec<Point> {
    let vectors = [
        [0.09995, 0.20015, 0.29989],
        [0.09997, 0.20005, 0.29986],
        [0.09987, 0.20011, 0.30002],
    ];
    (1..)
        .zip(vectors)
        .map(|(id, v)| Point::new(id, v.to_vec(), None))
        .collect()
}

#[test]
fn a_secondary_key_keeps_the_full_cosine_scores_on_short_pages() {
    let q = [0.6, 0.1, 1.1, 0.6];
    let points = (1..=128)
        .map(|id| {
            let v = match id {
                1 => [1.1, 0.1, 1.1, 0.6],
                2 => [0.6, 0.1, 1.1, 1.1],
                _ => [0.0, 0.0, 0.0, 1.0],
            };
            Point::new(id, v.to_vec(), Some(json!({ "price": id })))
        })
        .collect();
    let (_dir, db) = collection(DistanceMetric::Cosine, StorageMode::Full, points);
    let ordered = "vector NEAR $q ORDER BY similarity() DESC, price ASC";
    let full = run(&db, &q, &format!("{ordered} LIMIT 128"));
    assert_eq!(full.len(), 128);
    assert_eq!(run(&db, &q, &format!("{ordered} LIMIT 2")), full[..2]);
    for offset in 0..2 {
        let sql = format!("{ordered} LIMIT 1 OFFSET {offset}");
        assert_eq!(run(&db, &q, &sql), full[offset..=offset]);
    }
}

/// `similarity(vector, $q)` scores a row's stored form, the score a `NEAR`
/// gives it: in the `NEAR` window and in the threshold window it ranks the
/// rows with the `NEAR` bits, not by their original-vector cosines, which
/// order these near-ties differently.
#[test]
fn similarity_ranks_the_stored_form_in_the_near_window_and_the_threshold_window() {
    let q = [0.1, 0.2, 0.3];
    let points = cosine_points();
    let mut original: Vec<_> = points
        .iter()
        .map(|p| {
            (
                p.id,
                DistanceMetric::Cosine.calculate(&p.vector, &q).to_bits(),
            )
        })
        .collect();
    original.sort_by(|(a, x), (b, y)| y.cmp(x).then(a.cmp(b)));
    let (_dir, db) = collection(DistanceMetric::Cosine, StorageMode::Full, points);
    let native = run(&db, &q, "vector NEAR $q ORDER BY similarity() DESC LIMIT 3");
    assert_ne!(native, original, "the fixture separates the two forms");
    for pred in ["vector NEAR $q", "similarity(vector, $q) > 0.5"] {
        let key = "similarity(vector, $q) DESC";
        assert_eq!(
            run(&db, &q, &format!("{pred} ORDER BY {key} LIMIT 3")),
            native
        );
        assert_eq!(
            run(&db, &q, &format!("{pred} ORDER BY {key} LIMIT 1")),
            native[..1]
        );
    }
    assert_eq!(
        run(
            &db,
            &q,
            "similarity(vector, $q) > 0.5 ORDER BY similarity() DESC LIMIT 1"
        ),
        native[..1]
    );
    assert_eq!(
        run(
            &db,
            &q,
            "vector NEAR $q ORDER BY similarity() DESC, id ASC LIMIT 3"
        ),
        native
    );
    let mut by_id = native;
    by_id.sort_unstable();
    assert_eq!(
        run(&db, &q, "vector NEAR $q ORDER BY id ASC LIMIT 3"),
        by_id
    );
}

#[test]
fn cosine_search_modes_keep_their_native_score_through_secondary_keys() {
    let q = [0.1, 0.2, 0.3];
    for (mode, codec) in [
        (StorageMode::Full, None),
        (StorageMode::SQ8, Some("sq8")),
        (StorageMode::RaBitQ, Some("rabitq")),
    ] {
        let (_dir, db) = collection(DistanceMetric::Cosine, mode, cosine_points());
        if let Some(codec) = codec {
            let sql = format!("TRAIN QUANTIZER ON rows WITH (m=1, k=2, type={codec})");
            let trained = db
                .execute_query(&Parser::parse(&sql).expect("train"), &HashMap::new())
                .expect("train codec");
            assert_eq!(
                trained[0].point.payload.as_ref().expect("training result")["type"],
                codec
            );
        }
        check_cosine_modes(&db, &q);
    }
}

fn check_cosine_modes(db: &Database, q: &[f32]) {
    for hint in [
        "mode='balanced'",
        "mode='perfect'",
        "mode='accurate'",
        "ef_search=64",
        "rerank=true",
        "rerank=false",
    ] {
        let sql = |order: &str, n: usize| {
            format!("vector NEAR $q ORDER BY {order} LIMIT {n} WITH ({hint})")
        };
        let native = run(db, q, &sql("similarity() DESC", 3));
        assert_eq!(native.len(), 3);
        let mut reversed_ties = native.clone();
        reversed_ties.sort_by(|(a, x), (b, y)| y.cmp(x).then(b.cmp(a)));
        assert_eq!(
            run(db, q, &sql("similarity() DESC, id DESC", 2)),
            reversed_ties[..2],
            "{hint}"
        );
        let mut by_id = native;
        by_id.sort_unstable();
        assert_eq!(run(db, q, &sql("id ASC", 3)), by_id, "{hint}");
    }
}

/// A row of pseudo-random coordinates: no two rows tie under Cosine.
fn spread(id: u64) -> Vec<f32> {
    (0..8_u64)
        .map(|axis| {
            let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("below 1000")) / 1_000.0 + 0.001
        })
        .collect()
}

/// The score of a row does not depend on how deep the page reads: a short
/// page, a page past half the index, the whole index and the compound key's
/// ordered scan all return the score of the row's stored vector.
#[test]
fn a_near_row_keeps_its_score_at_every_limit() {
    let q = spread(1_000);
    let points = (1..=300)
        .map(|id| Point::new(id, spread(id), None))
        .collect();
    let (_dir, db) = collection(DistanceMetric::Cosine, StorageMode::Full, points);
    let near = "vector NEAR $q ORDER BY similarity() DESC";
    let full = run(&db, &q, &format!("{near}, id ASC LIMIT 300"));
    assert_eq!(full.len(), 300);
    for limit in [5, 100, 200, 300] {
        assert_eq!(
            run(&db, &q, &format!("{near} LIMIT {limit}")),
            full[..limit],
            "LIMIT {limit}"
        );
        for hint in ["mode='fast'", "mode='accurate'", "ef_search=64"] {
            let page = run(&db, &q, &format!("{near} LIMIT {limit} WITH ({hint})"));
            let scores: HashMap<u64, u32> = full.iter().copied().collect();
            assert_eq!(page.len(), limit, "LIMIT {limit} {hint}");
            for (id, score) in page {
                assert_eq!(scores[&id], score, "row {id} LIMIT {limit} {hint}");
            }
        }
    }
}

/// Jaccard's graph ties every row of this collection at zero, and two of
/// them have a stored vector the query tells apart: the page holds those,
/// at any depth and under any key.
#[test]
fn a_jaccard_graph_tie_is_split_by_the_stored_vectors() {
    let q = [1.0, 0.0];
    let points = (1..=128)
        .map(|id| {
            let v = match id {
                2 => 1e-8,
                128 => 4e-9,
                _ => 0.0,
            };
            Point::new(id, vec![v, 0.0], None)
        })
        .collect();
    let (_dir, db) = collection(DistanceMetric::Jaccard, StorageMode::Full, points);
    let near = "vector NEAR $q ORDER BY";
    let stored = [(2, 1e-8_f32.to_bits()), (128, 4e-9_f32.to_bits()), (1, 0)];
    for key in [
        "similarity() DESC",
        "similarity() DESC, id ASC",
        "similarity(vector, $q) DESC",
    ] {
        assert_eq!(
            run(&db, &q, &format!("{near} {key} LIMIT 3")),
            stored,
            "{key}"
        );
    }
    assert_eq!(
        run(&db, &q, &format!("{near} similarity() DESC LIMIT 70"))[..3],
        stored
    );
    assert_eq!(
        run(&db, &q, &format!("{near} id ASC LIMIT 3")),
        [(1, 0), (2, 1e-8_f32.to_bits()), (3, 0)]
    );
    for key in ["similarity() DESC", "similarity(vector, $q) DESC"] {
        let threshold = format!("similarity(vector, $q) > 0.000000005 ORDER BY {key} LIMIT 1");
        assert_eq!(run(&db, &q, &threshold), stored[..1]);
        let threshold = format!("similarity(vector, $q) > 0.000000003 ORDER BY {key} LIMIT 2");
        assert_eq!(run(&db, &q, &threshold), stored[..2]);
    }
}
