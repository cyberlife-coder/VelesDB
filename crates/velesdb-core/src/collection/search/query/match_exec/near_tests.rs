//! `vector NEAR` in a MATCH `WHERE` ranks the nodes the pattern matches.
//!
//! It used to read TRUE: `MATCH (d:Doc) WHERE vector NEAR $q RETURN d
//! LIMIT 2` returned two nodes in scan order whatever `$q` held, and an
//! unbound `$q` passed without a word.

use crate::collection::types::Collection;
use crate::error::Error;
use crate::guardrails::{GuardRailViolation, GuardRails, QueryLimits};
use crate::point::Point;
use crate::velesql::{MatchClause, Parser};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;

/// Five `Doc` nodes on the unit circle, id 1 at 0° up to id 5 at 90°, and a
/// `Tag` node 6 between them: cosine similarity to `[1, 0]` falls with the id.
fn docs(dir: &TempDir) -> Collection {
    let col = Collection::create(
        dir.path().join("docs"),
        2,
        crate::distance::DistanceMetric::Cosine,
    )
    .expect("test: create collection");
    let mut points: Vec<Point> = (1..=5_u16)
        .map(|id| {
            let angle = f32::from(id - 1) * std::f32::consts::FRAC_PI_8;
            let category = if id % 2 == 0 { "tech" } else { "art" };
            Point::new(
                u64::from(id),
                vec![angle.cos(), angle.sin()],
                Some(json!({ "_labels": ["Doc"], "category": category, "rank": id })),
            )
        })
        .collect();
    points.push(Point::new(
        6,
        vec![0.9, 0.1],
        Some(json!({ "_labels": ["Tag"], "rank": 6 })),
    ));
    col.upsert(points).expect("test: upsert");
    col
}

fn clause(statement: &str) -> MatchClause {
    Parser::parse(statement)
        .expect("test: parse")
        .match_clause
        .expect("test: a MATCH statement")
}

fn params(q: [f32; 2]) -> HashMap<String, serde_json::Value> {
    HashMap::from([("q".to_string(), json!(q))])
}

fn ids(col: &Collection, statement: &str, q: [f32; 2]) -> Vec<u64> {
    col.execute_query_str(statement, &params(q))
        .unwrap_or_else(|err| panic!("test: `{statement}` runs: {err}"))
        .iter()
        .map(|row| row.point.id)
        .collect()
}

const TOP3: &str = "MATCH (d:Doc) WHERE vector NEAR $q RETURN d LIMIT 3";

#[test]
fn test_near_ranks_the_matched_nodes_by_their_vector() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);

    assert_eq!(ids(&col, TOP3, [1.0, 0.0]), vec![1, 2, 3]);
    assert_eq!(
        ids(&col, TOP3, [0.0, 1.0]),
        vec![5, 4, 3],
        "another vector ranks other nodes first: the NEAR decides"
    );
}

#[test]
fn test_near_rows_carry_their_similarity_as_the_score() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);

    let rows = col
        .execute_query_str(TOP3, &params([1.0, 0.0]))
        .expect("test: the query runs");

    assert!((rows[0].score - 1.0).abs() < 1e-5, "{}", rows[0].score);
    assert!(rows.windows(2).all(|pair| pair[0].score >= pair[1].score));
}

#[test]
fn test_near_ranks_only_the_rows_the_pattern_and_the_filter_keep() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);

    // Node 6 (a Tag) is nearer to [1, 0] than doc 2, and the label keeps it out.
    assert_eq!(
        ids(
            &col,
            "MATCH (d:Doc) WHERE vector NEAR $q RETURN d",
            [1.0, 0.0]
        ),
        vec![1, 2, 3, 4, 5]
    );
    assert_eq!(
        ids(
            &col,
            "MATCH (d:Doc) WHERE d.category = 'tech' AND vector NEAR $q RETURN d",
            [0.0, 1.0]
        ),
        vec![4, 2]
    );
}

#[test]
fn test_return_order_by_overrides_the_score_order_before_limit() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);

    assert_eq!(
        ids(
            &col,
            "MATCH (d:Doc) WHERE vector NEAR $q RETURN d ORDER BY d.rank DESC LIMIT 2",
            [1.0, 0.0]
        ),
        vec![5, 4]
    );
}

