//! Integration tests: payload mirror behavior through the Collection API.
//!
//! Validates the adaptive build (scan-debt trigger), result parity with the
//! sequential JSON scan path, incremental maintenance on upsert/delete, and
//! the invalidation safety net.

#![allow(clippy::cast_precision_loss)]

use crate::collection::payload_mirror::MIRROR_MIN_ROWS;
use crate::collection::types::Collection;
use crate::collection::{write_hooks, RowSelection};
use crate::distance::DistanceMetric;
use crate::point::Point;
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;

const ROWS: usize = 300;

fn make_point(i: usize) -> Point {
    Point {
        id: i as u64,
        vector: vec![i as f32 / ROWS as f32, 0.5, 0.25, 1.0],
        payload: Some(serde_json::json!({
            "category": format!("cat{}", i % 3),
            "price": i,
            "active": i.is_multiple_of(2),
        })),
        sparse_vectors: None,
    }
}

fn setup_collection() -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("mirror_col");
    let col = Collection::create(path, 4, DistanceMetric::Cosine).expect("create collection");
    col.upsert((0..ROWS).map(make_point)).expect("upsert");
    (dir, col)
}

fn query_ids(col: &Collection, query: &str) -> Vec<u64> {
    let params = HashMap::new();
    let mut ids: Vec<u64> = col
        .execute_query_str(query, &params)
        .expect("query succeeds")
        .into_iter()
        .map(|r| r.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

fn mirror_built(col: &Collection) -> bool {
    col.storage.payload_mirror.state.read().is_some()
}

#[test]
fn test_mirror_builds_after_scan_debt_and_preserves_results() {
    let (_dir, col) = setup_collection();
    let query = "SELECT * FROM c WHERE category = 'cat1' AND price >= 30 LIMIT 500";

    // First query takes the sequential scan path and accrues scan debt.
    let scan_ids = query_ids(&col, query);
    assert!(!mirror_built(&col), "mirror must not build on first scan");
    assert!(col.storage.payload_mirror.scan_debt() >= ROWS as u64);

    // Second query crosses the debt threshold, builds the mirror, and must
    // return exactly the same rows.
    let mirror_ids = query_ids(&col, query);
    assert!(mirror_built(&col), "mirror builds once debt covers a scan");
    assert_eq!(scan_ids, mirror_ids);

    let expected: Vec<u64> = (0..ROWS as u64)
        .filter(|i| i % 3 == 1 && *i >= 30)
        .collect();
    assert_eq!(mirror_ids, expected);
}

#[test]
fn test_mirror_parity_across_operators() {
    let (_dir, col) = setup_collection();
    let queries = [
        "SELECT * FROM c WHERE price BETWEEN 10 AND 20 LIMIT 500",
        "SELECT * FROM c WHERE category != 'cat0' AND price < 12 LIMIT 500",
        "SELECT * FROM c WHERE category IN ('cat0', 'cat2') AND price <= 9 LIMIT 500",
        "SELECT * FROM c WHERE active = true AND price > 290 LIMIT 500",
        "SELECT * FROM c WHERE category = 'cat1' OR price >= 297 LIMIT 500",
        "SELECT * FROM c WHERE NOT (category = 'cat1') AND price < 7 LIMIT 500",
    ];

    // Scan-path ground truth (mirror not yet built).
    let ground_truth: Vec<Vec<u64>> = queries.iter().map(|q| query_ids(&col, q)).collect();

    // Force the mirror and re-run every query.
    col.build_payload_mirror();
    assert!(mirror_built(&col));
    for (query, expected) in queries.iter().zip(&ground_truth) {
        let got = query_ids(&col, query);
        assert_eq!(&got, expected, "mirror parity for {query}");
    }
}

/// Built without a payload that could not be read, the mirror would leave
/// its row out of every filter it answers.
#[test]
fn a_mirror_that_cannot_read_a_payload_is_not_built() {
    let (_dir, col) = setup_collection();

    let fault = crate::storage::presence::fault::at_the_next_look("a payload");
    col.build_payload_mirror();
    drop(fault);

    assert!(!mirror_built(&col));
    col.build_payload_mirror();
    assert!(mirror_built(&col));
}

#[test]
fn test_mirror_stays_in_sync_after_upsert_and_delete() {
    let (_dir, col) = setup_collection();
    col.build_payload_mirror();
    let query = "SELECT * FROM c WHERE category = 'fresh' LIMIT 500";
    assert!(query_ids(&col, query).is_empty());

    // Upsert a new point and retag an existing one.
    let mut fresh = make_point(1000);
    fresh.payload = Some(serde_json::json!({"category": "fresh", "price": 1}));
    let mut retagged = make_point(5);
    retagged.payload = Some(serde_json::json!({"category": "fresh", "price": 2}));
    col.upsert(vec![fresh, retagged]).expect("upsert");

    assert!(mirror_built(&col), "incremental hook keeps the mirror warm");
    assert_eq!(query_ids(&col, query), vec![5, 1000]);

    // Delete one of them; the tombstone must hide it immediately.
    col.delete(&[5]).expect("delete");
    assert!(mirror_built(&col));
    assert_eq!(query_ids(&col, query), vec![1000]);

    // The retagged point must no longer match its old category.
    let old = query_ids(
        &col,
        "SELECT * FROM c WHERE category = 'cat2' AND price = 5 LIMIT 10",
    );
    assert!(old.is_empty());
}

/// A bulk point without a payload keeps the payload stored for its id: the
/// mirror must keep answering that payload, which an incremental mirror
/// upsert — it reads the missing payload as an empty row — would erase.
#[test]
fn test_mirror_keeps_the_payload_a_payload_less_bulk_point_leaves() {
    let (_dir, col) = setup_collection();
    col.build_payload_mirror();
    let query = "SELECT * FROM c WHERE category = 'cat1' AND price = 4 LIMIT 10";
    assert_eq!(query_ids(&col, query), vec![4]);

    let mut without_payload = make_point(4);
    without_payload.payload = None;
    col.upsert_bulk(&[without_payload, make_point(7)])
        .expect("bulk upsert");

    let stored = col.get(&[4]).into_iter().flatten().next().expect("point 4");
    assert_eq!(
        stored.payload.as_ref().map(|p| p["price"].clone()),
        Some(serde_json::json!(4))
    );
    assert_eq!(query_ids(&col, query), vec![4]);
}

/// Returns `(row_count, deleted_row_count)` of the mirror's `ColumnStore`.
#[expect(clippy::significant_drop_tightening)] // Reason: the guard under test is held to the assertion on purpose
fn mirror_store_counts(col: &Collection) -> (usize, usize) {
    let guard = col.storage.payload_mirror.state.read();
    let state = guard.as_ref().expect("mirror must be built");
    (state.store.row_count(), state.store.deleted_row_count())
}

/// GIVEN a built mirror over 300 rows
/// WHEN a delete batch pushes the dead-row ratio past the PostgreSQL-inspired
///      auto-vacuum threshold (20% AND >= 50 dead rows)
/// THEN the store is compacted synchronously (tombstones removed) and the
///      remapped mirror keeps answering filters correctly.
#[test]
fn test_auto_vacuum_triggers_on_delete_threshold() {
    let (_dir, col) = setup_collection();
    col.build_payload_mirror();

    // 75 of 300 rows = 25% dead ratio, >= 50 dead rows: trigger fires.
    let ids: Vec<u64> = (0..75).collect();
    col.delete(&ids).expect("delete");

    assert!(mirror_built(&col), "mirror must survive the vacuum");
    let (rows, dead) = mirror_store_counts(&col);
    assert_eq!(dead, 0, "auto-vacuum must compact the tombstones");
    assert_eq!(rows, ROWS - 75, "only live rows survive the compaction");

    // Row indices were remapped — columnar answers must stay exact.
    let expected: Vec<u64> = (75..ROWS as u64).filter(|i| i % 3 == 1).collect();
    assert_eq!(
        query_ids(&col, "SELECT * FROM c WHERE category = 'cat1' LIMIT 500"),
        expected
    );
}

/// Below `min_dead_rows` (50) the trigger must NOT fire: tombstones remain
/// until the threshold is crossed.
#[test]
fn test_auto_vacuum_stays_idle_below_threshold() {
    let (_dir, col) = setup_collection();
    col.build_payload_mirror();

    let ids: Vec<u64> = (0..49).collect();
    col.delete(&ids).expect("delete");

    let (rows, dead) = mirror_store_counts(&col);
    assert_eq!(dead, 49, "below min_dead_rows: tombstones must remain");
    assert_eq!(rows, ROWS, "no compaction below the threshold");
}

#[test]
fn test_unsupported_conditions_fall_back_with_correct_results() {
    let (_dir, col) = setup_collection();
    col.build_payload_mirror();

    // LIKE is not columnar-eligible — must fall back and stay correct.
    let ids = query_ids(
        &col,
        "SELECT * FROM c WHERE category LIKE 'cat1%' AND price < 10 LIMIT 500",
    );
    let expected: Vec<u64> = (0..10u64).filter(|i| i % 3 == 1).collect();
    assert_eq!(ids, expected);
}

#[test]
fn test_small_collections_never_build_a_mirror() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("small_col");
    let col = Collection::create(path, 4, DistanceMetric::Cosine).expect("create collection");
    let small = MIRROR_MIN_ROWS / 2;
    col.upsert((0..small).map(make_point)).expect("upsert");

    let query = "SELECT * FROM c WHERE category = 'cat1' LIMIT 500";
    for _ in 0..4 {
        let ids = query_ids(&col, query);
        assert_eq!(ids.len(), small.div_ceil(3));
    }
    assert!(!mirror_built(&col), "below MIRROR_MIN_ROWS, never build");
}

#[test]
fn test_mixed_type_field_falls_back_with_correct_results() {
    let (_dir, col) = setup_collection();
    // Poison "price" with a string value on one row.
    let mut odd = make_point(42);
    odd.payload = Some(serde_json::json!({"category": "cat0", "price": "n/a"}));
    col.upsert(vec![odd]).expect("upsert");
    col.build_payload_mirror();

    // Numeric Eq on the mixed-type field: the mirror answers from the Float
    // column (exact for numeric rows); the string row can never match a
    // numeric literal in JSON semantics either.
    let ids = query_ids(&col, "SELECT * FROM c WHERE price = 41 LIMIT 10");
    assert_eq!(ids, vec![41]);

    // String Eq must fall back (ineligible) and still find the odd row.
    let ids = query_ids(&col, "SELECT * FROM c WHERE price = 'n/a' LIMIT 10");
    assert_eq!(ids, vec![42]);
}

/// GIVEN a built mirror and a writer thread applying upsert batches where
///       every point in batch `g` carries `gen == g`
/// WHEN a reader thread concurrently probes `candidate_ids` for each gen
/// THEN every observed candidate set is all-or-nothing (0 or the full batch):
///      `apply_upserts` holds one write lock for the whole batch, so filtered
///      queries can never see a half-applied batch.
#[test]
fn test_apply_upserts_batch_is_atomic_for_concurrent_readers() {
    use crate::collection::payload_mirror::MirrorAnswer;
    use std::sync::atomic::{AtomicBool, Ordering};

    const BATCH: usize = 50;
    const GENS: u64 = 20;

    let (_dir, col) = setup_collection();
    col.build_payload_mirror();
    assert!(mirror_built(&col));

    let gen_eq = |gen: u64| crate::filter::Condition::Eq {
        field: "gen".to_string(),
        value: serde_json::json!(gen),
    };
    let done = AtomicBool::new(false);

    std::thread::scope(|s| {
        let mirror = &col.storage.payload_mirror;
        let done_ref = &done;
        s.spawn(move || {
            for gen in 1..=GENS {
                let points: Vec<Point> = (0..BATCH)
                    .map(|i| Point {
                        id: i as u64,
                        vector: vec![0.0; 4],
                        payload: Some(serde_json::json!({"gen": gen})),
                        sparse_vectors: None,
                    })
                    .collect();
                mirror.apply_upserts(points.iter().map(|p| (p.id, p.payload.as_ref())));
            }
            done_ref.store(true, Ordering::Release);
        });

        // At least a few full passes, overlapping the writer when possible.
        let mut passes_after_done = 0;
        while passes_after_done < 3 {
            for gen in 1..=GENS {
                if let MirrorAnswer::Ids(ids) = mirror.candidate_ids(&gen_eq(gen)) {
                    assert!(
                        ids.is_empty() || ids.len() == BATCH,
                        "half-applied batch visible: gen {gen} matched {} of {BATCH} rows",
                        ids.len()
                    );
                }
            }
            if done.load(Ordering::Acquire) {
                passes_after_done += 1;
            }
        }
    });

    // Once the writer is done, the last generation must be fully visible.
    match col.storage.payload_mirror.candidate_ids(&gen_eq(GENS)) {
        MirrorAnswer::Ids(ids) => assert_eq!(ids.len(), BATCH),
        _ => panic!("mirror must still be built and answer the Eq probe"),
    }
}

#[test]
fn test_metadata_only_collection_uses_mirror() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("meta_col");
    let col = Collection::create_metadata_only(path, "meta").expect("create collection");
    let points: Vec<Point> = (0..ROWS)
        .map(|i| Point {
            id: i as u64,
            vector: vec![],
            payload: Some(serde_json::json!({"kind": format!("k{}", i % 5), "rank": i})),
            sparse_vectors: None,
        })
        .collect();
    col.upsert(points).expect("upsert");

    let query = "SELECT * FROM c WHERE kind = 'k3' AND rank > 200 LIMIT 500";
    let scan_ids = query_ids(&col, query);
    let _ = query_ids(&col, query); // crosses the debt threshold
    assert!(mirror_built(&col), "metadata-only collections build too");
    let mirror_ids = query_ids(&col, query);
    assert_eq!(scan_ids, mirror_ids);

    // upsert_metadata path keeps the mirror in sync.
    col.upsert(vec![Point {
        id: 9999,
        vector: vec![],
        payload: Some(serde_json::json!({"kind": "k3", "rank": 999})),
        sparse_vectors: None,
    }])
    .expect("upsert");
    assert!(mirror_built(&col));
    let after = query_ids(&col, query);
    assert!(after.contains(&9999));
}

