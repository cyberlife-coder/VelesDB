use super::*;
use crate::{
    DistanceMetric, MobileAccessDecision, MobileObserver, MobileQueryContext, VelesDatabase,
};
use tempfile::TempDir;

/// Creates a test node with the given ID and "Person" label.
fn person_node(id: u64) -> MobileGraphNode {
    MobileGraphNode {
        id,
        label: "Person".to_string(),
        properties_json: None,
        vector: None,
    }
}

/// Creates a test edge with the given ID, source, and target ("KNOWS" label).
fn knows_edge(id: u64, source: u64, target: u64) -> MobileGraphEdge {
    MobileGraphEdge {
        id,
        source,
        target,
        label: "KNOWS".to_string(),
        properties_json: None,
    }
}

/// Opens a database in a fresh temp dir with an empty `kg` graph collection.
fn graph_db() -> (TempDir, Arc<VelesDatabase>, Arc<MobileGraphStore>) {
    let dir = tempfile::tempdir().unwrap();
    let db = VelesDatabase::open(dir.path().to_string_lossy().into_owned()).unwrap();
    db.create_graph_collection("kg".to_string()).unwrap();
    let store = db.get_graph_store("kg".to_string()).unwrap().unwrap();
    (dir, db, store)
}

/// Creates a store with nodes [1..=count] and returns it.
fn store_with_nodes(count: u64) -> (TempDir, Arc<VelesDatabase>, Arc<MobileGraphStore>) {
    let (dir, db, store) = graph_db();
    for i in 1..=count {
        store.add_node(person_node(i)).unwrap();
    }
    (dir, db, store)
}

