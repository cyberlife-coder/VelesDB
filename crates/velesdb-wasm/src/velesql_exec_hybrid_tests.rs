//! BDD integration tests for FUSION / similarity() / EXPLAIN
//! in the WASM VelesQL executor (S4-13).

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;

fn db_with_vectors() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 4, "cosine")
        .expect("test: create");
    for (id, v, cat) in [
        (1u64, "[1.0, 0.0, 0.0, 0.0]", "a"),
        (2, "[0.9, 0.1, 0.0, 0.0]", "a"),
        (3, "[0.0, 1.0, 0.0, 0.0]", "b"),
        (4, "[0.0, 0.0, 1.0, 0.0]", "b"),
    ] {
        execute(
            &mut db,
            &format!("INSERT INTO vecs (id, vector, cat) VALUES ({id}, $v, '{cat}')"),
            Some(&format!("{{\"v\": {v}}}")),
        )
        .expect("test: seed");
    }
    db
}

// =========================================================================
// similarity() threshold — nominal
// =========================================================================

#[test]
fn test_similarity_threshold_filters_low_scores() {
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.5 LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: similarity");
    // Only id=1 (1.0) and id=2 (~0.9939) should pass the >0.5 threshold.
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
}

#[test]
fn test_similarity_combined_with_payload_filter() {
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.5 AND cat = 'b' LIMIT 10",
        Some(r#"{"q": [0.0, 1.0, 0.0, 0.0]}"#),
    )
    .expect("test: similarity + filter");
    // cat='b' has ids 3 and 4; only 3 passes the > 0.5 threshold (sim=1.0).
    assert_eq!(r.row_count(), 1);
    assert_eq!(r.row(0).expect("test: row").id(), 3);
}