/// GIVEN rows whose `category` is a value, `null`, or absent
/// WHEN negated predicates run before and after the mirror is built
/// THEN both paths return only the rows known TRUE in three-valued logic:
///      the mirror's complements admit the `null` / absent rows, and the
///      post-filter must drop them.
#[test]
fn test_mirror_keeps_three_valued_negations_exact() {
    let dir = TempDir::new().expect("tempdir");
    let col = Collection::create(dir.path().join("tvl"), 4, DistanceMetric::Cosine)
        .expect("create collection");
    let category = |i: usize| match i % 5 {
        3 => Some(serde_json::Value::Null),
        4 => None,
        k => Some(serde_json::json!(format!("cat{k}"))),
    };
    col.upsert((0..ROWS).map(|i| {
        let mut payload = serde_json::json!({ "price": i });
        if let Some(value) = category(i) {
            payload["category"] = value;
        }
        Point {
            id: i as u64,
            vector: vec![1.0, 0.5, 0.25, 1.0],
            payload: Some(payload),
            sparse_vectors: None,
        }
    }))
    .expect("upsert");
    let known_other_than = |cat: &str| -> Vec<u64> {
        (0..ROWS)
            .filter(|&i| category(i).is_some_and(|v| v.as_str().is_some_and(|s| s != cat)))
            .map(|i| i as u64)
            .collect()
    };
    let queries = [
        "SELECT * FROM c WHERE category != 'cat0' LIMIT 500",
        "SELECT * FROM c WHERE NOT (category = 'cat0') LIMIT 500",
        "SELECT * FROM c WHERE category NOT IN ('cat0') LIMIT 500",
    ];
    let expected = known_other_than("cat0");
    for query in queries {
        assert_eq!(query_ids(&col, query), expected, "scan: {query}");
    }
    col.build_payload_mirror();
    assert!(mirror_built(&col));
    for query in queries {
        assert_eq!(query_ids(&col, query), expected, "mirror: {query}");
    }
}

