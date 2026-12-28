use super::*;

/// #901: a `similarity()` scan within the server ceiling is allowed.
#[test]
fn the_scan_guard_allows_within_the_ceiling() {
    let ceiling = Collection::SIMILARITY_SCAN_MAX;
    assert!(Collection::guard_similarity_scan(ceiling, ceiling).is_ok());
    assert!(Collection::guard_similarity_scan(10_000, ceiling).is_ok());
}

/// #901: a `similarity()` scan over the server ceiling is REJECTED
/// (not merely warned) to block the unbounded-scan DoS vector.
#[test]
fn the_scan_guard_rejects_above_the_ceiling() {
    let ceiling = Collection::SIMILARITY_SCAN_MAX;
    let err = Collection::guard_similarity_scan(ceiling + 1, ceiling)
        .expect_err("scan above ceiling must be rejected");
    let msg = err.to_string();
    assert!(
        msg.contains("scan limit") || msg.contains("exceeding"),
        "error should explain the scan-limit rejection, got: {msg}"
    );
}

/// The `(id, score)` of each row `sql` returns, in order.
#[cfg(feature = "persistence")]
fn scored(collection: &Collection, sql: &str) -> Vec<(u64, f32)> {
    let params = HashMap::from([
        ("near".to_string(), serde_json::json!([0.2, 1.0])),
        ("other".to_string(), serde_json::json!([1.0, 0.0])),
    ]);
    let rows = collection.execute_query_str(sql, &params).expect("query");
    rows.iter().map(|row| (row.point.id, row.score)).collect()
}

/// A `NEAR` ranks the rows and gives their score; the `similarity()` beside
/// it only filters, under `OR` and `NOT` as under `AND`, whether the rows
/// are read by the exact scan or by the ordered one.
#[cfg(feature = "persistence")]
#[test]
fn a_near_scores_the_rows_a_threshold_beside_it_filters() {
    let dir = tempfile::tempdir().expect("tempdir");
    let metric = crate::distance::DistanceMetric::Cosine;
    let path = dir.path().to_path_buf();
    let collection = Collection::create(path, 2, metric).expect("collection");
    let point = |id: u64, vector: [f32; 2], kind: &str| Point {
        id,
        vector: vector.to_vec(),
        payload: Some(serde_json::json!({ "kind": kind })),
        sparse_vectors: None,
    };
    collection
        .upsert(vec![
            point(1, [1.0, 0.0], "x"),
            point(2, [0.0, 1.0], "a"),
            point(3, [0.6, 0.8], "a"),
            point(4, [0.0, 1.0], "x"),
        ])
        .expect("upsert");
    let near = scored(
        &collection,
        "SELECT * FROM c WHERE vector NEAR $near LIMIT 4",
    );
    let of = |ids: &[u64]| -> Vec<(u64, f32)> {
        let kept = near.iter().filter(|(id, _)| ids.contains(id));
        kept.copied().collect()
    };
    for (rest, kept) in [
        (
            "(similarity(vector, $other) > 0.9 OR kind = 'a')",
            [1, 2, 3].as_slice(),
        ),
        ("NOT similarity(vector, $other) > 0.9", &[2, 3, 4]),
    ] {
        for order in ["", "ORDER BY similarity() DESC, id ASC "] {
            let sql = format!("SELECT * FROM c WHERE vector NEAR $near AND {rest} {order}LIMIT 4");
            assert_eq!(scored(&collection, &sql), of(kept), "{sql}");
        }
    }
}