/// GIVEN a row without `cat` beside rows that carry it
/// WHEN a `similarity()` WHERE negates a predicate on `cat`
/// THEN the row without `cat` is excluded, as on the server: the predicate
///      is UNKNOWN there, `NOT UNKNOWN` is UNKNOWN, and WHERE admits only
///      TRUE (three-valued logic).
#[test]
fn test_similarity_where_negation_is_three_valued_like_core() {
    let mut db = db_with_vectors();
    execute(
        &mut db,
        "INSERT INTO vecs (id, vector) VALUES (5, $v)",
        Some(r#"{"v": [0.5, 0.5, 0.0, 0.0]}"#),
    )
    .expect("test: seed a row without cat");
    for sql in [
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.0 AND NOT (cat = 'a') LIMIT 10",
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.0 AND cat != 'a' LIMIT 10",
        "SELECT * FROM vecs WHERE NOT (similarity(vector, $q) < 0.0 OR cat = 'a') LIMIT 10",
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.0 AND NOT (cat LIKE 'a%') LIMIT 10",
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.0 AND NOT (cat IN ('a')) LIMIT 10",
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.0 AND NOT (NOT (cat = 'b') AND cat != 'b') LIMIT 10",
    ] {
        let r = execute(&mut db, sql, Some(r#"{"q": [1.0, 1.0, 1.0, 0.0]}"#)).expect("test: query");
        let mut ids: Vec<u64> = (0..r.row_count() as usize)
            .map(|i| r.row(i).expect("test: row").id())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![3, 4], "{sql}");
    }
}

// =========================================================================
// FUSION — nominal
// =========================================================================

#[test]
fn test_fusion_over_single_near_is_rejected_like_core() {
    let mut db = db_with_vectors();
    let err = execute(
        &mut db,
        "SELECT * FROM vecs WHERE vector NEAR $q AND cat = 'a' LIMIT 10 USING FUSION (strategy = 'rrf')",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect_err("test: a single NEAR has nothing to fuse");
    // A single-vector NEAR plus a metadata filter is one fusable branch. Core's
    // validator refuses USING FUSION there (V012); WASM used to accept it and
    // re-rank the hits by RRF against a constant metadata branch.
    assert!(
        err.to_string().contains("V012"),
        "core's fusion refusal, got: {err}"
    );
}

#[test]
fn test_weighted_fusion_single_branch_does_not_leak_filtered_rows() {
    // #9: `vector NEAR $v AND cat='tech' USING FUSION(weighted)` over a
    // single-vector NEAR has no real second scored branch. The result must
    // contain ONLY cat='tech' rows (no WHERE-failing leak) and never extra
    // rows polluted by a constant-1.0 fusion branch — or error loudly.
    let mut db = db_with_vectors();
    let result = execute(
        &mut db,
        "SELECT * FROM vecs WHERE vector NEAR $q AND cat = 'a' LIMIT 10 \
         USING FUSION (strategy = 'weighted', vector_weight = 0.7, graph_weight = 0.3)",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    );
    match result {
        Ok(r) => {
            let ids: Vec<u64> = (0..r.row_count() as usize)
                .map(|i| r.row(i).expect("test: row").id())
                .collect();
            assert!(
                ids.iter().all(|id| *id == 1 || *id == 2),
                "only cat='a' rows (1, 2) may appear, got {ids:?}"
            );
            assert!(
                !ids.contains(&3) && !ids.contains(&4),
                "cat='b' rows must not leak through fusion"
            );
        }
        Err(msg) => assert!(
            msg.to_string().to_lowercase().contains("fusion"),
            "rejection must name fusion, got: {msg}"
        ),
    }
}

/// A score-level FUSION reads a distance branch in its direction: on a
/// Euclidean collection the nearest point is the best, not the farthest.
#[test]
fn test_score_level_fusion_reads_a_distance_branch_in_its_direction() {
    let mut db = DatabaseInner::new();
    db.create_collection("l2", 2, "euclidean")
        .expect("test: create");
    for (id, v) in [(1u64, "[0.0, 0.0]"), (2, "[1.0, 0.0]"), (3, "[3.0, 0.0]")] {
        execute(
            &mut db,
            &format!("INSERT INTO l2 (id, vector) VALUES ({id}, $v)"),
            Some(&format!("{{\"v\": {v}}}")),
        )
        .expect("test: seed");
    }
    for strategy in ["maximum", "average"] {
        let r = execute(
            &mut db,
            &format!(
                "SELECT * FROM l2 WHERE vector NEAR $q AND vector NEAR $q LIMIT 3 \
                 USING FUSION (strategy = '{strategy}')"
            ),
            Some(r#"{"q": [0.0, 0.0]}"#),
        )
        .expect("test: fused");
        let ids: Vec<u64> = (0..r.row_count() as usize)
            .map(|i| r.row(i).expect("test: row").id())
            .collect();
        assert_eq!(ids, vec![1, 2, 3], "{strategy}: nearest first");
    }
}

// =========================================================================
// EXPLAIN — nominal
// =========================================================================

#[test]
fn test_explain_select_returns_plan_rows() {
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "EXPLAIN SELECT * FROM vecs WHERE cat = 'a' LIMIT 10",
        None,
    )
    .expect("test: explain");
    assert!(r.row_count() >= 2);
    assert!(r.rows_json().contains("Scan"));
}

#[test]
fn test_explain_with_group_by_has_groupby_step() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("t").expect("test: t");
    execute(
        &mut db,
        "INSERT INTO t (id, c) VALUES (1, 'x'), (2, 'y')",
        None,
    )
    .expect("test: seed");
    let r = execute(
        &mut db,
        "EXPLAIN SELECT c, COUNT(*) FROM t GROUP BY c",
        None,
    )
    .expect("test: explain gb");
    assert!(r.rows_json().contains("GroupBy"));
}

// =========================================================================
// CREATE/DROP INDEX no-op + ANALYZE statistics — nominal
// =========================================================================

#[test]
fn test_create_index_noop_returns_ddl_result() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");
    let r = execute(&mut db, "CREATE INDEX ON docs (category)", None).expect("test: idx");
    assert_eq!(r.kind(), "ddl");
    assert!(r.rows_json().contains("accepted-noop"));
}

#[test]
fn test_drop_index_noop_returns_ddl_result() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");
    let r = execute(&mut db, "DROP INDEX ON docs (category)", None).expect("test: drop idx");
    assert_eq!(r.kind(), "ddl");
    assert!(r.rows_json().contains("accepted-noop"));
    assert!(r.rows_json().contains("DROP INDEX"));
}