/// `query_ids` answered by the JSON scan alone: the scan debt is cleared
/// first, so the query cannot build the mirror, and it must not be built.
fn scan_ids(col: &Collection, query: &str) -> Vec<u64> {
    let mirror = &col.storage.payload_mirror;
    mirror
        .scan_debt
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let ids = query_ids(col, query);
    assert!(!mirror_built(col), "the scan path must answer: {query}");
    ids
}

/// GIVEN a bool field, which the filter orders `false < true`
/// WHEN every ordering operator and BETWEEN compare it with a bool literal,
///      on the scan path and then on the built mirror
/// THEN both paths return the same, expected rows.
#[test]
fn test_mirror_parity_for_bool_ordering() {
    let (_dir, col) = setup_collection();
    let all: Vec<u64> = (0..ROWS as u64).collect();
    let (truthy, falsy): (Vec<u64>, Vec<u64>) = all.iter().partition(|i| *i % 2 == 0);
    let none = Vec::new();
    let cases = [
        ("active > false", &truthy),
        ("active >= true", &truthy),
        ("active >= false", &all),
        ("active <= true", &all),
        ("active <= false", &falsy),
        ("active < true", &falsy),
        ("active > true", &none),
        ("active < false", &none),
        ("NOT (active > false)", &falsy),
        ("active BETWEEN false AND true", &all),
        ("active BETWEEN true AND true", &truthy),
    ];
    let select = |predicate: &str| format!("SELECT * FROM c WHERE {predicate} LIMIT 500");
    for (predicate, expected) in cases {
        assert_eq!(
            &scan_ids(&col, &select(predicate)),
            expected,
            "scan: {predicate}"
        );
    }
    col.build_payload_mirror();
    assert!(mirror_built(&col));
    for (predicate, expected) in cases {
        assert_eq!(
            &query_ids(&col, &select(predicate)),
            expected,
            "mirror: {predicate}"
        );
    }
}

