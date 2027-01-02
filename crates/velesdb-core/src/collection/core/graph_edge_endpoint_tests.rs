//! Tests for the edge-endpoint check of `graph_api.rs`: an endpoint is a
//! stored node — an id with a vector, a payload or both — on every kind of
//! collection, in both schema modes, and `node_is_stored` answers the same
//! question.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;

use crate::collection::graph::{EdgeType, GraphEdge, GraphSchema, NodeType};
use crate::collection::Collection;
use crate::distance::DistanceMetric;
use crate::error::{Error, Result};
use crate::point::Point;

/// A graph whose nodes carry 2-d embeddings.
fn embedded_graph(schema: GraphSchema) -> (TempDir, Collection) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Collection::create_graph_collection(
        PathBuf::from(dir.path()),
        "g",
        schema,
        Some(2),
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    (dir, graph)
}

/// A strict schema: `Person` nodes, `KNOWS` edges between them.
fn person_schema() -> GraphSchema {
    GraphSchema::new()
        .with_node_type(NodeType::new("Person"))
        .with_edge_type(EdgeType::new("KNOWS", "Person", "Person"))
}

fn knows(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "KNOWS").expect("test: edge")
}

/// Writes node `id` with an embedding and no payload, and checks that it is
/// the node the rest of the test means: read by `get`, without a payload.
fn embed_without_payload(collection: &Collection, id: u64) {
    collection
        .upsert([Point::new(id, vec![1.0, 0.0], None)])
        .expect("test: the payloadless upsert");
    let read = collection.get(&[id]).expect("test: read").pop().flatten();
    assert!(
        read.is_some_and(|point| point.payload.is_none() && !point.vector.is_empty()),
        "node {id} is read with its embedding and no payload"
    );
    assert!(
        collection
            .get_node_payload(id)
            .expect("test: payload read")
            .is_none(),
        "node {id} stores no payload"
    );
}

fn assert_node_not_found<T: std::fmt::Debug>(result: Result<T>, expected: u64) {
    match result {
        Err(Error::NodeNotFound(id)) => assert_eq!(id, expected),
        other => panic!("expected NodeNotFound({expected}), got {other:?}"),
    }
}

/// An embedding-only node is a node `get` returns and `len` counts, so it is
/// an edge endpoint: fresh, or a node an upsert rewrote without its payload.
#[test]
fn add_edge_accepts_embedding_only_endpoints() {
    let (_dir, graph) = embedded_graph(GraphSchema::schemaless());
    graph
        .store_node_payload(7, &json!({"name": "rewritten"}))
        .expect("test: payload");
    embed_without_payload(&graph, 7);
    embed_without_payload(&graph, 8);
    assert_eq!(graph.len(), 2, "both nodes are counted");

    graph
        .add_edge(knows(1, 7, 8))
        .expect("an edge between two stored nodes");

    assert_eq!(graph.edge_count(), 1);
    assert_eq!(graph.get_outgoing_edges(7).len(), 1);
}

#[test]
fn add_edges_batch_accepts_embedding_only_endpoints() {
    let (_dir, graph) = embedded_graph(GraphSchema::schemaless());
    embed_without_payload(&graph, 7);
    embed_without_payload(&graph, 8);
    graph
        .store_node_payload(9, &json!({}))
        .expect("test: payload");

    let added = graph
        .add_edges_batch(vec![knows(1, 7, 8), knows(2, 8, 9), knows(3, 9, 7)])
        .expect("a batch between stored nodes");

    assert_eq!(added, 3);
    assert_eq!(graph.edge_count(), 3);
}

/// `node_is_stored` is the endpoint check asked of one id: a vector, a
/// payload or both, expired or not; nothing stored, or a deleted node, is
/// none.
#[test]
fn node_is_stored_answers_for_a_vector_a_payload_or_both() {
    let (_dir, graph) = embedded_graph(GraphSchema::schemaless());
    embed_without_payload(&graph, 1);
    graph
        .store_node_payload(2, &json!({"name": "payload only"}))
        .expect("test: payload");
    graph
        .upsert([Point::new(3, vec![0.0, 1.0], Some(json!({"name": "both"})))])
        .expect("test: both");
    graph
        .store_node_payload(4, &json!({crate::collection::EXPIRES_AT_KEY: 1}))
        .expect("test: expired");
    assert!(
        graph
            .get(&[4])
            .expect("test: read")
            .pop()
            .flatten()
            .is_none(),
        "a read hides the expired node"
    );

    for id in 1..=4 {
        assert!(graph.node_is_stored(id), "node {id} is stored");
    }
    assert!(!graph.node_is_stored(5), "nothing is stored under 5");

    graph.delete(&[1, 2]).expect("test: delete");
    assert!(!graph.node_is_stored(1), "the deleted embedding-only node");
    assert!(!graph.node_is_stored(2), "the deleted payload-only node");
}

/// An id neither store holds is no endpoint, of one edge or of a batch,
/// and the refusal writes nothing.
#[test]
fn an_id_stored_nowhere_is_no_endpoint() {
    let (_dir, graph) = embedded_graph(GraphSchema::schemaless());
    embed_without_payload(&graph, 7);

    assert_node_not_found(graph.add_edge(knows(1, 7, 9)), 9);
    assert_node_not_found(graph.add_edge(knows(2, 9, 7)), 9);
    assert_node_not_found(
        graph.add_edges_batch(vec![knows(3, 7, 7), knows(4, 7, 9)]),
        9,
    );
    assert_eq!(graph.edge_count(), 0, "a refused write leaves no edge");
}