#[test]
fn test_analyze_returns_synthetic_stats() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");
    execute(&mut db, "INSERT INTO docs (id) VALUES (1), (2), (3)", None).expect("test: seed");
    let r = execute(&mut db, "ANALYZE docs", None).expect("test: analyze");
    assert_eq!(r.kind(), "ddl");
    assert!(r.rows_json().contains("\"row_count\":3"));
}

// =========================================================================
// Edge cases
// =========================================================================

#[test]
fn test_similarity_on_metadata_collection_errors() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("m").expect("test: m");
    let err = execute(
        &mut db,
        "SELECT * FROM m WHERE similarity(vector, $q) > 0.5",
        Some(r#"{"q": [1.0, 0.0]}"#),
    );
    assert!(err.is_err());
    assert_eq!(err.expect_err("test: err").code(), Some("VELES-015"));
}

// =========================================================================
// Negative (≥ 20%)
// =========================================================================

#[test]
fn test_similarity_dim_mismatch_errors() {
    let mut db = db_with_vectors();
    let err = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.5 LIMIT 10",
        Some(r#"{"q": [1.0, 0.0]}"#),
    );
    assert!(err.is_err());
    assert!(err
        .expect_err("test: err")
        .to_string()
        .contains("dimension mismatch"));
}

/// `EXPLAIN` answers as the read it explains would: a collection that does
/// not exist has no plan, wherever the read names it.
#[test]
fn test_explain_names_a_missing_collection() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("real").expect("test: create");
    for inner in [
        "SELECT * FROM ghost LIMIT 10",
        "SELECT * FROM real AS r JOIN ghost AS g ON r.id = g.id",
        "SELECT * FROM real UNION SELECT * FROM ghost",
    ] {
        let err = execute(&mut db, &format!("EXPLAIN {inner}"), None)
            .expect_err(inner)
            .to_string();
        assert!(
            err.contains("Collection 'ghost' not found"),
            "{inner}: {err}"
        );
    }
}

#[test]
fn test_analyze_missing_collection_errors() {
    let mut db = DatabaseInner::new();
    let err = execute(&mut db, "ANALYZE ghost", None);
    assert!(err.is_err());
}

#[test]
fn test_similarity_unbound_param_errors() {
    let mut db = db_with_vectors();
    let err = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $missing) > 0.5 LIMIT 10",
        Some("{}"),
    );
    assert!(err.is_err());
}

// =========================================================================
// NOT similarity — polarity preservation (finding E)
// =========================================================================

#[test]
fn test_similarity_not_greater_than_becomes_lte() {
    // `NOT sim > 0.5` must behave like `sim <= 0.5`: keeps the rows with
    // a low score, drops the high-score ones. Here id=1 (1.0) and id=2
    // (~0.9939) are above 0.5; id=3 and id=4 are at 0.0.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT similarity(vector, $q) > 0.5 LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT sim > 0.5");
    // Complement of the >0.5 set: ids 3 and 4.
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&3));
    assert!(ids.contains(&4));
}

#[test]
fn test_similarity_not_less_than_becomes_gte() {
    // `NOT sim < 0.5` → `sim >= 0.5`: keeps ids 1 and 2.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT similarity(vector, $q) < 0.5 LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT sim < 0.5");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
}

#[test]
fn test_similarity_not_equal_becomes_neq() {
    // `NOT sim = 1.0` → `sim != 1.0`: only id=1 has exact cosine 1.0.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT similarity(vector, $q) = 1.0 LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT sim = 1.0");
    // All ids except id=1 (which has score == 1.0).
    assert_eq!(r.row_count(), 3);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(!ids.contains(&1));
}