#[test]
fn test_mobile_graph_node_creation() {
    let node = MobileGraphNode {
        id: 1,
        label: "Person".to_string(),
        properties_json: Some(r#"{"name": "John"}"#.to_string()),
        vector: None,
    };
    assert_eq!(node.id, 1);
    assert_eq!(node.label, "Person");
}

#[test]
fn test_mobile_graph_edge_creation() {
    let edge = knows_edge(100, 1, 2);
    assert_eq!(edge.id, 100);
    assert_eq!(edge.source, 1);
    assert_eq!(edge.target, 2);
}

#[test]
fn get_graph_store_is_none_for_a_missing_collection() {
    let (_dir, db, _store) = graph_db();
    assert!(db.get_graph_store("absent".to_string()).unwrap().is_none());
}

#[test]
fn get_graph_store_rejects_a_vector_collection() {
    let (_dir, db, _store) = graph_db();
    db.create_collection("vectors".to_string(), 4, DistanceMetric::Cosine)
        .unwrap();
    let err = db.get_graph_store("vectors".to_string()).err();
    assert!(
        matches!(err, Some(VelesError::Collection { ref message, ref code, .. })
            if message.contains("not a graph collection") && code == "VELES-002"),
        "got {err:?}"
    );
}

#[test]
fn test_mobile_graph_store_add_nodes() {
    let (_dir, _db, store) = store_with_nodes(1);
    assert_eq!(store.node_count().unwrap(), 1);
    assert!(store.has_node(1).unwrap());
    assert!(!store.has_node(2).unwrap());
}

#[test]
fn node_round_trips_label_and_properties() {
    let (_dir, _db, store) = graph_db();
    store
        .add_node(MobileGraphNode {
            id: 7,
            label: "Person".to_string(),
            properties_json: Some(r#"{"name":"Ada","age":36}"#.to_string()),
            vector: None,
        })
        .unwrap();

    let node = store.get_node(7).unwrap().expect("node stored");
    assert_eq!(node.label, "Person");
    assert_eq!(node.vector, None);
    let props: serde_json::Value =
        serde_json::from_str(node.properties_json.as_deref().unwrap()).unwrap();
    assert_eq!(props, serde_json::json!({"name": "Ada", "age": 36}));
    assert!(store.get_node(8).unwrap().is_none());
}

#[test]
fn add_node_replaces_the_node_with_the_same_id() {
    let (_dir, _db, store) = store_with_nodes(1);
    let mut renamed = person_node(1);
    renamed.label = "Robot".to_string();
    store.add_node(renamed).unwrap();

    assert_eq!(store.node_count().unwrap(), 1);
    assert_eq!(store.get_node(1).unwrap().unwrap().label, "Robot");
    assert!(store
        .get_nodes_by_label("Person".to_string())
        .unwrap()
        .is_empty());
}

#[test]
fn add_node_refuses_properties_that_are_not_a_json_object() {
    let (_dir, _db, store) = graph_db();
    for bad in ["not json", "[1, 2]", r#"{"_labels": ["X"]}"#] {
        let mut node = person_node(1);
        node.properties_json = Some(bad.to_string());
        assert!(
            store.add_node(node).is_err(),
            "properties_json {bad:?} must be refused"
        );
    }
    assert_eq!(store.node_count().unwrap(), 0);
}

#[test]
fn node_vector_needs_a_collection_with_embeddings() {
    let (_dir, db, store) = graph_db();
    let mut node = person_node(1);
    node.vector = Some(vec![1.0, 0.0]);
    assert!(store.add_node(node.clone()).is_err());

    db.create_graph_collection_with_embeddings("kg_emb".to_string(), 2, DistanceMetric::Cosine)
        .unwrap();
    let embedded = db.get_graph_store("kg_emb".to_string()).unwrap().unwrap();
    embedded.add_node(node).unwrap();
    let stored = embedded.get_node(1).unwrap().unwrap();
    assert_eq!(stored.vector, Some(vec![1.0, 0.0]));
    assert_eq!(stored.label, "Person");

    // A node added without a vector to a collection with embeddings reads
    // back with no vector — not an empty one.
    embedded.add_node(person_node(2)).unwrap();
    assert_eq!(embedded.get_node(2).unwrap().unwrap().vector, None);
}

#[test]
fn test_mobile_graph_store_add_edges() {
    let (_dir, _db, store) = store_with_nodes(2);
    let mut edge = knows_edge(100, 1, 2);
    edge.properties_json = Some(r#"{"since":2020}"#.to_string());
    store.add_edge(edge).unwrap();

    assert_eq!(store.edge_count().unwrap(), 1);
    assert!(store.has_edge(100).unwrap());
    let stored = store.get_edge(100).unwrap().expect("edge stored");
    assert_eq!((stored.source, stored.target), (1, 2));
    assert_eq!(stored.label, "KNOWS");
    assert_eq!(stored.properties_json.as_deref(), Some(r#"{"since":2020}"#));
    assert!(store.get_edge(101).unwrap().is_none());
}

#[test]
fn test_mobile_graph_store_duplicate_edge_error() {
    let (_dir, _db, store) = store_with_nodes(2);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();
    assert!(store.add_edge(knows_edge(100, 1, 2)).is_err());
}

#[test]
fn add_edge_refuses_an_endpoint_that_was_never_added() {
    let (_dir, _db, store) = store_with_nodes(1);
    let err = store.add_edge(knows_edge(100, 1, 2)).err();
    assert!(
        matches!(err, Some(VelesError::Database { ref code, .. }) if !code.is_empty()),
        "core's NodeNotFound should cross with its code, got {err:?}"
    );
    assert_eq!(store.edge_count().unwrap(), 0);
}

#[test]
fn test_mobile_graph_store_adjacency_and_degrees() {
    let (_dir, _db, store) = store_with_nodes(3);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();
    store.add_edge(knows_edge(101, 1, 3)).unwrap();
    let mut likes = knows_edge(102, 3, 1);
    likes.label = "LIKES".to_string();
    store.add_edge(likes).unwrap();

    assert_eq!(store.get_outgoing(1).unwrap().len(), 2);
    assert_eq!(store.get_incoming(1).unwrap().len(), 1);
    assert_eq!(
        store
            .get_outgoing_by_label(3, "LIKES".to_string())
            .unwrap()
            .len(),
        1
    );
    let mut neighbors = store.get_neighbors(1).unwrap();
    neighbors.sort_unstable();
    assert_eq!(neighbors, vec![2, 3]);
    assert_eq!(store.out_degree(1).unwrap(), 2);
    assert_eq!(store.in_degree(1).unwrap(), 1);
    assert_eq!(
        store.get_edges_by_label("KNOWS".to_string()).unwrap().len(),
        2
    );
}

#[test]
fn get_nodes_by_label_matches_core_labels() {
    let (_dir, _db, store) = store_with_nodes(2);
    let mut project = person_node(3);
    project.label = "Project".to_string();
    store.add_node(project).unwrap();

    let mut people: Vec<u64> = store
        .get_nodes_by_label("Person".to_string())
        .unwrap()
        .iter()
        .map(|n| n.id)
        .collect();
    people.sort_unstable();
    assert_eq!(people, vec![1, 2]);
    assert_eq!(
        store
            .get_nodes_by_label("Project".to_string())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn test_mobile_graph_store_bfs_traverse() {
    let (_dir, _db, store) = store_with_nodes(4);

    // Create chain: 1 -> 2 -> 3 -> 4
    store.add_edge(knows_edge(100, 1, 2)).unwrap();
    store.add_edge(knows_edge(101, 2, 3)).unwrap();
    store.add_edge(knows_edge(102, 3, 4)).unwrap();

    let results = store.bfs_traverse(1, 3, 100).unwrap();

    // Should find nodes 2, 3, 4 at depths 1, 2, 3, each carrying the
    // edge-ID path mirroring core's TraversalResult::path.
    assert_eq!(results.len(), 3);
    assert!(results
        .iter()
        .any(|r| r.node_id == 2 && r.depth == 1 && r.path == vec![100]));
    assert!(results
        .iter()
        .any(|r| r.node_id == 3 && r.depth == 2 && r.path == vec![100, 101]));
    assert!(results
        .iter()
        .any(|r| r.node_id == 4 && r.depth == 3 && r.path == vec![100, 101, 102]));
}

/// Projects traversal results to comparable `(node, depth, path)` triples.
fn triples(results: Vec<TraversalResult>) -> Vec<(u64, u32, Vec<u64>)> {
    results
        .into_iter()
        .map(|r| (r.node_id, r.depth, r.path))
        .collect()
}

/// The store's traversals are core's: on the same collection, BFS, DFS and
/// multi-source BFS return exactly what core's `GraphCollection` returns.
/// The multi-source case is where the former in-memory fork disagreed — it
/// deduplicated by target node, so node 4 below came back once, where core
/// reports one path per source.
#[test]
fn traversals_are_cores() {
    let (_dir, db, store) = store_with_nodes(5);
    // Two sources (1, 2) converge on 3, which leads to 4 and 5.
    for (id, s, t) in [
        (100, 1, 3),
        (101, 2, 3),
        (102, 3, 4),
        (103, 3, 5),
        (104, 4, 5),
    ] {
        store.add_edge(knows_edge(id, s, t)).unwrap();
    }
    let core = db.inner.get_graph_collection("kg").unwrap();
    let config = velesdb_core::TraversalConfig::with_range(1, 3).with_limit(100);

    let to_mobile = |r: Vec<velesdb_core::TraversalResult>| {
        triples(r.into_iter().map(TraversalResult::from).collect())
    };
    assert_eq!(
        triples(store.bfs_traverse(1, 3, 100).unwrap()),
        to_mobile(core.traverse_bfs(1, &config).expect("test: traversal"))
    );
    assert_eq!(
        triples(store.dfs_traverse(1, 3, 100).unwrap()),
        to_mobile(core.traverse_dfs(1, &config).expect("test: traversal"))
    );
    let parallel = triples(store.bfs_traverse_parallel(vec![1, 2], 3, 100).unwrap());
    assert_eq!(
        parallel,
        to_mobile(
            core.traverse_bfs_parallel(&[1, 2], &config)
                .expect("test: traversal")
        )
    );
    assert_eq!(
        parallel.iter().filter(|(node, _, _)| *node == 4).count(),
        2,
        "one path to node 4 per source"
    );
}

#[test]
fn test_traversal_result_from_core() {
    let core = velesdb_core::TraversalResult::new(7, vec![10, 20], 2);
    let mobile: TraversalResult = core.into();
    assert_eq!(mobile.node_id, 7);
    assert_eq!(mobile.path, vec![10, 20]);
    assert_eq!(mobile.depth, 2);
}

#[test]
fn test_graph_node_from_core() {
    let mut props = std::collections::HashMap::new();
    props.insert("name".to_string(), serde_json::json!("Alice"));
    let core = velesdb_core::GraphNode::new(1, "Person")
        .with_properties(props)
        .with_vector(vec![0.1, 0.2]);
    let mobile: MobileGraphNode = core.into();
    assert_eq!(mobile.id, 1);
    assert_eq!(mobile.label, "Person");
    assert_eq!(mobile.vector, Some(vec![0.1, 0.2]));
    assert!(mobile.properties_json.is_some());
}

#[test]
fn test_graph_edge_from_core() -> Result<(), velesdb_core::Error> {
    let core = velesdb_core::GraphEdge::new(100, 1, 2, "KNOWS")?;
    let mobile: MobileGraphEdge = core.into();
    assert_eq!(mobile.id, 100);
    assert_eq!(mobile.source, 1);
    assert_eq!(mobile.target, 2);
    assert_eq!(mobile.label, "KNOWS");
    assert_eq!(mobile.properties_json, None);
    Ok(())
}

#[test]
fn test_mobile_graph_store_remove_node() {
    let (_dir, _db, store) = store_with_nodes(2);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();

    assert_eq!(store.node_count().unwrap(), 2);
    assert_eq!(store.edge_count().unwrap(), 1);

    store.remove_node(1).unwrap();

    assert_eq!(store.node_count().unwrap(), 1);
    assert_eq!(store.edge_count().unwrap(), 0); // Edge should be removed too
    assert!(store.get_incoming(2).unwrap().is_empty());
}

#[test]
fn test_mobile_graph_store_remove_edge() {
    let (_dir, _db, store) = store_with_nodes(2);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();

    assert_eq!(store.edge_count().unwrap(), 1);

    assert!(
        store.remove_edge(100).unwrap(),
        "an existing edge is removed"
    );
    assert!(
        !store.remove_edge(100).unwrap(),
        "removing an absent edge is a no-op that reports `false`"
    );

    assert_eq!(store.edge_count().unwrap(), 0);
    assert!(store.get_outgoing(1).unwrap().is_empty());
    assert!(store.get_incoming(2).unwrap().is_empty());
}

/// Makes the `kg` collection's edge write-ahead log unwritable, the way a full
/// disk or a revoked permission would: a directory takes the file's place, so
/// opening it for append fails on every Unix, as root too. Core's own tests
/// break it the same way (`break_edge_wal_for_test`, which is `cfg(test)` in
/// core and so out of reach here); the CLI's tests address the same file.
fn break_edge_wal(dir: &TempDir) {
    let wal = dir.path().join("kg").join("edges.wal");
    if wal.is_file() {
        std::fs::remove_file(&wal).unwrap();
    }
    std::fs::create_dir_all(&wal).unwrap();
}

/// Asserts that `err` is core's storage error, `VELES-006`, carried as is.
fn assert_refused_by_the_wal(err: &VelesError) {
    let VelesError::Database {
        message,
        code,
        recoverable,
    } = err
    else {
        panic!("expected core's storage error, got {err:?}");
    };
    assert_eq!(code, "VELES-006", "{message}");
    assert!(*recoverable, "core reports a storage error as recoverable");
    assert!(message.contains("write-ahead log refused"), "{message}");
}

#[test]
fn remove_edge_surfaces_a_refused_wal_append() {
    let (dir, _db, store) = store_with_nodes(2);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();
    break_edge_wal(&dir);

    let err = store
        .remove_edge(100)
        .expect_err("a refused WAL append is an error, not an absent edge");
    assert_refused_by_the_wal(&err);
    assert!(store.has_edge(100).unwrap(), "the edge is left in place");
}

#[test]
fn clear_surfaces_a_refused_wal_append_and_keeps_the_nodes() {
    let (dir, _db, store) = store_with_nodes(2);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();
    break_edge_wal(&dir);

    let err = store
        .clear()
        .expect_err("clear cannot succeed while an edge stays");
    assert_refused_by_the_wal(&err);
    assert_eq!(store.edge_count().unwrap(), 1, "the edge is left in place");
    assert_eq!(
        store.node_count().unwrap(),
        2,
        "as core's TRUNCATE, the nodes stay rather than leave a dangling edge"
    );
}

#[test]
fn test_mobile_graph_store_clear() {
    let (_dir, _db, store) = store_with_nodes(2);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();

    store.clear().unwrap();

    assert_eq!(store.node_count().unwrap(), 0);
    assert_eq!(store.edge_count().unwrap(), 0);
}

/// Replaces the removed `save`/`load` round trip: core persists the graph,
/// so a reopened database serves it with no explicit save.
#[test]
fn graph_survives_a_database_reopen() {
    let (dir, db, store) = store_with_nodes(3);
    store.add_edge(knows_edge(100, 1, 2)).unwrap();
    store.add_edge(knows_edge(101, 2, 3)).unwrap();
    drop(store);
    drop(db);

    let db = VelesDatabase::open(dir.path().to_string_lossy().into_owned()).unwrap();
    let restored = db.get_graph_store("kg".to_string()).unwrap().unwrap();
    assert_eq!(restored.node_count().unwrap(), 3);
    assert_eq!(restored.edge_count().unwrap(), 2);
    assert_eq!(restored.get_node(1).unwrap().unwrap().label, "Person");
    let outgoing: Vec<u64> = restored
        .get_outgoing(1)
        .unwrap()
        .iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(outgoing, vec![100]);
}

/// Guards the `_labels` contract in `graph_payload.rs`: a node written
/// through the store is the node VelesQL `MATCH` sees.
#[test]
fn velesql_match_sees_store_nodes() {
    let (_dir, db, store) = store_with_nodes(2);
    let mut project = person_node(3);
    project.label = "Project".to_string();
    store.add_node(project).unwrap();
    store.add_edge(knows_edge(100, 1, 2)).unwrap();

    let result = db
        .execute_query(
            "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a, b".to_string(),
            Some(r#"{"_collection":"kg"}"#.to_string()),
        )
        .unwrap();
    assert_eq!(
        result.rows.len(),
        1,
        "one KNOWS edge between two Person nodes"
    );
}

/// Writes `json` as a snapshot file in `dir` and returns its path.
fn write_snapshot(dir: &TempDir, json: &serde_json::Value) -> String {
    let path = dir.path().join("graph.json");
    std::fs::write(&path, serde_json::to_vec(json).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

/// A snapshot in the exact shape the removed `save` wrote.
fn legacy_snapshot() -> serde_json::Value {
    serde_json::json!({
        "nodes": [
            {"id": 1, "label": "Person", "properties_json": "{\"name\":\"Ada\"}", "vector": null},
            {"id": 2, "label": "Person", "properties_json": null, "vector": null},
            {"id": 3, "label": "Project", "properties_json": null, "vector": null}
        ],
        "edges": [
            {"id": 100, "source": 1, "target": 2, "label": "KNOWS", "properties_json": null},
            {"id": 101, "source": 2, "target": 3, "label": "WORKS_ON", "properties_json": null}
        ]
    })
}

#[test]
fn import_snapshot_migrates_a_legacy_save() {
    let (dir, _db, store) = graph_db();
    let path = write_snapshot(&dir, &legacy_snapshot());

    store.import_snapshot(path).unwrap();
    store.flush().unwrap();

    assert_eq!(store.node_count().unwrap(), 3);
    assert_eq!(store.edge_count().unwrap(), 2);
    let ada = store.get_node(1).unwrap().unwrap();
    assert_eq!(ada.label, "Person");
    assert_eq!(ada.properties_json.as_deref(), Some(r#"{"name":"Ada"}"#));
    let reached: Vec<u64> = store
        .bfs_traverse(1, 2, 10)
        .unwrap()
        .iter()
        .map(|r| r.node_id)
        .collect();
    assert_eq!(reached, vec![2, 3]);
}

#[test]
fn import_snapshot_refuses_before_writing_anything() {
    let (dir, _db, store) = store_with_nodes(1);
    store.add_node(person_node(2)).unwrap();
    store.add_edge(knows_edge(100, 1, 2)).unwrap();

    // Edge 100 is already in the store.
    let path = write_snapshot(&dir, &legacy_snapshot());
    assert!(store.import_snapshot(path).is_err());

    // Edge 200 points at node 9, in neither the snapshot nor the store.
    let mut dangling = legacy_snapshot();
    dangling["edges"] = serde_json::json!([
        {"id": 200, "source": 1, "target": 9, "label": "KNOWS", "properties_json": null}
    ]);
    let path = write_snapshot(&dir, &dangling);
    let err = store.import_snapshot(path).err();
    assert!(
        matches!(err, Some(VelesError::Database { ref message, .. }) if message.contains("node 9")),
        "got {err:?}"
    );

    assert_eq!(store.node_count().unwrap(), 2, "no snapshot node written");
    assert_eq!(store.edge_count().unwrap(), 1);
}

/// An edge's endpoint must be a stored node, as core's `add_edge` checks
/// it: a node whose TTL has passed is hidden from reads and still stored,
/// so a snapshot edge to it imports, as adding that edge does.
#[test]
fn import_snapshot_accepts_an_edge_to_a_ttl_expired_stored_node() {
    let (dir, _db, store) = store_with_nodes(1);
    store
        .inner
        .upsert_node_payload(
            9,
            &serde_json::json!({"_labels": ["Person"], "_veles_expires_at": 1}),
        )
        .unwrap();
    assert!(store.get_node(9).unwrap().is_none(), "a read hides it");
    store.add_edge(knows_edge(100, 1, 9)).unwrap();

    let snapshot = serde_json::json!({
        "nodes": [],
        "edges": [
            {"id": 200, "source": 9, "target": 1, "label": "KNOWS", "properties_json": null}
        ]
    });
    store
        .import_snapshot(write_snapshot(&dir, &snapshot))
        .unwrap();

    assert_eq!(store.edge_count().unwrap(), 2);
}

/// Every node read hides a node whose TTL has passed — `get_node`,
/// `has_node` and a scan by label, its own or the empty one — while
/// `node_count` still counts it: core's `len` counts stored rows.
#[test]
fn a_ttl_expired_node_is_hidden_from_every_read_and_still_counted() {
    let (_dir, _db, store) = store_with_nodes(1);
    store
        .inner
        .upsert_node_payload(
            9,
            &serde_json::json!({"_labels": ["Person"], "_veles_expires_at": 1}),
        )
        .unwrap();
    let listed = |label: &str| -> Vec<u64> {
        let nodes = store.get_nodes_by_label(label.to_string()).unwrap();
        nodes.iter().map(|node| node.id).collect()
    };

    assert!(store.get_node(9).unwrap().is_none());
    assert!(!store.has_node(9).unwrap());
    assert_eq!(listed("Person"), vec![1]);
    assert!(listed("").is_empty());
    assert_eq!(store.node_count().unwrap(), 2);
}

/// A node stored with an embedding and no payload is a stored node,
/// counted by `node_count`: a snapshot edge to it imports, as adding that
/// edge does. This binding writes no such node — `add_node`, the snapshot
/// import and a VelesQL `INSERT` all store a payload — but a database
/// written through core, the server or the Python binding can hold one, so
/// the node is written here through the core handle.
#[test]
fn import_snapshot_accepts_an_edge_to_an_embedding_only_node() {
    let dir = tempfile::tempdir().unwrap();
    let db = VelesDatabase::open(dir.path().to_string_lossy().into_owned()).unwrap();
    db.create_graph_collection_with_embeddings("kg".to_string(), 2, DistanceMetric::Cosine)
        .unwrap();
    let store = db.get_graph_store("kg".to_string()).unwrap().unwrap();
    store.add_node(person_node(1)).unwrap();
    db.inner
        .get_any_collection("kg")
        .unwrap()
        .upsert(vec![velesdb_core::Point::new(9, vec![1.0, 0.0], None)])
        .unwrap();
    assert_eq!(store.node_count().unwrap(), 2, "the node is counted");
    assert!(
        store.inner.get_node_payload(9).unwrap().is_none(),
        "it stores no payload"
    );
    store.add_edge(knows_edge(100, 1, 9)).unwrap();

    let snapshot = serde_json::json!({
        "nodes": [],
        "edges": [
            {"id": 200, "source": 9, "target": 1, "label": "KNOWS", "properties_json": null}
        ]
    });
    store
        .import_snapshot(write_snapshot(&dir, &snapshot))
        .unwrap();

    assert_eq!(store.edge_count().unwrap(), 2);
}

/// A node the store counts is a node it reads: an embedding-only node has
/// no label and no properties, and `get_node` answers it with its vector
/// instead of `None`.
#[test]
fn an_embedding_only_node_is_read_as_the_node_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let db = VelesDatabase::open(dir.path().to_string_lossy().into_owned()).unwrap();
    db.create_graph_collection_with_embeddings("kg".to_string(), 2, DistanceMetric::Cosine)
        .unwrap();
    let store = db.get_graph_store("kg".to_string()).unwrap().unwrap();
    db.inner
        .get_any_collection("kg")
        .unwrap()
        .upsert(vec![velesdb_core::Point::new(9, vec![1.0, 0.0], None)])
        .unwrap();
    assert_eq!(store.node_count().unwrap(), 1, "the node is counted");

    assert!(store.has_node(9).unwrap(), "a counted node exists");
    let node = store.get_node(9).unwrap().expect("a counted node is read");
    assert_eq!(node.label, "");
    assert_eq!(node.properties_json, None);
    assert_eq!(node.vector, Some(vec![1.0, 0.0]));
    let unlabelled = store.get_nodes_by_label(String::new()).unwrap();
    assert_eq!(
        unlabelled.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![9],
        "a node with no label is listed under the empty label"
    );
    assert!(store
        .get_nodes_by_label("Person".to_string())
        .unwrap()
        .is_empty());

    assert!(!store.has_node(10).unwrap(), "an id storing nothing");
    assert!(store.get_node(10).unwrap().is_none());
}

/// Makes every payload in the open `kg` log unreadable, in place: the
/// entries keep their offsets and lengths, and their JSON no longer parses.
fn corrupt_stored_payloads(dir: &TempDir) {
    use std::io::Write;

    let log = dir.path().join("kg").join("payloads.log");
    let mut bytes = std::fs::read(&log).unwrap();
    let openings: Vec<usize> = (0..bytes.len().saturating_sub(1))
        .filter(|&at| &bytes[at..at + 2] == b"{\"")
        .collect();
    assert!(!openings.is_empty(), "the log holds a payload to damage");
    for at in openings {
        bytes[at] = b'#';
    }
    let mut file = std::fs::OpenOptions::new().write(true).open(&log).unwrap();
    file.write_all(&bytes).unwrap();
    file.sync_all().unwrap();
}

/// A payload the store cannot read is an error on every node read: it is
/// neither an absent node nor one without a label.
#[test]
fn node_reads_surface_a_payload_the_store_cannot_read() {
    let (dir, _db, store) = store_with_nodes(1);
    corrupt_stored_payloads(&dir);

    assert!(store.get_node(1).is_err(), "get_node");
    assert!(store.has_node(1).is_err(), "has_node");
    assert!(
        store.get_nodes_by_label("Person".to_string()).is_err(),
        "get_nodes_by_label"
    );
    assert!(
        store.get_nodes_by_label(String::new()).is_err(),
        "get_nodes_by_label, no label"
    );
}

#[test]
fn import_snapshot_missing_file_errors() {
    let (_dir, _db, store) = graph_db();
    let result = store.import_snapshot("/nonexistent/velesdb-graph-missing.json".to_string());
    assert!(result.is_err());
}

/// Test observer that denies every read.
struct DenyAll;

impl MobileObserver for DenyAll {
    fn on_query_request(&self, _context: MobileQueryContext) -> MobileAccessDecision {
        MobileAccessDecision::Deny {
            reason: "graph reads are off".to_string(),
        }
    }
}

#[test]
fn graph_reads_go_through_the_read_gate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    {
        let db = VelesDatabase::open(path.clone()).unwrap();
        db.create_graph_collection("kg".to_string()).unwrap();
    }
    let db = VelesDatabase::open_with_observer(path, Arc::new(DenyAll)).unwrap();
    let store = db.get_graph_store("kg".to_string()).unwrap().unwrap();

    // Writes are not reads: the gate does not see them.
    store.add_node(person_node(1)).unwrap();
    store.add_node(person_node(2)).unwrap();
    store.add_edge(knows_edge(100, 1, 2)).unwrap();

    assert!(store.bfs_traverse(1, 2, 10).is_err());
    assert!(store.dfs_traverse(1, 2, 10).is_err());
    assert!(store.get_node(1).is_err());
    assert!(store.get_outgoing(1).is_err());
    assert!(store.node_count().is_err());
}
