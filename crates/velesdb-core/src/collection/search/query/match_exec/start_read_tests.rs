//! What a walk reads of its start nodes: whether each has expired, and
//! nothing it keeps for the ones that end in no row.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::sources::MatchSources;
use super::{MatchCall, MatchResult, MatchStorageGuards, RowOrder, StartNodes};
use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::velesql::{MatchClause, Parser};
use crate::DistanceMetric;

const NODES: u64 = 50;

/// `NODES` nodes, an edge from 1 to 2 and one from 3 to 4.
fn graph(dir: &std::path::Path) -> Collection {
    let schema = GraphSchema::schemaless();
    let metric = DistanceMetric::Euclidean;
    let graph = Collection::create_graph_collection(dir.join("g"), "g", schema, Some(2), metric)
        .expect("test: graph");
    store(&graph, 1..=NODES, &json!({ "_labels": ["L"], "k": 1 }));
    for (id, from) in [(1, 1), (2, 3)] {
        let edge = GraphEdge::new(id, from, from + 1, "NEXT").expect("test: edge");
        graph.add_edge(edge).expect("test: add edge");
    }
    graph
}

fn store(graph: &Collection, ids: impl Iterator<Item = u64>, payload: &Value) {
    let point = |id| crate::Point::new(id, vec![1.0, 0.0], Some(payload.clone()));
    graph.upsert(ids.map(point)).expect("test: nodes");
}

fn clause(sql: &str) -> MatchClause {
    let query = Parser::parse(sql).expect("test: parse");
    query.match_clause.expect("test: a MATCH")
}

/// What `then` makes of the rows of `sql` and of what its walk read.
fn walked<T>(
    graph: &Collection,
    sql: &str,
    annotated: &Collection,
    then: impl FnOnce(Vec<MatchResult>, &MatchStorageGuards<'_>) -> T,
) -> T {
    let (clause, params) = (clause(sql), HashMap::new());
    let sources =
        MatchSources::for_clause(&clause, |_| Ok(annotated.clone())).expect("test: sources");
    let call = MatchCall {
        clause: &clause,
        params: &params,
        ctx: None,
        sources: &sources,
    };
    graph
        .walk_then(&call, StartNodes::Scan, RowOrder::Clause, |rows, guards| {
            Ok(then(rows, guards))
        })
        .expect("test: walk")
}

/// How many rows `sql` finds, and how many payloads its walk keeps, annotated
/// or not.
fn rows_and_kept(graph: &Collection, sql: &str) -> (usize, usize) {
    walked(graph, sql, graph, |rows, guards| {
        let memo = &guards.payload_memo;
        let kept = memo.cache.borrow().len() + memo.united.borrow().len();
        (rows.len(), kept)
    })
}

#[test]
fn a_walk_keeps_no_payload_of_a_start_that_ends_in_no_row() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    for (sql, expected) in [
        ("MATCH (a)-[:NEXT]->(b) RETURN b", (2, 4)),
        ("MATCH (a:L)-[:NEXT]->(b) RETURN b", (2, 4)),
        ("MATCH (a)<-[:NEXT]-(b) RETURN b", (2, 4)),
        ("MATCH (a)-[:NONE]->(b) RETURN b", (0, 0)),
        ("MATCH (a)-[:NEXT*0..1]->(b) WHERE b.k = 2 RETURN b", (0, 2)),
        ("MATCH (n) WHERE n.k = 2 RETURN n", (0, 0)),
        ("MATCH (n:L@g) WHERE n.k = 2 RETURN n", (0, 0)),
        ("MATCH (n) RETURN n LIMIT 3", (3, 3)),
    ] {
        assert_eq!(rows_and_kept(&graph, sql), expected, "{sql}");
    }
}

#[test]
fn an_expired_start_is_no_node_the_walk_visited() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    store(
        &graph,
        1..=2,
        &json!({ "_labels": ["L"], "_veles_expires_at": 1 }),
    );
    for (sql, rows, visited) in [
        ("MATCH (n) RETURN n", NODES - 2, NODES - 2),
        ("MATCH (n:L) RETURN n", NODES - 2, NODES - 2),
        ("MATCH (n:L) WHERE n.id = 4 RETURN n", 1, 1),
        // Node 3, node 4 at the end of its edge and as a start of its own.
        ("MATCH (a)-[:NEXT]->(b) RETURN a, b", 1, 3),
        (
            "MATCH (a)-[:NEXT*0..1]->(b) RETURN a, b",
            NODES - 1,
            NODES - 1,
        ),
    ] {
        let ctx = graph.runtime.guard_rails.create_context();
        let found = graph
            .execute_match_with_context(&clause(sql), &HashMap::new(), Some(&ctx))
            .expect("test: match");
        assert_eq!(found.len() as u64, rows, "{sql}");
        assert_eq!(ctx.traversal_nodes_visited(), visited, "{sql}");
    }
}

/// An annotated point is read by the clock of the walk, as `get` reads it.
#[test]
fn an_expired_point_of_an_annotated_collection_lends_no_property() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    let prices = Collection::create(dir.path().join("p"), 2, DistanceMetric::Euclidean)
        .expect("test: prices");
    store(&prices, 1..=1, &json!({ "price": 9 }));
    store(
        &prices,
        2..=2,
        &json!({ "price": 9, "_veles_expires_at": 1 }),
    );
    for sql in [
        "MATCH (n:L@prices) WHERE n.price = 9 RETURN n",
        "MATCH (n:L@prices {price: 9}) RETURN n",
    ] {
        let nodes: Vec<u64> = walked(&graph, sql, &prices, |rows, _| {
            rows.iter().map(|row| row.node_id).collect()
        });
        assert_eq!(nodes, [1], "{sql}");
    }
}