#[test]
fn test_similarity_plain_without_not_is_unchanged() {
    // Non-regression: plain `sim > 0.5` still behaves as before.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.5 LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: plain sim > 0.5");
    // ids 1 and 2 are > 0.5.
    assert_eq!(r.row_count(), 2);
}

// =========================================================================
// De Morgan over compound NOT (finding F) — end-to-end semantics
// =========================================================================
//
// These tests pin the De Morgan rewrite applied by
// `velesql_logic::push_not_inward`. They all use the 4-row fixture
// from `db_with_vectors()`:
//
// | id | vec                  | cat |  sim vs [1,0,0,0] |
// |----|----------------------|-----|-------------------|
// |  1 | [1.0, 0, 0, 0]       | 'a' |   1.0             |
// |  2 | [0.9, 0.1, 0, 0]     | 'a' |   ~0.9939         |
// |  3 | [0, 1.0, 0, 0]       | 'b' |   0.0             |
// |  4 | [0, 0, 1.0, 0]       | 'b' |   0.0             |

#[test]
fn test_not_compound_similarity_and_predicate_is_demorgan_distributed() {
    // `NOT (sim > 0.5 AND cat = 'a')` must distribute to
    // `sim <= 0.5 OR cat != 'a'` — the pre-fix implementation kept the
    // un-flipped similarity in the extractor AND left `NOT (cat='a')`
    // as residual, producing `sim > 0.5 AND cat != 'a'` (= row 2 only).
    //
    // Correct answer: rows where (sim <= 0.5) OR (cat != 'a')
    //   id 1: sim=1.0 (no) OR cat='a' (no) → false
    //   id 2: sim≈0.99 (no) OR cat='a' (no) → false
    //   id 3: sim=0.0 (yes) → true
    //   id 4: sim=0.0 (yes) → true
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT (similarity(vector, $q) > 0.5 AND cat = 'a') LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT (sim AND pred)");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&3));
    assert!(ids.contains(&4));
}

#[test]
fn test_not_compound_similarity_or_predicate_is_demorgan_distributed() {
    // `NOT (sim > 0.5 OR cat = 'b')` must distribute to
    // `sim <= 0.5 AND cat != 'b'`.
    //   id 1: sim=1.0 → sim<=0.5 false → false
    //   id 2: sim≈0.99 → sim<=0.5 false → false
    //   id 3: cat='b' → cat!='b' false → false
    //   id 4: cat='b' → cat!='b' false → false
    // Expected: 0 rows.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT (similarity(vector, $q) > 0.5 OR cat = 'b') LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT (sim OR pred)");
    assert_eq!(r.row_count(), 0);
}

#[test]
fn test_not_double_negation_simplifies() {
    // `NOT NOT (sim > 0.5)` must collapse to `sim > 0.5`, keeping ids 1 and 2.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT (NOT similarity(vector, $q) > 0.5) LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT NOT sim > 0.5");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
}

#[test]
fn test_not_nested_compound_with_similarity() {
    // `NOT (cat = 'a' OR (id = 3 AND sim > 0.5))`
    //   → `cat != 'a' AND (id != 3 OR sim <= 0.5)`
    //   id 1: cat='a' → cat!='a' false → false
    //   id 2: cat='a' → cat!='a' false → false
    //   id 3: cat!='a' (true) AND (id!=3 (false) OR sim<=0.5 (true, sim=0))
    //         → true AND (false OR true) → true
    //   id 4: cat!='a' (true) AND (id!=3 (true) OR sim<=0.5 (true))
    //         → true AND true → true
    // Expected: ids 3 and 4.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT (cat = 'a' OR (id = 3 AND similarity(vector, $q) > 0.5)) LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: deep nested NOT");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&3));
    assert!(ids.contains(&4));
}

