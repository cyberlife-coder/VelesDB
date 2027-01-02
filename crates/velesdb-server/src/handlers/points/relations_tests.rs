use velesdb_core::Point;

use super::*;

#[test]
fn next_edge_candidate_steps_by_one_below_u64_max() {
    assert_eq!(next_edge_candidate(0), 1);
    assert_eq!(next_edge_candidate(41), 42);
    assert_eq!(next_edge_candidate(u64::MAX - 1), u64::MAX);
}

/// The overflow branch: saturating here pinned every probe on the taken
/// `u64::MAX`. Two calls must also differ, or a retry after a collision would
/// re-probe the same random ID.
#[test]
fn next_edge_candidate_leaves_u64_max_for_fresh_random_ids() {
    let first = next_edge_candidate(u64::MAX);
    let second = next_edge_candidate(u64::MAX);
    assert_ne!(first, u64::MAX);
    assert_ne!(second, u64::MAX);
    assert_ne!(first, second, "each overflow must draw a new random id");
}

/// The TTL is stored with the rest of the payload: a point whose
/// payload cannot be read is answered an error, and keeps what it holds.
#[test]
fn a_ttl_is_not_set_on_a_point_whose_payload_cannot_be_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = velesdb_core::Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("docs", 2, velesdb_core::DistanceMetric::Cosine)
        .expect("test: collection");
    let docs = db.get_any_collection("docs").expect("test: docs");
    let payload = serde_json::json!({ "text": "kept" });
    docs.upsert(vec![Point::new(1, vec![1.0, 0.0], Some(payload))])
        .expect("test: row");
    let log = dir.path().join("docs").join("payloads.log");
    let written = std::fs::read(&log).expect("test: log");
    let mut damaged = written.clone();
    let at = damaged
        .windows(4)
        .position(|bytes| bytes == b"kept")
        .expect("test: the payload");
    damaged[at] = 1;
    std::fs::write(&log, damaged).expect("test: damage");

    let answer = ttl_answer(&db.set_point_ttl("docs", 1, 60), "docs");

    assert!(answer.status().is_server_error(), "{}", answer.status());
    std::fs::write(&log, written).expect("test: whole again");
    let point = docs
        .get(&[1])
        .expect("test: read")
        .remove(0)
        .expect("test: row 1");
    assert_eq!(point.payload, Some(serde_json::json!({ "text": "kept" })));
}
