//! A point's sparse vector is what its last upsert said, and nothing else.
//!
//! Upsert replaces the dense vector and the payload; the sparse index kept
//! every term the point ever had instead, so a re-upserted document still
//! matched on words it no longer contains. Non-finite weights reached the
//! index too (only the REST request parser refused them), and a NaN weight
//! poisons every score it touches.

#![cfg(feature = "persistence")]

use std::collections::BTreeMap;

use tempfile::TempDir;
use velesdb_core::fusion::FusionStrategy;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::{Database, DistanceMetric, Point, SearchResult, VectorCollection};

fn docs() -> (TempDir, Database, VectorCollection) {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    (dir, db, docs)
}

fn sparse_point(id: u64, terms: &[(u32, f32)]) -> Point {
    let mut map = BTreeMap::new();
    map.insert(String::new(), SparseVector::new(terms.to_vec()));
    Point::with_sparse(id, vec![1.0, 0.0], None, Some(map))
}

fn ids_matching(docs: &VectorCollection, term: u32) -> Vec<u64> {
    docs.sparse_search(&SparseVector::new(vec![(term, 1.0)]), 10, "")
        .expect("test: sparse search")
        .into_iter()
        .map(|r| r.point.id)
        .collect()
}

#[test]
fn a_re_upserted_point_stops_matching_the_terms_it_dropped() {
    let (_dir, _db, docs) = docs();
    docs.upsert(vec![sparse_point(1, &[(7, 1.0)])])
        .expect("test: first upsert");
    docs.upsert(vec![sparse_point(1, &[(9, 1.0)])])
        .expect("test: second upsert");

    assert!(ids_matching(&docs, 7).is_empty(), "term 7 was dropped");
    assert_eq!(ids_matching(&docs, 9), vec![1]);
}

#[test]
fn a_re_upserted_point_survives_a_reopen_without_its_dropped_terms() {
    let (dir, db, docs) = docs();
    docs.upsert(vec![sparse_point(1, &[(7, 1.0)])])
        .expect("test: first upsert");
    docs.upsert(vec![sparse_point(1, &[(9, 1.0)])])
        .expect("test: second upsert");
    drop(docs);
    drop(db);

    let db = Database::open(dir.path()).expect("test: reopen");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    assert!(ids_matching(&docs, 7).is_empty(), "term 7 was dropped");
    assert_eq!(ids_matching(&docs, 9), vec![1]);
}

#[test]
fn a_point_re_upserted_without_a_sparse_index_leaves_that_index() {
    let (_dir, _db, docs) = docs();
    let mut both = BTreeMap::new();
    both.insert(String::new(), SparseVector::new(vec![(7, 1.0)]));
    both.insert("title".to_string(), SparseVector::new(vec![(3, 1.0)]));
    docs.upsert(vec![Point::with_sparse(
        1,
        vec![1.0, 0.0],
        None,
        Some(both),
    )])
    .expect("test: first upsert");
    docs.upsert(vec![Point::new(1, vec![1.0, 0.0], None)])
        .expect("test: dense-only re-upsert");

    assert!(
        ids_matching(&docs, 7).is_empty(),
        "the default index let go"
    );
    let title = docs
        .sparse_search(&SparseVector::new(vec![(3, 1.0)]), 10, "title")
        .expect("test: title search");
    assert!(title.is_empty(), "the named index let go");
}

#[test]
fn the_last_duplicate_in_one_batch_wins() {
    let (_dir, _db, docs) = docs();
    docs.upsert(vec![
        sparse_point(1, &[(7, 1.0)]),
        sparse_point(1, &[(9, 1.0)]),
    ])
    .expect("test: upsert");
    assert!(
        ids_matching(&docs, 7).is_empty(),
        "the first duplicate lost"
    );
    assert_eq!(ids_matching(&docs, 9), vec![1]);
}

#[test]
fn a_non_finite_sparse_weight_is_refused_with_the_invalid_vector_code() {
    let (_dir, _db, docs) = docs();
    for weight in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let err = docs
            .upsert(vec![sparse_point(1, &[(7, weight)])])
            .expect_err("a non-finite weight must be refused");
        assert_eq!(err.code(), "VELES-005", "weight {weight}: {err}");
    }
    assert!(docs.is_empty(), "nothing was stored");
}

#[test]
fn a_non_finite_sparse_query_weight_is_refused() {
    let (_dir, _db, docs) = docs();
    docs.upsert(vec![sparse_point(1, &[(7, 1.0)])])
        .expect("test: upsert");
    let err = docs
        .sparse_search(&SparseVector::new(vec![(7, f32::NAN)]), 10, "")
        .expect_err("a NaN query weight must be refused");
    assert_eq!(err.code(), "VELES-005", "{err}");
}

/// A vector built field by field, which `SparseVector::new` would normalize.
fn raw(indices: &[u32], values: &[f32]) -> SparseVector {
    SparseVector {
        indices: indices.to_vec(),
        values: values.to_vec(),
    }
}

/// `(id, score)` of every document holding term 5.
fn scores_on_five(docs: &VectorCollection) -> Vec<(u64, f32)> {
    docs.sparse_search(&SparseVector::new(vec![(5, 1.0)]), 10, "")
        .expect("test: sparse search")
        .into_iter()
        .map(|r| (r.point.id, r.score))
        .collect()
}