#[test]
fn test_not_simple_predicate_without_similarity_still_correct() {
    // Non-regression: `NOT (cat = 'a' AND id = 1)` on a metadata-only
    // collection (no similarity at all) must still produce the correct
    // De Morgan expansion: `cat != 'a' OR id != 1`.
    //
    // Fixture: 3 rows with cats 'a', 'a', 'b' at ids 1, 2, 3.
    //   id 1 cat='a': cat!='a' false OR id!=1 false → false
    //   id 2 cat='a': cat!='a' false OR id!=1 true  → true
    //   id 3 cat='b': cat!='b' (true, since b!=a) OR id!=1 true → true
    // Expected: ids 2 and 3.
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("m").expect("test: create");
    execute(
        &mut db,
        "INSERT INTO m (id, cat) VALUES (1, 'a'), (2, 'a'), (3, 'b')",
        None,
    )
    .expect("test: seed");
    let r = execute(
        &mut db,
        "SELECT * FROM m WHERE NOT (cat = 'a' AND id = 1) LIMIT 10",
        None,
    )
    .expect("test: NOT (cat AND id)");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&2));
    assert!(ids.contains(&3));
}

// =========================================================================
// OR(stripped-leaf, predicate) collapses to "no post-filter" (finding G)
// =========================================================================
//
// These tests pin the semantics of `strip_condition_if` under `OR`. A
// branch stripped out is logically `true` (handled externally by the
// vector / similarity path). Therefore:
//   - `true AND x` = `x`         → residual is `x`
//   - `true OR x`  = `true`      → residual is None (no post-filter)
//
// The pre-fix behaviour collapsed `OR(None, Some(x))` to `Some(x)`, which
// turned "all rows (from NEAR) OR cat = 'a'" into a post-filter of just
// "cat = 'a'" — wrongly dropping rows that didn't match the predicate,
// even though they already passed the implicit vector branch.

#[test]
fn test_or_near_with_predicate_does_not_filter_non_matching_rows() {
    // `vector NEAR $q OR cat = 'a'`: semantically the NEAR branch matches
    // every row (with a score), so the OR is trivially satisfied. The
    // residual must not post-filter on `cat = 'a'`. All 4 rows survive.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE vector NEAR $q OR cat = 'a' LIMIT 4",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: OR near");
    assert_eq!(r.row_count(), 4, "OR branch must not drop non-'a' rows");
}

#[test]
fn test_or_similarity_with_predicate_does_not_filter_out_rows_below_threshold() {
    // `similarity(v, $q) > 0.5 OR cat = 'a'`:
    //   id 1: sim=1.0 (true) → true
    //   id 2: sim≈0.99 (true) → true
    //   id 3: cat='b', sim=0 → false OR false → false
    //   id 4: cat='b', sim=0 → false OR false → false
    // Expected: ids 1 and 2 (both match via similarity or cat=a).
    // This exercises evaluate_where_with_similarity's OR arm, not the
    // strip path — but it guards against a regression should the
    // similarity branch ever route through strip_similarity's residual.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.5 OR cat = 'a' LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: OR similarity");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
}

#[test]
fn test_and_near_with_predicate_still_filters_correctly() {
    // Non-regression: `vector NEAR $q AND cat = 'a' LIMIT 4` must still
    // restrict results to rows with cat='a' (ids 1 and 2). `true AND x`
    // collapses to `x`, so the residual is the cat predicate.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE vector NEAR $q AND cat = 'a' LIMIT 4",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: AND near");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
}

#[test]
fn test_and_similarity_with_predicate_still_filters_correctly() {
    // Non-regression: `similarity(v, $q) > 0.5 AND cat = 'a'` must still
    // restrict to rows matching both predicates. ids 1 and 2 pass.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.5 AND cat = 'a' LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: AND similarity");
    assert_eq!(r.row_count(), 2);
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
}

// =========================================================================
// Multiple similarity() conditions
// =========================================================================
//
// Each leaf is scored against its own query vector, as core's cascade
// filters: under AND every threshold must hold, and the row carries the
// first leaf's score. Under OR the query is refused, as in core.

