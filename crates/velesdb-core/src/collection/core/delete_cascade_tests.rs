//! A delete and the edges and sparse vectors of what it deletes: the edges
//! go first and the sparse vectors last, both under the delete's storage
//! guards, and a delete whose rows are gone runs to its end whatever fails
//! after them.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use super::write_hooks;
use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::DistanceMetric;

const EDGE_WAL: &str = "Edge WAL";
const SPARSE_WAL: &str = "sparse WAL";

/// A graph with the stored nodes 1, 2 and 3.
fn graph(path: &Path) -> Collection {
    let graph = Collection::create_graph_collection(
        path.to_path_buf(),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    for id in 1..=3 {
        graph
            .store_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph
}

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "KNOWS").expect("test: edge")
}

fn edge_ids(collection: &Collection) -> Vec<u64> {
    let mut ids: Vec<u64> = collection
        .get_all_edges()
        .iter()
        .map(GraphEdge::id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The edges of a node are removed before the node is. When the edge WAL
/// refuses their removal the delete fails with nothing removed: the node
/// is still stored, and its edge still has both its ends.
#[test]
fn a_delete_whose_edge_cascade_is_refused_removes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 2)).expect("test: edge");

    let fsync = fault::fail_next_fsync(EDGE_WAL);
    graph
        .delete(&[1])
        .expect_err("the edge WAL refused the removal");
    drop(fsync);

    assert!(graph.all_ids().contains(&1), "the node is still stored");
    assert_eq!(edge_ids(&graph), vec![1], "and so is its edge");

    graph.delete(&[1]).expect("the delete, issued again");
    assert!(!graph.all_ids().contains(&1));
    assert_eq!(edge_ids(&graph), Vec::<u64>::new());
}

/// The edges of every node a delete removes go by one append to the edge
/// WAL, before any edge is removed: all of them, or — refused — none. Here
/// the edge WAL refuses its second append: the delete's cascade is the
/// first, whole, and the refusal falls on the next edge change. Appended
/// node by node, the cascade was refused half way, with the first node's
/// edges removed, the delete failed and the write generation unmoved.
#[test]
fn the_cascade_of_a_delete_of_several_nodes_is_one_append() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph
        .store_node_payload(4, &serde_json::json!({}))
        .expect("test: node 4");
    graph.add_edge(edge(1, 1, 3)).expect("test: edge 1");
    graph.add_edge(edge(2, 2, 3)).expect("test: edge 2");
    let generation = graph.write_generation();

    let second = fault::fail_fsync_after(EDGE_WAL, 1);
    graph.delete(&[1, 2]).expect("the cascade is one append");
    graph
        .add_edge(edge(3, 3, 4))
        .expect_err("the second append is refused");
    drop(second);

    assert_eq!(edge_ids(&graph), Vec::<u64>::new(), "both edges are gone");
    assert!(!graph.all_ids().contains(&1) && !graph.all_ids().contains(&2));
    assert!(
        graph.write_generation() > generation,
        "the generation moved"
    );
    drop(graph);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(edge_ids(&reopened), Vec::<u64>::new(), "and stay gone");
}

/// The one append of a delete of several nodes, refused, removes nothing:
/// every node and every edge is kept, the write generation does not move,
/// and the next open replays nothing of it.
#[test]
fn a_delete_of_several_nodes_whose_cascade_is_refused_removes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 3)).expect("test: edge 1");
    graph.add_edge(edge(2, 2, 3)).expect("test: edge 2");
    let generation = graph.write_generation();

    let fsync = fault::fail_next_fsync(EDGE_WAL);
    graph
        .delete(&[1, 2])
        .expect_err("the edge WAL refused the cascade");
    drop(fsync);

    assert_eq!(edge_ids(&graph), vec![1, 2], "both edges are kept");
    assert!(graph.all_ids().contains(&1) && graph.all_ids().contains(&2));
    assert_eq!(graph.write_generation(), generation, "nothing changed");
    drop(graph);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(edge_ids(&reopened), vec![1, 2], "nothing is replayed");
}

