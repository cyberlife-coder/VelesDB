use super::{rescore_euclidean_batch, PQVector, ProductQuantizer};
use crate::scored_result::ScoredResult;
use std::collections::HashMap;

fn small_trained_pq() -> ProductQuantizer {
    let vectors = vec![
        vec![1.0, 2.0, 3.0, 4.0],
        vec![5.0, 6.0, 7.0, 8.0],
        vec![-1.0, -2.0, 9.0, 10.0],
    ];
    ProductQuantizer::train(&vectors, 2, 2).expect("train small PQ")
}

#[test]
fn invalid_pq_code_in_search_path_skips_candidate_without_panic() {
    // Routing an out-of-range PQ code through the Euclidean batch scoring entry
    // point (the same one the fallback uses) must NOT panic and must NOT re-invoke
    // the unvalidated scalar indexing path. The candidate keeps its HNSW score.
    let quantizer = small_trained_pq();
    // num_centroids == 2, so code 99 is out of range for both subspaces.
    let bad = PQVector { codes: vec![0, 99] };

    let mut pq_cache: HashMap<u64, PQVector> = HashMap::new();
    pq_cache.insert(7, bad);

    let index_results = vec![ScoredResult::new(7, 0.42)];
    let query = vec![1.0, 2.0, 3.0, 4.0];

    let scored = rescore_euclidean_batch(&query, &quantizer, &pq_cache, &index_results);

    assert_eq!(scored.len(), 1);
    assert_eq!(scored[0].id, 7);
    // Clean skip: original HNSW score is retained, no panic, no garbage.
    assert!(
        (scored[0].score - 0.42).abs() < 1e-6,
        "rejected candidate must keep its HNSW score, got {}",
        scored[0].score
    );
}

/// An index search that fails must reach the caller as an error — never as an
/// empty answer, the one failure a caller cannot tell from a correct result
/// (#2246, P5).
///
/// A dimension mismatch is the error every index path can raise. The public
/// entry points check the dimension before they get here, which is why the old
/// swallow went unnoticed: nothing upstream could trigger it, so nothing saw it
/// would have read as "no match".
#[test]
fn an_index_search_error_is_returned_not_read_as_no_match() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let collection = crate::collection::types::Collection::create(
        dir.path().to_path_buf(),
        4,
        crate::DistanceMetric::Cosine,
    )
    .expect("test: create collection");
    collection
        .upsert(vec![crate::Point::without_payload(
            1,
            vec![1.0, 0.0, 0.0, 0.0],
        )])
        .expect("test: upsert");

    let control = collection
        .search_ids_with_adc_if_pq(
            &[1.0, 0.0, 0.0, 0.0],
            1,
            crate::SearchQuality::Balanced,
            super::super::pending::PendingRestriction::NONE,
            super::VectorScoreSource::Configured,
        )
        .expect("CONTROL: a well-formed query succeeds");
    assert_eq!(
        control.rows.len(),
        1,
        "CONTROL: the fixture's point is found"
    );

    let outcome = collection.search_ids_with_adc_if_pq(
        &[1.0, 0.0],
        1,
        crate::SearchQuality::Balanced,
        super::super::pending::PendingRestriction::NONE,
        super::VectorScoreSource::Configured,
    );
    assert!(
        outcome.is_err(),
        "a query the index refuses must be an error, got {outcome:?}"
    );
}

/// Three rows of a product-quantized collection, each its own centroid.
fn pq_rows() -> (tempfile::TempDir, crate::Database) {
    let dir = tempfile::tempdir().expect("test: temp dir");
    {
        let db = crate::Database::open(dir.path()).expect("test: open");
        db.create_vector_collection("rows", 2, crate::DistanceMetric::Euclidean)
            .expect("test: create");
        let rows = db.get_vector_collection("rows").expect("test: rows");
        let point = |id: u64, x: f32| crate::Point::without_payload(id, vec![x, 0.0]);
        rows.upsert(vec![point(1, -3.0), point(2, 5.1), point(3, 9.4)])
            .expect("test: upsert");
        let train = "TRAIN QUANTIZER ON rows WITH (m=1, k=3, oversampling=16, type=pq)";
        let train = crate::velesql::Parser::parse(train).expect("test: parse");
        db.execute_query(&train, &HashMap::new())
            .expect("test: train");
        rows.flush().expect("test: flush");
    }
    let db = crate::Database::open(dir.path()).expect("test: reopen");
    (dir, db)
}

/// A product-quantized search returns the score of each row's
/// full-precision vector, not its code's: with the stored score owed, every
/// candidate is scored on its stored vector, coded or not, before the
/// ranking; a row the index no longer maps is dropped. With nothing owed,
/// a row keeps the score the search gave it.
#[test]
fn a_pq_row_carries_the_score_of_its_full_precision_vector() {
    let (_dir, db) = pq_rows();
    let rows = db.get_vector_collection("rows").expect("test: rows");
    // Coded to the centroid at -3.0, four from the query; it is 0.5 from it.
    rows.upsert(vec![crate::Point::without_payload(4, vec![0.5, 0.0])])
        .expect("test: upsert");
    let collection = &rows.inner;
    assert_eq!(collection.pq_cache_len(), 4, "premise: every row is coded");
    collection.storage.pq_cache.write().remove(&2);

    let query = [1.0_f32, 0.0];
    let metric = crate::DistanceMetric::Euclidean;
    // A score no row of the fixture has stands for the graph's.
    let walked: Vec<ScoredResult> = [1, 2, 3, 4, 99]
        .iter()
        .map(|&id| ScoredResult::new(id, 0.5))
        .collect();
    let score_of = |rows: &[ScoredResult], id: u64| -> Option<u32> {
        let row = rows.iter().find(|row| row.id == id)?;
        Some(row.score.to_bits())
    };
    let stored = |id: u64| -> u32 {
        let row = ScoredResult::new(id, 0.0);
        let scored = collection
            .storage
            .index
            .rerank_candidates_simd(&query, &[row]);
        scored[0].score.to_bits()
    };
    assert_eq!(stored(4), 0.5_f32.to_bits(), "premise: the stored score");

    crate::index::hnsw::index::take_rescorings();
    let page = collection.rescore_pq_candidates(&query, 5, metric, walked.clone(), true);
    // One rescoring, through the one device decision and its record.
    assert_eq!(
        crate::index::hnsw::index::take_rescorings(),
        vec![(false, 5)]
    );
    for id in [1, 2, 3, 4] {
        assert_eq!(score_of(&page, id), Some(stored(id)), "row {id}");
    }
    assert_eq!(score_of(&page, 99), None, "no stored vector, no row");

    // Nothing owed: the scores the search gave are the rows' scores.
    let page = collection.rescore_pq_candidates(&query, 5, metric, walked, false);
    for id in [1, 2, 3, 4, 99] {
        assert_eq!(score_of(&page, id), Some(0.5_f32.to_bits()), "row {id}");
    }
}