#[test]
fn test_multiple_similarity_same_vector_is_accepted() {
    // Two similarity() predicates that reference the SAME param `$q`
    // must be accepted. Range predicate: keep rows with 0.5 < sim < 0.999.
    // id 1: sim=1.0 → NOT (sim < 0.999) → dropped
    // id 2: sim≈0.9939 → 0.5 < 0.9939 < 0.999 → kept
    // id 3 / id 4: sim=0 → NOT (sim > 0.5) → dropped
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q) > 0.5 AND similarity(vector, $q) < 0.999 LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: same-vector similarity range");
    assert_eq!(r.row_count(), 1);
    assert_eq!(r.row(0).expect("test: row").id(), 2);
}

#[test]
fn test_multiple_similarity_different_params_filter_in_cascade() {
    // q1 > 0.5 keeps ids 1 and 2; q2 > 0.05 keeps id 2 (≈0.110) only.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q1) > 0.5 AND similarity(vector, $q2) > 0.05 LIMIT 10",
        Some(r#"{"q1": [1.0, 0.0, 0.0, 0.0], "q2": [0.0, 1.0, 0.0, 0.0]}"#),
    )
    .expect("test: two similarity thresholds");
    assert_eq!(r.row_count(), 1);
    let row = r.row(0).expect("test: row");
    assert_eq!(row.id(), 2);
    assert!(
        (row.score() - 0.993_884).abs() < 1e-5,
        "first leaf's score, got {}",
        row.score()
    );
}

#[test]
fn test_multiple_similarity_different_params_returns_error_or() {
    // Under OR the query would be a union of vector searches: refused, as
    // core refuses it.
    let mut db = db_with_vectors();
    let err = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, $q1) > 0.5 OR similarity(vector, $q2) > 0.5 LIMIT 10",
        Some(r#"{"q1": [1.0, 0.0, 0.0, 0.0], "q2": [0.0, 1.0, 0.0, 0.0]}"#),
    );
    assert!(err.is_err());
    assert!(err
        .expect_err("test: err")
        .to_string()
        .contains("Multiple similarity()"));
}

#[test]
fn test_multiple_similarity_same_literal_vector_is_accepted() {
    // Two similarity() predicates referencing the SAME literal vector
    // must be accepted (identity of the VectorExpr is what matters, not
    // param vs. literal).
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, [1.0, 0.0, 0.0, 0.0]) > 0.5 AND similarity(vector, [1.0, 0.0, 0.0, 0.0]) < 0.999 LIMIT 10",
        None,
    )
    .expect("test: same-literal similarity range");
    assert_eq!(r.row_count(), 1);
    assert_eq!(r.row(0).expect("test: row").id(), 2);
}

#[test]
fn test_multiple_similarity_different_literals_filter_in_cascade() {
    // [1,0,0,0] > 0.5 keeps ids 1 and 2; [0,1,0,0] < 0.05 keeps id 1.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE similarity(vector, [1.0, 0.0, 0.0, 0.0]) > 0.5 AND similarity(vector, [0.0, 1.0, 0.0, 0.0]) < 0.05 LIMIT 10",
        None,
    )
    .expect("test: two literal thresholds");
    assert_eq!(r.row_count(), 1);
    assert_eq!(r.row(0).expect("test: row").id(), 1);
}