/// A strict schema types an endpoint by its `_labels`: a stored node without
/// any — an embedding-only one included — is a schema violation, and only an
/// id stored nowhere is a missing node.
#[test]
fn strict_schema_tells_an_untyped_endpoint_from_a_missing_one() {
    let (_dir, graph) = embedded_graph(person_schema());
    graph
        .upsert([Point::new(
            1,
            vec![1.0, 0.0],
            Some(json!({"_labels": ["Person"]})),
        )])
        .expect("test: a typed node");
    embed_without_payload(&graph, 2);

    for edge in [knows(1, 1, 2), knows(2, 2, 1)] {
        let refused = graph.add_edge(edge);
        assert!(
            matches!(&refused, Err(Error::SchemaValidation(reason)) if reason.contains("'_labels'")),
            "an embedding-only endpoint carries no type: {refused:?}"
        );
    }
    assert_node_not_found(graph.add_edge(knows(3, 1, 9)), 9);
    assert_node_not_found(graph.add_edges_batch(vec![knows(4, 9, 1)]), 9);
    assert_eq!(graph.edge_count(), 0);

    graph
        .add_edge(knows(5, 1, 1))
        .expect("an edge between typed nodes");
}

/// A vector collection's row is its vector, with or without a payload, and
/// it relates as any other row: agent-memory relations are edges on vector
/// collections. A payload stored for an id without a vector stays the
/// endpoint `store_node_payload` documents.
#[test]
fn a_vector_collection_row_without_a_payload_is_an_endpoint() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let vectors = Collection::create(PathBuf::from(dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: vector collection");
    embed_without_payload(&vectors, 1);
    embed_without_payload(&vectors, 2);
    vectors
        .store_node_payload(3, &json!({}))
        .expect("test: an endpoint payload");

    vectors.add_edge(knows(1, 1, 2)).expect("row to row");
    vectors.add_edge(knows(2, 2, 3)).expect("row to payload");
    assert_node_not_found(vectors.add_edge(knows(3, 1, 9)), 9);
    assert!(vectors.node_is_stored(1) && vectors.node_is_stored(3));
    assert!(!vectors.node_is_stored(9));

    vectors.delete(&[2]).expect("test: delete");
    assert_eq!(vectors.edge_count(), 0, "a deleted row takes its edges");
}

/// Writes `edge` through `add_edges_batch` (`batch`) or `add_edge`.
fn write_edge(collection: &Collection, edge: GraphEdge, batch: bool) -> Result<()> {
    if batch {
        collection.add_edges_batch(vec![edge]).map(|_| ())
    } else {
        collection.add_edge(edge)
    }
}

/// One round of the race: an edge write between embedding-only nodes parks
/// on the edge WAL lock, which this thread holds, between its endpoint check
/// and its write; endpoint 1 is then deleted. Answers whether the delete
/// finished while the write was parked — or `None` when the writer was
/// scheduled after the delete and found its endpoint gone, a round that
/// raced nothing.
fn delete_racing_a_parked_edge_write(batch: bool) -> Option<bool> {
    let (_dir, graph) = embedded_graph(GraphSchema::schemaless());
    embed_without_payload(&graph, 1);
    embed_without_payload(&graph, 2);
    let graph = Arc::new(graph);

    let wal_guard = graph.graph.edge_wal_lock.lock();
    let (started, writer_started) = std::sync::mpsc::channel::<()>();
    let writer = {
        let graph = Arc::clone(&graph);
        std::thread::spawn(move || {
            started.send(()).ok();
            write_edge(&graph, knows(1, 1, 2), batch)
        })
    };
    writer_started.recv().expect("test: writer started");
    std::thread::sleep(Duration::from_millis(30));

    let (finished, delete_done) = std::sync::mpsc::channel::<()>();
    let deleter = {
        let graph = Arc::clone(&graph);
        std::thread::spawn(move || {
            graph.delete(&[1]).expect("test: delete");
            finished.send(()).ok();
        })
    };
    let raced_ahead = delete_done.recv_timeout(Duration::from_millis(300)).is_ok();

    drop(wal_guard);
    let written = writer.join().expect("test: writer");
    deleter.join().expect("test: deleter");
    if matches!(written, Err(Error::NodeNotFound(1))) {
        return None;
    }
    written.expect("the edge was checked against stored nodes");

    assert!(!graph.node_is_stored(1), "batch={batch}: the node is gone");
    assert!(
        !graph.edge_exists(1),
        "batch={batch}: the delete's cascade removed the edge"
    );
    Some(raced_ahead)
}

/// Deleting an embedding-only endpoint waits for an edge write that checked
/// it: the write holds its storage read guards until the edge is applied, so
/// the delete's cascade finds the edge.
#[test]
fn a_delete_of_an_embedding_only_endpoint_waits_for_the_edge_write() {
    for batch in [false, true] {
        let raced_ahead = (0..20)
            .find_map(|_| delete_racing_a_parked_edge_write(batch))
            .expect("test: the edge write got ahead of the delete in one round");
        assert!(
            !raced_ahead,
            "batch={batch}: the delete waits for the edge write"
        );
    }
}