/// A bool held in a number or string column is a null cell in the mirror
/// and still orders against a bool literal in the JSON filter: the mirror
/// must hand such a leaf back to the filter rather than answer it empty.
#[test]
fn test_mirror_leaves_bool_ordering_on_a_mixed_type_field_to_the_filter() {
    let (_dir, col) = setup_collection();
    let mut odd = make_point(42);
    odd.payload = Some(serde_json::json!({"category": true, "price": true}));
    col.upsert(vec![odd]).expect("upsert");
    let queries = [
        "SELECT * FROM c WHERE price > false LIMIT 500",
        "SELECT * FROM c WHERE category >= true LIMIT 500",
        "SELECT * FROM c WHERE price BETWEEN false AND true LIMIT 500",
    ];
    for query in queries {
        assert_eq!(scan_ids(&col, query), vec![42], "scan: {query}");
    }
    col.build_payload_mirror();
    assert!(mirror_built(&col));
    for query in queries {
        assert_eq!(query_ids(&col, query), vec![42], "mirror: {query}");
    }
}

/// Field `b` of row 5, set to `value` by a thread of its own.
fn set_b_elsewhere(col: &Arc<Collection>, value: u64) {
    let col = Arc::clone(col);
    let set = move || col.set_row_fields(&RowSelection::one(5), &b_is(value));
    let written = std::thread::spawn(set).join().expect("test: joined");
    assert!(written.expect("test: written"));
}

