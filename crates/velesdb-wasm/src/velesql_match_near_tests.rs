//! BDD scenarios: `vector NEAR` in a browser MATCH, with core's semantics.
//!
//! The WHERE of a MATCH read a `vector NEAR` as TRUE: `MATCH (d:Doc) WHERE
//! vector NEAR $v RETURN d LIMIT 2` returned two nodes in walk order,
//! whatever `$v`. Core's rule (`velesdb_core::velesql::match_near`) now
//! decides, here as in core: one AND-required `NEAR` over a one-node pattern
//! ranks the nodes, and every other vector predicate is `V021`.

use serde_json::json;

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;
use crate::velesql_match_core::{execute_match_rows, MatchScoring};

const PARAMS: &str = r#"{"_collection": "kg", "v": [1.0, 0.0]}"#;

/// `kg` (cosine): docs 1 (`[0.6, 0.8]`), 2 (`[0.8, 0.6]`), 3 (`[1, 0]`) and
/// the tag 9 (`[1, 0]`); cosine to `[1, 0]`: 0.6, 0.8, 1.0. Ids ascend
/// against the similarity order, so walk order cannot pass for a ranking.
fn kg() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_collection("kg", 2, "cosine")
        .expect("test: create kg");
    let store = db.get_shared_store("kg").expect("test: kg store");
    let points: [(u64, [f32; 2], &str); 4] = [
        (1, [0.6, 0.8], "Doc"),
        (2, [0.8, 0.6], "Doc"),
        (3, [1.0, 0.0], "Doc"),
        (9, [1.0, 0.0], "Tag"),
    ];
    for (id, vector, label) in points {
        crate::store_insert::insert_with_payload(
            &mut store.borrow_mut(),
            id,
            &vector,
            Some(json!({"_labels": [label], "rank": id})),
        );
    }
    db
}

/// Each row's node id and score, in order.
fn ranked(db: &mut DatabaseInner, sql: &str) -> Vec<(u64, f32)> {
    let result = execute(db, sql, Some(PARAMS)).expect("test: MATCH");
    result
        .rows_ref()
        .iter()
        .map(|row| (row.id(), row.score()))
        .collect()
}

fn ids(rows: &[(u64, f32)]) -> Vec<u64> {
    rows.iter().map(|(id, _)| *id).collect()
}

fn refusal(db: &mut DatabaseInner, sql: &str) -> String {
    execute(db, sql, Some(PARAMS))
        .err()
        .unwrap_or_else(|| panic!("accepted: {sql}"))
        .to_string()
}

#[test]
fn a_near_ranks_the_nodes_the_pattern_matches() {
    let mut db = kg();
    let rows = ranked(
        &mut db,
        "MATCH (d:Doc) WHERE vector NEAR $v RETURN d LIMIT 2",
    );
    assert_eq!(ids(&rows), [3, 2], "best first, not walk order");
    assert!((rows[0].1 - 1.0).abs() < 1e-4 && (rows[1].1 - 0.8).abs() < 1e-4);
}

#[test]
fn the_rest_of_the_where_filters_the_ranked_rows() {
    let mut db = kg();
    let rows = ranked(
        &mut db,
        "MATCH (d:Doc) WHERE vector NEAR $v AND d.rank < 3 RETURN d",
    );
    assert_eq!(ids(&rows), [2, 1]);
}

#[test]
fn a_return_order_by_overrides_the_score_order() {
    let mut db = kg();
    let rows = ranked(
        &mut db,
        "MATCH (d:Doc) WHERE vector NEAR $v RETURN d ORDER BY d.rank ASC",
    );
    assert_eq!(ids(&rows), [1, 2, 3]);
    assert!((rows[0].1 - 0.6).abs() < 1e-4, "each row keeps its score");
}

/// A pattern of one node has a row per matching node, named or not, as in
/// core; the executor kept a single row for every unnamed node.
#[test]
fn an_unnamed_node_has_a_row_per_matching_node() {
    let mut db = kg();
    let rows = ranked(&mut db, "MATCH (:Doc) RETURN *");
    assert_eq!(rows.len(), 3);
    let rows = ranked(
        &mut db,
        "MATCH (:Doc) WHERE vector NEAR $v RETURN * LIMIT 2",
    );
    assert_eq!(ids(&rows), [3, 2]);
}

#[test]
fn a_node_without_a_vector_is_not_ranked() {
    let mut db = kg();
    execute(
        &mut db,
        "INSERT NODE INTO kg (id = 7, payload = '{\"_labels\": [\"Doc\"]}')",
        None,
    )
    .expect("test: graph-only node");
    let rows = ranked(&mut db, "MATCH (d:Doc) WHERE vector NEAR $v RETURN d");
    assert_eq!(ids(&rows), [3, 2, 1]);
}

#[test]
fn a_vector_predicate_no_match_runs_is_v021() {
    let mut db = kg();
    for sql in [
        "MATCH (d:Doc) WHERE vector NEAR $v OR d.rank < 3 RETURN d",
        "MATCH (d:Doc) WHERE NOT (vector NEAR $v) RETURN d",
        "MATCH (d:Doc) WHERE vector NEAR $v AND vector NEAR $v RETURN d",
        "MATCH (a)-[:WROTE]->(d:Doc) WHERE vector NEAR $v RETURN d",
        "MATCH (d:Doc) WHERE vector NEAR $v AND similarity(d.vector, $v) > 0.5 RETURN d",
        "MATCH (d:Doc) WHERE vector NEAR_FUSED [$v, $v] USING FUSION 'rrf' RETURN d",
        "MATCH (d:Doc) WHERE vector SPARSE_NEAR $s RETURN d",
    ] {
        let message = refusal(&mut db, sql);
        assert!(message.contains("[V021]"), "{sql}: {message}");
    }
}

#[test]
fn an_unbound_or_mis_sized_near_vector_is_refused_before_the_walk() {
    let mut db = kg();
    let unbound = refusal(
        &mut db,
        "MATCH (d:Nope) WHERE vector NEAR $missing RETURN d",
    );
    assert!(unbound.contains("VELES-038"), "{unbound}");
    let sized = execute(
        &mut db,
        "MATCH (d:Nope) WHERE vector NEAR $v RETURN d",
        Some(r#"{"_collection": "kg", "v": [1.0, 0.0, 0.0]}"#),
    )
    .expect_err("a vector of another dimension is refused")
    .to_string();
    assert!(sized.contains("VELES-004"), "{sized}");
}

/// A request vector and a NEAR would each rank the rows: refused, as core's
/// `execute_match_with_similarity` refuses it.
#[test]
fn a_request_vector_beside_a_near_is_refused() {
    let mut db = kg();
    let err = execute_match_rows(
        &mut db,
        "MATCH (d:Doc) WHERE vector NEAR $v RETURN d",
        Some(PARAMS),
        MatchScoring::from_request(Some(vec![1.0, 0.0]), None).expect("test: scoring"),
    )
    .expect_err("two rankings are refused")
    .to_string();
    assert!(err.contains("each would rank the rows"), "{err}");
}