/// Writes `vectors` as points 1, 2, ... through `write`, and checks that term
/// 5 scores `expected` in the live collection and after a reopen.
fn assert_live_and_reopened(
    write: impl Fn(&VectorCollection, &[Point]),
    vectors: &[SparseVector],
    expected: &[(u64, f32)],
) {
    let (dir, db, docs) = docs();
    let points: Vec<Point> = (1..)
        .zip(vectors)
        .map(|(id, vector)| {
            let map = BTreeMap::from([(String::new(), vector.clone())]);
            Point::with_sparse(id, vec![1.0, 0.0], None, Some(map))
        })
        .collect();
    write(&docs, &points);
    assert_eq!(scores_on_five(&docs), expected, "live");
    drop(docs);
    drop(db);
    let db = Database::open(dir.path()).expect("test: reopen");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    assert_eq!(scores_on_five(&docs), expected, "reopened");
}

fn upsert(docs: &VectorCollection, points: &[Point]) {
    docs.upsert(points.to_vec()).expect("test: upsert");
}

fn upsert_bulk(docs: &VectorCollection, points: &[Point]) {
    docs.upsert_bulk(points).expect("test: upsert_bulk");
}

#[test]
fn a_repeated_index_scores_its_summed_weight_live_and_after_a_reopen() {
    let vectors = [raw(&[5, 5], &[1.0, 2.0])];
    assert_live_and_reopened(upsert, &vectors, &[(1, 3.0)]);
    assert_live_and_reopened(upsert_bulk, &vectors, &[(1, 3.0)]);
}

#[test]
fn a_zero_weight_matches_nothing_live_and_after_a_reopen() {
    // Point 2 holds term 5 at zero beside a real term, point 3 nothing else.
    let vectors = [
        raw(&[5], &[1.0]),
        raw(&[5, 9], &[0.0, 1.0]),
        raw(&[5], &[0.0]),
    ];
    assert_live_and_reopened(upsert, &vectors, &[(1, 1.0)]);
    assert_live_and_reopened(upsert_bulk, &vectors, &[(1, 1.0)]);
}

#[test]
fn a_repeated_index_whose_weights_sum_past_f32_is_refused() {
    let (_dir, _db, docs) = docs();
    let map = BTreeMap::from([(String::new(), raw(&[5, 5], &[f32::MAX, f32::MAX]))]);
    let point = Point::with_sparse(1, vec![1.0, 0.0], None, Some(map));
    let refused = |result: velesdb_core::Result<()>| {
        let err = result.expect_err("test: an infinite stored weight");
        assert_eq!(err.code(), "VELES-005", "{err}");
    };
    refused(docs.upsert(vec![point.clone()]));
    refused(docs.upsert_bulk(&[point]).map(|_| ()));
    assert_eq!(docs.len(), 0, "nothing was written");
}

/// Every typed sparse query path, run with `query`.
fn query_paths(
    docs: &VectorCollection,
    query: &SparseVector,
) -> [(&'static str, velesdb_core::Result<Vec<SearchResult>>); 4] {
    let filter = velesdb_core::Filter::new(velesdb_core::Condition::eq("k", 1));
    let (dense, rrf) = ([1.0, 0.0], FusionStrategy::rrf_default());
    [
        ("search", docs.sparse_search(query, 10, "")),
        (
            "filter",
            docs.sparse_search_with_filter(query, 10, "", &filter),
        ),
        (
            "hybrid",
            docs.hybrid_sparse_search(&dense, query, 10, "", &rrf),
        ),
        (
            "filtered hybrid",
            docs.hybrid_sparse_search_filtered(&dense, query, 10, "", &rrf, Some(&filter)),
        ),
    ]
}

#[test]
fn an_unpaired_query_is_refused_on_every_path_with_the_stored_vectors_error() {
    let (_dir, _db, docs) = docs();
    docs.upsert(vec![sparse_point(1, &[(5, 1.0)])])
        .expect("test: upsert");
    for query in [raw(&[5, 9], &[1.0]), raw(&[5], &[1.0, 2.0])] {
        let map = BTreeMap::from([(String::new(), query.clone())]);
        let stored = docs
            .upsert(vec![Point::with_sparse(2, vec![1.0, 0.0], None, Some(map))])
            .expect_err("test: an unpaired stored vector");
        for (path, result) in query_paths(&docs, &query) {
            let err = result.expect_err(path);
            assert_eq!(err.to_string(), stored.to_string(), "{path}");
        }
    }
}

#[test]
fn a_query_scores_as_its_normal_form_on_every_path() {
    let (_dir, _db, docs) = docs();
    let mut point = sparse_point(1, &[(5, 1.0), (9, 1.0)]);
    point.payload = Some(serde_json::json!({ "k": 1 }));
    docs.upsert(vec![point]).expect("test: upsert");
    let scores = |query: &SparseVector| {
        query_paths(&docs, query).map(|(path, hits)| {
            let hits = hits.expect(path);
            assert_eq!(hits.len(), 1, "{path}");
            hits[0].score.to_bits()
        })
    };
    assert_eq!(
        scores(&raw(&[9, 5, 5], &[0.0, 1.0, 2.0])),
        scores(&SparseVector::new(vec![(5, 3.0)]))
    );
}