// =========================================================================
// NOT over compound VectorSearch (finding I) — strip_vector_search
// De-Morgan-normalization symmetry with strip_similarity
// =========================================================================
//
// `strip_similarity` normalizes with `push_not_inward` BEFORE stripping so
// a compound `NOT (sim > 0.5 OR cat = 'a')` residual becomes
// `sim <= 0.5 AND cat != 'a'` — the similarity leaf is stripped out and
// the cat predicate survives with its negation preserved.
//
// `strip_vector_search` now applies the same normalization. Without it,
// `NOT (vector NEAR $q OR cat = 'a')` recursed directly under the NOT →
// under the OR → stripped the VectorSearch → `combine_after_strip` collapsed
// the OR to `None` (finding G: `true OR x = true`) → the NOT arm mapped
// `None` to `None` → `WhereFilters.normalized` was `None` → every scanned
// row silently passed the post-filter. Symmetric fix: normalize first,
// rewrite `Not(Or(VS, pred))` to `And(Not(VS), flip(pred))`, then strip
// only bare `VectorSearch` leaves so the surviving `flip(pred)` side
// correctly post-filters.
//
// Semantic convention: a branch stripped out is logically `true` (the
// external NEAR path accepts every row with a score). This applies to
// bare `VectorSearch` AND to `Not(VectorSearch)` sub-branches — the latter
// collapses to `None` via the `Not` arm of `strip_condition_if` since
// `strip(VS)` is `None` and `.map(|c| Not(c))` on `None` stays `None`.
// That keeps the fix symmetric with `strip_similarity` and produces an
// internally consistent `¬VS = true` model across every NOT compound.
//
// Fixture: 4 rows from `db_with_vectors()` (2 cat='a', 2 cat='b').

#[test]
fn test_not_or_vector_near_and_predicate_returns_correct_rows() {
    // `NOT (vector NEAR $q OR cat = 'a')` — the bug finding I targets.
    // Pre-fix: None residual, every row passes → 4 rows (WRONG).
    // Post-fix: push_not_inward rewrites to `Not(VS) AND cat != 'a'`;
    // strip removes the `Not(VS)` branch (externally true), leaving
    // `cat != 'a'` as residual. Rows with cat='b' (ids 3, 4) survive.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT (vector NEAR $q OR cat = 'a') LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT (NEAR OR pred)");
    assert_eq!(
        r.row_count(),
        2,
        "residual must be `cat != 'a'` after De Morgan + strip"
    );
    let ids: Vec<u64> = (0..r.row_count() as usize)
        .map(|i| r.row(i).expect("test: row").id())
        .collect();
    assert!(ids.contains(&3));
    assert!(ids.contains(&4));
}

#[test]
fn test_not_and_vector_near_and_predicate_returns_all_rows() {
    // `NOT (vector NEAR $q AND cat = 'a')` — symmetric case. Under the
    // `¬VS = true` convention (stripped branches are externally true):
    //   push_not_inward → `Not(VS) OR cat != 'a'`
    //   strip           → `None OR cat != 'a'` (None side)
    //   combine Or      → `None` (finding G: `true OR x = true`)
    // Residual is `None`, no post-filter, all 4 scored rows survive.
    //
    // This is an intentional semantic shift from the pre-fix behaviour
    // (which accidentally returned 2 rows via an asymmetric strip path
    // that skipped push_not_inward). Post-fix is internally consistent
    // with case 1 above and with `strip_similarity`'s Or-collapse rule.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT (vector NEAR $q AND cat = 'a') LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT (NEAR AND pred)");
    assert_eq!(
        r.row_count(),
        4,
        "NOT (VS AND pred) under ¬VS=true collapses to true → all rows"
    );
}

#[test]
fn test_not_vector_near_bare_returns_all_rows() {
    // `NOT (vector NEAR $q)` — bare NOT over a single VectorSearch leaf.
    // `push_not_inward` keeps `Not(VS)` unchanged (VS has no negation
    // flag in the logic module). `strip_vector_search` then sees
    // `Not(VS)`: recurses into VS (stripped → None), `.map(|c| Not(c))`
    // on None stays None. Residual is None; every scored row passes.
    //
    // This pins the `¬VS = true` convention at the leaf level and
    // guards against a future refactor silently switching to `¬VS = false`.
    let mut db = db_with_vectors();
    let r = execute(
        &mut db,
        "SELECT * FROM vecs WHERE NOT (vector NEAR $q) LIMIT 10",
        Some(r#"{"q": [1.0, 0.0, 0.0, 0.0]}"#),
    )
    .expect("test: NOT (NEAR)");
    assert_eq!(
        r.row_count(),
        4,
        "bare NOT (VS) collapses residual to None under ¬VS=true"
    );
}