#[test]
fn test_the_direct_match_entry_points_rank_too() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);
    let clause = clause(TOP3);
    let node_ids = |rows: Vec<super::MatchResult>| -> Vec<u64> {
        rows.iter().map(|row| row.node_id).collect()
    };

    let rows = col
        .execute_match(&clause, &params([0.0, 1.0]))
        .expect("test: execute_match runs");
    assert!(rows[0]
        .score
        .is_some_and(|score| (score - 1.0).abs() < 1e-5));
    assert_eq!(node_ids(rows), vec![5, 4, 3]);

    let ordered = col
        .match_query_ordered(&clause, &params([0.0, 1.0]))
        .expect("test: match_query_ordered runs");
    assert_eq!(node_ids(ordered), vec![5, 4, 3]);
}

#[test]
fn test_an_unbound_or_wrong_sized_near_vector_is_refused() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);

    let unbound = col
        .execute_query_str(TOP3, &HashMap::new())
        .expect_err("an unbound $q must not read TRUE");
    assert_eq!(unbound.code(), "VELES-038", "{unbound}");

    let wrong_size = HashMap::from([("q".to_string(), json!([1.0, 0.0, 0.0]))]);
    let mismatch = col
        .execute_query_str(TOP3, &wrong_size)
        .expect_err("a three-component vector cannot score two-component nodes");
    assert_eq!(mismatch.code(), "VELES-004", "{mismatch}");
}

#[test]
fn test_a_vector_predicate_a_match_cannot_run_is_v021_on_every_entry_point() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);
    let statement = "MATCH (d:Doc) WHERE vector NEAR $q OR d.rank > 3 RETURN d";
    let clause = clause(statement);
    let q = params([1.0, 0.0]);

    let refusals = [
        col.execute_query_str(statement, &q).map(|_| ()),
        col.execute_match(&clause, &q).map(|_| ()),
        col.match_query_ordered(&clause, &q).map(|_| ()),
        col.execute_match_with_similarity(&clause, &[1.0, 0.0], None, &q)
            .map(|_| ()),
    ];
    for refusal in refusals {
        let err = refusal.expect_err("a NEAR under OR must be refused");
        assert_eq!(err.code(), "VELES-010", "{err}");
        assert!(err.to_string().contains("[V021]"), "{err}");
    }
}

#[test]
fn test_a_request_vector_beside_a_near_is_refused() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = docs(&dir);

    let err = col
        .execute_match_with_similarity(&clause(TOP3), &[1.0, 0.0], None, &params([0.0, 1.0]))
        .expect_err("two rankings for one row set");

    assert!(
        err.to_string().contains("each would rank the rows"),
        "{err}"
    );
}

/// The NEAR scores every node the pattern matches — nothing is served from
/// the vector index — so the cardinality guard-rail bounds it.
#[test]
fn test_the_ranked_scan_is_bounded_by_the_cardinality_guard_rail() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut col = docs(&dir);
    col.runtime.guard_rails = Arc::new(GuardRails::with_limits(QueryLimits {
        max_cardinality: 3,
        ..QueryLimits::default()
    }));

    let err = col
        .execute_query_str(TOP3, &params([1.0, 0.0]))
        .expect_err("five Doc nodes are past a bound of three");

    let expected = Error::from(GuardRailViolation::CardinalityExceeded { max: 3, actual: 4 });
    assert_eq!(err.code(), "VELES-027");
    assert_eq!(err.to_string(), expected.to_string());
}

/// On a graph collection a node may hold a payload and no vector: the
/// pattern matches it, the NEAR has nothing to score it by, and it is no row
/// of the ranking (and no error).
#[test]
fn test_a_node_without_a_vector_is_no_row_of_the_ranking() {
    let dir = TempDir::new().expect("test: temp dir");
    let col = Collection::create_graph_collection(
        dir.path().to_path_buf(),
        "kg",
        crate::collection::graph::GraphSchema::schemaless(),
        Some(2),
        crate::distance::DistanceMetric::Cosine,
    )
    .expect("test: graph collection");
    col.upsert(vec![
        Point::new(1, vec![1.0, 0.0], Some(json!({ "_labels": ["Doc"] }))),
        Point::new(2, vec![0.0, 1.0], Some(json!({ "_labels": ["Doc"] }))),
    ])
    .expect("test: nodes with a vector");
    col.store_node_payload(3, &json!({ "_labels": ["Doc"] }))
        .expect("test: a node without a vector");

    let matched = ids(&col, "MATCH (d:Doc) RETURN d", [0.0, 1.0]);
    assert_eq!(matched, vec![1, 2, 3], "the pattern matches all three");
    let ranked = ids(
        &col,
        "MATCH (d:Doc) WHERE vector NEAR $q RETURN d",
        [0.0, 1.0],
    );
    assert_eq!(ranked, vec![2, 1], "node 3 has no vector to rank by");
}