fn b_is(value: u64) -> serde_json::Map<String, serde_json::Value> {
    serde_json::Map::from_iter([("b".to_owned(), serde_json::json!(value))])
}

/// A second write of a row ends before the first one does. The mirror keeps the row as
/// storage has it, not as the write that ended last left it.
#[test]
fn a_mirror_keeps_the_last_of_two_writes_stored_at_once() {
    let (_dir, col) = setup_collection();
    let col = Arc::new(col);
    col.build_payload_mirror();
    let crossing = write_hooks::pause_after_row_write({
        let col = Arc::clone(&col);
        move || set_b_elsewhere(&col, 2)
    });
    let first = col.set_row_fields(&RowSelection::one(5), &b_is(1));
    assert!(first.expect("test: first"));
    drop(crossing);

    assert!(mirror_built(&col));
    assert_eq!(query_ids(&col, "SELECT * FROM c WHERE b = 2 LIMIT 9"), [5]);
}

/// A row is stored again while its delete ends: the mirror has it.
#[test]
fn a_mirror_keeps_a_row_stored_again_before_its_delete_ends() {
    let (_dir, col) = setup_collection();
    let col = Arc::new(col);
    col.build_payload_mirror();
    let crossing = write_hooks::pause_after_delete_stores({
        let col = Arc::clone(&col);
        move || {
            let again = move || col.upsert([make_point(5)]);
            let stored = std::thread::spawn(again).join().expect("test: joined");
            stored.expect("test: stored again");
        }
    });
    col.delete(&[5]).expect("test: deleted");
    drop(crossing);

    assert!(mirror_built(&col));
    assert_eq!(
        query_ids(&col, "SELECT * FROM c WHERE price = 5 LIMIT 9"),
        [5]
    );
}