/// Once a delete released its storage guards, a write may store one of
/// its ids again and add an edge to it. That edge is the new node's: the
/// delete, which removed the old node's edges under its guards, does not
/// touch it.
#[test]
fn a_delete_does_not_remove_the_edges_of_a_node_stored_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Arc::new(graph(dir.path()));
    graph.add_edge(edge(1, 1, 2)).expect("test: edge");

    let again = Arc::clone(&graph);
    let stored_again = write_hooks::pause_after_delete_stores(move || {
        again
            .store_node_payload(1, &serde_json::json!({}))
            .expect("test: node 1 is stored again");
        again
            .add_edge(edge(2, 1, 3))
            .expect("test: an edge of the new node 1");
    });
    graph.delete(&[1]).expect("test: delete");
    drop(stored_again);

    assert_eq!(
        edge_ids(&graph),
        vec![2],
        "the old node's edge is gone, the new node's is there"
    );
}

fn point(id: u64, sparse: bool) -> Point {
    let sparse = sparse.then(|| {
        let mut named = BTreeMap::new();
        named.insert(String::new(), SparseVector::new(vec![(7, 1.0)]));
        named
    });
    Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], None, sparse)
}

fn sparse_docs(collection: &Collection) -> u64 {
    collection
        .query
        .sparse_indexes
        .read()
        .get("")
        .map_or(0, crate::index::sparse::SparseInvertedIndex::doc_count)
}

/// Once a delete released its storage guards, a write may store one of its
/// ids again, sparse vectors included. Those sparse vectors are the new
/// point's: the delete, which removed the old point's under its guards,
/// does not touch them.
#[test]
fn a_delete_does_not_remove_the_sparse_vectors_of_a_point_stored_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Arc::new(
        Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Cosine)
            .expect("test: create"),
    );
    collection.upsert([point(1, true)]).expect("test: upsert");

    let again = Arc::clone(&collection);
    let stored_again = write_hooks::pause_after_delete_stores(move || {
        again
            .upsert([point(1, true)])
            .expect("test: point 1 is stored again");
    });
    collection.delete(&[1]).expect("test: delete");
    drop(stored_again);

    assert!(
        collection.get(&[1]).expect("test: read")[0].is_some(),
        "point 1 is stored again"
    );
    assert_eq!(
        sparse_docs(&collection),
        1,
        "with the sparse vector it was stored again with"
    );
}

/// A delete that fails after its stores removed the rows — here at the
/// sparse WAL — is reported failed and still runs to its end: the rows are
/// gone, so their edges are, and the plans cached over them are no longer
/// served. A delete that stopped at the failure would leave an edge whose
/// node is gone.
#[test]
fn a_delete_that_fails_after_its_rows_are_removed_runs_to_its_end() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create");
    collection
        .upsert([point(1, true), point(2, false)])
        .expect("test: upsert");
    collection.add_edge(edge(1, 1, 2)).expect("test: edge");
    let before = collection.write_generation();

    let fsync = fault::fail_next_fsync(SPARSE_WAL);
    collection
        .delete(&[1])
        .expect_err("the sparse WAL refused the removal");
    drop(fsync);

    assert!(
        collection.get(&[1]).expect("test: read")[0].is_none(),
        "the row is removed"
    );
    assert_eq!(edge_ids(&collection), Vec::<u64>::new(), "with its edges");
    assert!(
        collection.write_generation() > before,
        "and the write generation moved"
    );
}

/// The second append after the delete's start fails: a cascade made of
/// one append per node is refused at its second, its first one durable;
/// the one append of a whole cascade goes through, and the probe append
/// behind it takes the fault. Whatever the delete answers, it is whole —
/// every node and edge gone, or every one kept — in memory and after a
/// reopen.
#[test]
fn a_delete_of_several_nodes_is_whole_when_the_second_append_fails() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 3)).expect("test: edge 1");
    graph.add_edge(edge(2, 2, 3)).expect("test: edge 2");
    graph
        .store_node_payload(4, &serde_json::json!({}))
        .expect("test: node 4");

    let second = fault::fail_fsync_after(EDGE_WAL, 1);
    let deleted = graph.delete(&[1, 2]);
    let _ = graph.add_edge(edge(9, 3, 4));
    drop(second);

    let whole = |c: &Collection, when: &str| {
        let ids = c.all_ids();
        let (nodes, edges) = (
            [1_u64, 2].iter().filter(|&&id| ids.contains(&id)).count(),
            edge_ids(c)
                .into_iter()
                .filter(|&id| id != 9)
                .collect::<Vec<_>>(),
        );
        match &deleted {
            Ok(()) => assert_eq!((nodes, edges), (0, vec![]), "{when}: all gone"),
            Err(_) => assert_eq!((nodes, edges), (2, vec![1, 2]), "{when}: all kept"),
        }
    };
    whole(&graph, "in memory");
    drop(graph);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    whole(&reopened, "after a reopen");
}
