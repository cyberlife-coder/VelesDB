use super::*;
use crate::collection::graph::GraphSchema;
use crate::distance::DistanceMetric;
use std::collections::HashMap;
use tempfile::{tempdir, TempDir};

/// Creates a schemaless cosine `GraphCollection` in a fresh temp dir.
///
/// Returns the `TempDir` guard alongside the collection so the backing
/// directory outlives the test. `dimension` controls embedding support
/// (`None` for payload/edge-only collections, `Some(n)` for searchable ones).
fn make_test_collection(dimension: Option<usize>) -> (TempDir, GraphCollection) {
    let dir = tempdir().unwrap();
    let col = GraphCollection::create(
        dir.path().to_path_buf(),
        "kg",
        dimension,
        DistanceMetric::Cosine,
        GraphSchema::schemaless(),
    )
    .unwrap();
    (dir, col)
}

#[test]
fn test_all_node_ids_returns_ids_with_payload() {
    let (_dir, col) = make_test_collection(None);

    // Store payloads on two nodes
    col.upsert_node_payload(10, &serde_json::json!({"name": "Alice"}))
        .unwrap();
    col.upsert_node_payload(20, &serde_json::json!({"name": "Bob"}))
        .unwrap();

    let ids = col.all_node_ids();
    assert!(ids.contains(&10), "node 10 should be present");
    assert!(ids.contains(&20), "node 20 should be present");
    assert_eq!(ids.len(), 2);
}

#[test]
fn test_upsert_node_with_embedding_is_searchable() {
    let (_dir, col) = make_test_collection(Some(4));

    col.upsert_node(
        10,
        &serde_json::json!({"name": "Alice"}),
        Some(vec![1.0, 0.0, 0.0, 0.0]),
    )
    .unwrap();

    assert_eq!(
        col.get_node_payload(10).unwrap(),
        Some(serde_json::json!({"name": "Alice"}))
    );
    let results = col.search_by_embedding(&[1.0, 0.0, 0.0, 0.0], 1).unwrap();
    assert_eq!(results[0].point.id, 10);
}

#[test]
fn test_edge_count_returns_correct_count() {
    let (_dir, col) = make_test_collection(None);

    assert_eq!(col.edge_count(), 0);
    for id in [10, 20, 30] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }

    let edge1 = crate::collection::graph::GraphEdge::new(1, 10, 20, "knows").unwrap();
    col.add_edge(edge1).unwrap();
    assert_eq!(col.edge_count(), 1);

    let edge2 = crate::collection::graph::GraphEdge::new(2, 20, 30, "likes").unwrap();
    col.add_edge(edge2).unwrap();
    assert_eq!(col.edge_count(), 2);
}

#[test]
fn test_traverse_bfs_parallel_through_graph_collection() {
    let (_dir, col) = make_test_collection(None);

    // Build chain: 1->2->3
    for id in [1, 2, 3] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(1, 1, 2, "NEXT").unwrap())
        .unwrap();
    col.add_edge(GraphEdge::new(2, 2, 3, "NEXT").unwrap())
        .unwrap();

    let config = TraversalConfig {
        max_depth: 3,
        min_depth: 1,
        ..TraversalConfig::default()
    };
    let results = col.traverse_bfs_parallel(&[1], &config);
    let target_ids: std::collections::HashSet<u64> = results.iter().map(|r| r.target_id).collect();
    assert!(target_ids.contains(&2), "should reach node 2");
    assert!(target_ids.contains(&3), "should reach node 3");
}

#[test]
fn test_execute_match_finds_edges() {
    let (_dir, col) = make_test_collection(None);

    // Store node payloads with labels
    col.upsert_node_payload(
        10,
        &serde_json::json!({"_labels": ["Person"], "name": "Alice"}),
    )
    .unwrap();
    col.upsert_node_payload(
        20,
        &serde_json::json!({"_labels": ["Person"], "name": "Bob"}),
    )
    .unwrap();

    // Add edge: Alice -> Bob
    let edge = crate::collection::graph::GraphEdge::new(1, 10, 20, "KNOWS").unwrap();
    col.add_edge(edge).unwrap();

    // MATCH query through the GraphCollection delegate
    let match_clause = crate::velesql::MatchClause {
        patterns: vec![crate::velesql::GraphPattern {
            name: None,
            nodes: vec![
                crate::velesql::NodePattern::new().with_alias("a"),
                crate::velesql::NodePattern::new().with_alias("b"),
            ],
            relationships: vec![crate::velesql::RelationshipPattern::new(
                crate::velesql::Direction::Outgoing,
            )],
        }],
        where_clause: None,
        return_clause: crate::velesql::ReturnClause {
            items: vec![],
            order_by: None,
            limit: Some(10),
        },
    };

    let params = HashMap::new();
    let results = col.execute_match(&match_clause, &params).unwrap();
    assert!(
        !results.is_empty(),
        "execute_match should find the KNOWS edge"
    );
    assert_eq!(results[0].node_id, 20, "target should be Bob (id=20)");
}

#[test]
fn test_has_edge_and_remove_edge() {
    let (_dir, col) = make_test_collection(None);
    assert!(!col.has_edge(7), "unknown edge id is absent");
    for id in [10, 20] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }

    col.add_edge(GraphEdge::new(7, 10, 20, "KNOWS").unwrap())
        .unwrap();
    assert!(col.has_edge(7), "edge present after add");

    assert!(col.remove_edge(7), "removing an existing edge returns true");
    assert!(!col.has_edge(7), "edge gone after remove");
    assert!(!col.remove_edge(7), "removing a missing edge returns false");
}

#[test]
fn test_try_remove_edge_tells_a_removal_from_an_absent_edge() {
    let (_dir, col) = make_test_collection(None);
    for id in [10, 20] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(7, 10, 20, "KNOWS").unwrap())
        .unwrap();

    assert!(
        col.try_remove_edge(7).unwrap(),
        "an existing edge is removed"
    );
    assert!(!col.has_edge(7), "edge gone after remove");
    assert!(
        !col.try_remove_edge(7).unwrap(),
        "removing an absent edge is a no-op, not an error"
    );
}

#[cfg(feature = "persistence")]
#[test]
fn test_try_remove_edge_reports_a_refused_wal_append_as_a_storage_error() {
    let (_dir, col) = make_test_collection(None);
    for id in [10, 20] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(7, 10, 20, "KNOWS").unwrap())
        .unwrap();
    col.break_edge_wal_for_test().unwrap();

    let err = col
        .try_remove_edge(7)
        .expect_err("a refused WAL append is an error, not an absent edge");
    assert_eq!(err.code(), "VELES-006", "core codes it as storage: {err}");
    assert!(
        err.to_string().contains("write-ahead log refused"),
        "the reason reaches the caller: {err}"
    );
    assert!(col.has_edge(7), "the edge is left in place");
    assert!(
        !col.remove_edge(7),
        "the bool API folds the same failure into `false`"
    );
}

#[cfg(feature = "persistence")]
#[test]
fn test_truncate_removes_edges_then_nodes_and_counts_them() {
    let (_dir, col) = make_test_collection(None);
    for id in [10, 20, 30] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(1, 10, 20, "KNOWS").unwrap())
        .unwrap();
    col.add_edge(GraphEdge::new(2, 20, 30, "KNOWS").unwrap())
        .unwrap();

    assert_eq!(col.truncate().unwrap(), (2, 3));
    assert_eq!(col.edge_count(), 0);
    assert!(col.all_node_ids().is_empty());
    assert_eq!(
        col.truncate().unwrap(),
        (0, 0),
        "an empty graph truncates to nothing"
    );
}

#[cfg(feature = "persistence")]
#[test]
fn test_truncate_keeps_the_nodes_when_an_edge_removal_is_refused() {
    let (_dir, col) = make_test_collection(None);
    for id in [10, 20] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(7, 10, 20, "KNOWS").unwrap())
        .unwrap();
    col.break_edge_wal_for_test().unwrap();

    let err = col
        .truncate()
        .expect_err("a refused edge removal fails the truncate");
    assert_eq!(err.code(), "VELES-006", "{err}");
    assert!(err.to_string().contains("failed on edge 7"), "{err}");
    assert!(col.has_edge(7), "the edge is left in place");
    assert_eq!(
        col.all_node_ids().len(),
        2,
        "no node is deleted under a surviving edge"
    );
}

#[test]
fn test_get_edge_returns_the_edge_by_id() {
    let (_dir, col) = make_test_collection(None);
    assert!(col.get_edge(7).is_none(), "unknown edge id is absent");
    for id in [10, 20] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }

    let mut props = HashMap::new();
    props.insert("since".to_string(), serde_json::json!(2020));
    col.add_edge(
        GraphEdge::new(7, 10, 20, "KNOWS")
            .unwrap()
            .with_properties(props),
    )
    .unwrap();

    let edge = col.get_edge(7).expect("edge present after add");
    assert_eq!(
        (edge.id(), edge.source(), edge.target(), edge.label()),
        (7, 10, 20, "KNOWS")
    );
    assert_eq!(edge.property("since"), Some(&serde_json::json!(2020)));

    assert!(col.remove_edge(7));
    assert!(col.get_edge(7).is_none(), "edge gone after remove");
}

/// `upsert_node` names a payload and, at most, an embedding: it has no way
/// to state a node's sparse vectors, so it leaves them — with an embedding
/// as without one. Given an embedding it used to upsert the node, and an
/// upsert without sparse vectors drops the stored ones.
#[test]
fn test_upsert_node_keeps_the_sparse_vectors_of_the_node() {
    let (_dir, col) = make_test_collection(Some(2));
    let term = crate::index::sparse::SparseVector::new(vec![(7, 1.0)]);
    let sparse = std::collections::BTreeMap::from([("kw".to_string(), term.clone())]);
    col.inner
        .upsert([Point::with_sparse(
            1,
            vec![1.0, 0.0],
            Some(serde_json::json!({"name": "Ada"})),
            Some(sparse),
        )])
        .unwrap();
    let sparse_ids = || -> Vec<u64> {
        col.inner
            .sparse_hits("kw", &term, 10, None, None)
            .unwrap()
            .iter()
            .map(|hit| hit.point.id)
            .collect()
    };
    assert_eq!(sparse_ids(), vec![1], "seeded");

    col.upsert_node(1, &serde_json::json!({"name": "Ada L."}), None)
        .unwrap();
    assert_eq!(sparse_ids(), vec![1], "payload only");

    col.upsert_node(1, &serde_json::json!({"name": "Ada"}), Some(vec![0.0, 1.0]))
        .unwrap();
    assert_eq!(sparse_ids(), vec![1], "with an embedding");
    assert_eq!(
        col.get_node_payload(1).unwrap(),
        Some(serde_json::json!({"name": "Ada"}))
    );
}

#[test]
fn test_upsert_node_without_vector_stores_payload_only() {
    // No embeddings: the `None`-vector branch delegates to upsert_node_payload.
    let (_dir, col) = make_test_collection(None);
    col.upsert_node(42, &serde_json::json!({"name": "Carol"}), None)
        .unwrap();
    assert_eq!(
        col.get_node_payload(42).unwrap(),
        Some(serde_json::json!({"name": "Carol"}))
    );
    assert!(col.all_node_ids().contains(&42));
    assert!(!col.has_embeddings(), "no embeddings without a dimension");
}

#[test]
fn test_get_edges_filtered_by_label() {
    let (_dir, col) = make_test_collection(None);
    for id in [10, 20, 30, 40] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(1, 10, 20, "KNOWS").unwrap())
        .unwrap();
    col.add_edge(GraphEdge::new(2, 20, 30, "LIKES").unwrap())
        .unwrap();
    col.add_edge(GraphEdge::new(3, 30, 40, "KNOWS").unwrap())
        .unwrap();

    let knows = col.get_edges(Some("KNOWS"));
    assert_eq!(knows.len(), 2, "two KNOWS edges");
    assert!(knows.iter().all(|e| e.label() == "KNOWS"));

    let all = col.get_edges(None);
    assert_eq!(all.len(), 3, "three edges total");
}

#[test]
fn test_node_degree_and_directional_edges() {
    let (_dir, col) = make_test_collection(None);
    for id in [10, 20, 30, 40] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(1, 10, 20, "NEXT").unwrap())
        .unwrap();
    col.add_edge(GraphEdge::new(2, 30, 20, "NEXT").unwrap())
        .unwrap();
    col.add_edge(GraphEdge::new(3, 20, 40, "NEXT").unwrap())
        .unwrap();

    // Node 20: 2 incoming (from 10, 30), 1 outgoing (to 40).
    assert_eq!(col.node_degree(20), (2, 1));
    assert_eq!(col.get_incoming(20).len(), 2);
    let outgoing = col.get_outgoing(20);
    assert_eq!(outgoing.len(), 1);
    assert_eq!(outgoing[0].target(), 40);
}

#[test]
fn test_delete_removes_node_payload() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(10, &serde_json::json!({"k": 1}))
        .unwrap();
    col.upsert_node_payload(20, &serde_json::json!({"k": 2}))
        .unwrap();
    assert_eq!(col.all_node_ids().len(), 2);

    col.delete(&[10]).unwrap();
    assert!(
        col.get(&[10]).expect("test: read")[0].is_none(),
        "deleted node is gone"
    );
    assert!(
        !col.all_node_ids().contains(&10),
        "deleted node leaves the id set"
    );
    assert!(col.get_node_payload(20).unwrap().is_some(), "node 20 stays");
}

#[test]
fn test_scroll_batch_paginates_embedded_nodes() {
    // scroll_batch iterates the point (vector) store, so use embeddings.
    let (_dir, col) = make_test_collection(Some(2));
    for id in [1u64, 2, 3] {
        col.upsert_node(id, &serde_json::json!({"id": id}), Some(vec![1.0, 0.0]))
            .unwrap();
    }
    assert!(!col.is_empty());
    assert_eq!(col.len(), 3);

    let first = col.scroll_batch(None, 2, None).unwrap();
    assert_eq!(first.points.len(), 2, "first page has 2 of 3 nodes");
    let cursor = first.next_cursor.expect("non-empty page yields a cursor");
    let second = col.scroll_batch(Some(cursor), 2, None).unwrap();
    assert_eq!(second.points.len(), 1, "second page has the last node");
    // A page past the end returns no points (and therefore no cursor).
    let tail_cursor = second.next_cursor.expect("page yields a cursor");
    let third = col.scroll_batch(Some(tail_cursor), 2, None).unwrap();
    assert!(third.points.is_empty(), "no points past the end");
    assert!(third.next_cursor.is_none(), "empty page yields no cursor");

    // batch_size 0 is rejected.
    assert!(col.scroll_batch(None, 0, None).is_err());
}

#[test]
fn test_flush_and_flush_full_succeed() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(1, &serde_json::json!({"k": 1}))
        .unwrap();
    col.upsert_node_payload(2, &serde_json::json!({})).unwrap();
    col.add_edge(GraphEdge::new(1, 1, 2, "NEXT").unwrap())
        .unwrap();
    col.flush().expect("fast-path flush succeeds");
    col.flush_full().expect("full durability flush succeeds");
}

#[test]
fn test_reopen_recovers_edges_and_payloads() {
    let dir = tempdir().unwrap();
    let path = dir.path().to_path_buf();
    {
        let col = GraphCollection::create(
            path.clone(),
            "kg",
            None,
            DistanceMetric::Cosine,
            GraphSchema::schemaless(),
        )
        .unwrap();
        col.upsert_node_payload(1, &serde_json::json!({"name": "A"}))
            .unwrap();
        col.upsert_node_payload(2, &serde_json::json!({})).unwrap();
        col.add_edge(GraphEdge::new(5, 1, 2, "NEXT").unwrap())
            .unwrap();
        col.flush_full().unwrap();
    }
    let reopened = GraphCollection::open(path).unwrap();
    assert_eq!(reopened.name(), "kg");
    assert!(reopened.has_edge(5), "edge survives reopen");
    assert_eq!(
        reopened.get_node_payload(1).unwrap(),
        Some(serde_json::json!({"name": "A"}))
    );
}

/// An edge's properties survive a snapshot: `flush` writes `edge_store.bin`
/// and truncates the edge WAL, so the reopened collection reads the edge back
/// from the snapshot alone. Properties were `serde_json::Value`s that postcard
/// cannot deserialize, so such a snapshot failed to load and the collection
/// reopened with no edge at all.
#[cfg(feature = "persistence")]
#[test]
fn test_edge_properties_survive_a_flushed_snapshot_and_reopen() {
    let (dir, col) = make_test_collection(Some(4));
    for id in [1, 2] {
        col.upsert_node(
            id,
            &serde_json::json!({"_labels": ["N"]}),
            Some(vec![1.0, 0.0, 0.0, 0.0]),
        )
        .unwrap();
    }
    let properties = HashMap::from([
        ("since".to_string(), serde_json::json!("2024")),
        ("weight".to_string(), serde_json::json!(0.5)),
        (
            "tags".to_string(),
            serde_json::json!(["a", {"nested": null}]),
        ),
    ]);
    col.add_edge(
        GraphEdge::new(7, 1, 2, "KNOWS")
            .unwrap()
            .with_properties(properties.clone()),
    )
    .unwrap();
    col.add_edge(GraphEdge::new(8, 2, 1, "PLAIN").unwrap())
        .unwrap();
    col.flush().unwrap();
    drop(col);

    let reopened = GraphCollection::open(dir.path().to_path_buf()).unwrap();

    assert_eq!(reopened.edge_count(), 2);
    let edge = reopened
        .get_edge(7)
        .expect("the edge with properties is back");
    assert_eq!(edge.properties(), &properties);
    assert!(reopened.get_edge(8).is_some());
}

/// The files of `dir` that an open moved aside as unreadable edge snapshots.
#[cfg(feature = "persistence")]
fn quarantined_edge_snapshots(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("edge_store.bin.unreadable-"))
        })
        .collect();
    found.sort();
    found
}

/// An `edge_store.bin` that cannot be decoded is moved aside, bytes intact,
/// and the collection opens with the edges its WAL still holds: left in
/// place, the file would be overwritten by the next flush.
#[cfg(feature = "persistence")]
#[test]
fn test_an_undecodable_edge_snapshot_is_quarantined_and_the_wal_replayed() {
    const GARBAGE: &[u8] = b"\xff\xff\xff\xffnot postcard";
    let (dir, col) = make_test_collection(None);
    for id in [1, 2] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    col.add_edge(GraphEdge::new(7, 1, 2, "IN_SNAPSHOT").unwrap())
        .unwrap();
    col.flush().unwrap();
    col.add_edge(GraphEdge::new(8, 2, 1, "IN_WAL").unwrap())
        .unwrap();
    drop(col);
    std::fs::write(dir.path().join("edge_store.bin"), GARBAGE).unwrap();

    let reopened = GraphCollection::open(dir.path().to_path_buf()).unwrap();

    assert!(
        reopened.get_edge(7).is_none(),
        "the snapshot's edges are not invented"
    );
    assert!(
        reopened.get_edge(8).is_some(),
        "the WAL's edges are replayed"
    );
    assert!(!dir.path().join("edge_store.bin").exists());
    let quarantined = quarantined_edge_snapshots(dir.path());
    assert_eq!(quarantined.len(), 1, "{quarantined:?}");
    assert_eq!(std::fs::read(&quarantined[0]).unwrap(), GARBAGE);

    reopened.flush().unwrap();
    drop(reopened);
    let again = GraphCollection::open(dir.path().to_path_buf()).unwrap();
    assert!(again.get_edge(8).is_some());
    assert_eq!(
        std::fs::read(&quarantined[0]).unwrap(),
        GARBAGE,
        "a flush keeps it"
    );
}

/// A snapshot that 7.1.0 wrote with an edge property (the properties as a
/// postcard map) is quarantined on the first 8.0 open, bytes intact.
#[cfg(feature = "persistence")]
#[test]
fn test_a_snapshot_written_with_properties_by_7_1_is_quarantined_intact() {
    /// The 7.1.0 layout of `edge_store.bin`, one edge with a property.
    #[derive(serde::Serialize)]
    struct Edge71 {
        id: u64,
        source: u64,
        target: u64,
        label: String,
        properties: HashMap<String, serde_json::Value>,
    }
    #[derive(serde::Serialize)]
    struct Store71 {
        edges: HashMap<u64, Edge71>,
        outgoing: HashMap<u64, Vec<u64>>,
        incoming: HashMap<u64, Vec<u64>>,
    }
    let edge = Edge71 {
        id: 7,
        source: 1,
        target: 2,
        label: "KNOWS".to_string(),
        properties: HashMap::from([("since".to_string(), serde_json::json!("2024"))]),
    };
    let bytes = postcard::to_allocvec(&Store71 {
        edges: HashMap::from([(7, edge)]),
        outgoing: HashMap::from([(1, vec![7])]),
        incoming: HashMap::from([(2, vec![7])]),
    })
    .unwrap();
    let (dir, col) = make_test_collection(None);
    drop(col);
    std::fs::write(dir.path().join("edge_store.bin"), &bytes).unwrap();

    let reopened = GraphCollection::open(dir.path().to_path_buf()).unwrap();

    assert_eq!(reopened.edge_count(), 0);
    let quarantined = quarantined_edge_snapshots(dir.path());
    assert_eq!(quarantined.len(), 1, "{quarantined:?}");
    assert_eq!(std::fs::read(&quarantined[0]).unwrap(), bytes);
}

/// A snapshot that cannot be read at all (here a directory in its place) is
/// an I/O error: nothing is known about its content, so nothing is moved.
#[cfg(feature = "persistence")]
#[test]
fn test_an_unreadable_edge_snapshot_path_fails_the_open() {
    let (dir, col) = make_test_collection(None);
    drop(col);
    std::fs::create_dir(dir.path().join("edge_store.bin")).unwrap();

    let err = GraphCollection::open(dir.path().to_path_buf())
        .err()
        .expect("an unreadable snapshot path is an error");

    assert!(matches!(err, crate::Error::Io(_)), "{err}");
    assert!(dir.path().join("edge_store.bin").is_dir());
    assert!(quarantined_edge_snapshots(dir.path()).is_empty());
}

/// Properties too deep to be read back are refused before anything is
/// written, one edge or a batch.
#[test]
fn test_edges_with_properties_too_deep_to_read_back_are_refused() {
    let (dir, col) = make_test_collection(None);
    for id in [1, 2] {
        col.upsert_node_payload(id, &serde_json::json!({})).unwrap();
    }
    let mut deep = serde_json::json!(1);
    for _ in 0..crate::validation::MAX_VALUE_DEPTH {
        deep = serde_json::json!([deep]);
    }
    let too_deep = GraphEdge::new(7, 1, 2, "DEEP")
        .unwrap()
        .with_properties(HashMap::from([("k".to_string(), deep)]));
    let fine = GraphEdge::new(8, 1, 2, "FINE").unwrap();

    let single = col.add_edge(too_deep.clone()).unwrap_err();
    let batch = col.add_edges_batch(vec![fine, too_deep]).unwrap_err();

    assert!(
        matches!(single, crate::Error::SchemaValidation(_)),
        "{single}"
    );
    assert!(
        matches!(batch, crate::Error::SchemaValidation(_)),
        "{batch}"
    );
    assert_eq!(col.edge_count(), 0, "the batch writes nothing");
    #[cfg(feature = "persistence")]
    {
        let wal = crate::collection::graph::edge_wal::wal_path_for_edges(dir.path());
        let logged = std::fs::metadata(wal).map_or(0, |m| m.len());
        assert_eq!(logged, 0, "nothing reaches the edge WAL");
    }
    #[cfg(not(feature = "persistence"))]
    drop(dir);
}

// -------------------------------------------------------------------------
// Graph range indexes: derived from every node payload, like the label index
// -------------------------------------------------------------------------
//
// A MATCH range predicate (`n.age > 10`) takes its candidates from the
// `label.property` range index whenever that index exists, so an index that
// misses a node hides it from the result with no error. Each test asserts both
// what MATCH returns and what the index itself holds: a stale entry only
// widens the candidate set, which the WHERE re-check then narrows, so the
// index read is what tells a correct index from a merely harmless one.

/// The ids `MATCH (n:P) WHERE n.age > {floor}` returns, sorted.
fn matched_older_than(collection: &Collection, floor: i64) -> Vec<u64> {
    let sql = format!("MATCH (n:P) WHERE n.age > {floor} RETURN n LIMIT 100");
    let mut ids: Vec<u64> = collection
        .execute_query_str(&sql, &HashMap::new())
        .unwrap()
        .iter()
        .map(|result| result.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The ids the `P.age` range index resolves `> floor` to, sorted: the
/// candidate set the MATCH prefilter reads. Empty when no such index exists.
fn indexed_older_than(collection: &Collection, floor: i64) -> Vec<u64> {
    let mut ids = collection
        .graph_range_lookup_gt("P", "age", &serde_json::json!(floor))
        .unwrap_or_default();
    ids.sort_unstable();
    ids
}

fn assert_older_than(collection: &Collection, floor: i64, expected: &[u64]) {
    assert_eq!(
        matched_older_than(collection, floor),
        expected,
        "MATCH (n:P) WHERE n.age > {floor}"
    );
    assert_eq!(
        indexed_older_than(collection, floor),
        expected,
        "the P.age range index above {floor}"
    );
}

fn aged(age: i64) -> serde_json::Value {
    serde_json::json!({ "_labels": ["P"], "age": age })
}

#[test]
fn a_node_written_after_a_flushed_reopen_leaves_the_earlier_nodes_matchable() {
    let dir = tempdir().unwrap();
    {
        let col = GraphCollection::create(
            dir.path().to_path_buf(),
            "kg",
            None,
            DistanceMetric::Cosine,
            GraphSchema::schemaless(),
        )
        .unwrap();
        col.upsert_node_payload(1, &aged(30)).unwrap();
        col.flush().unwrap();
    }
    let col = GraphCollection::open(dir.path().to_path_buf()).unwrap();
    assert_older_than(&col.inner, 10, &[1]);

    col.upsert_node_payload(2, &aged(40)).unwrap();

    assert_older_than(&col.inner, 10, &[1, 2]);
}

#[test]
fn a_node_written_after_an_unflushed_reopen_leaves_the_replayed_nodes_matchable() {
    let dir = tempdir().unwrap();
    {
        let col = GraphCollection::create(
            dir.path().to_path_buf(),
            "kg",
            Some(4),
            DistanceMetric::Cosine,
            GraphSchema::schemaless(),
        )
        .unwrap();
        col.upsert_node_payload(1, &aged(30)).unwrap();
        col.upsert_node(2, &aged(40), Some(vec![1.0, 0.0, 0.0, 0.0]))
            .unwrap();
        // Dropped without a flush: both payloads come back from the WAL.
    }
    let col = GraphCollection::open(dir.path().to_path_buf()).unwrap();
    assert_older_than(&col.inner, 10, &[1, 2]);

    col.upsert_node_payload(3, &aged(50)).unwrap();

    assert_older_than(&col.inner, 10, &[1, 2, 3]);
}

#[test]
fn a_node_upserted_with_a_vector_is_matched_by_a_range_predicate() {
    let (_dir, col) = make_test_collection(Some(4));
    col.upsert_node_payload(1, &aged(30)).unwrap();

    col.upsert_node(2, &aged(40), Some(vec![1.0, 0.0, 0.0, 0.0]))
        .unwrap();

    assert_older_than(&col.inner, 10, &[1, 2]);
}

#[test]
fn points_upserted_in_a_batch_are_matched_by_a_range_predicate() {
    let (_dir, col) = make_test_collection(Some(4));
    col.inner
        .upsert([
            Point::new(1, vec![1.0, 0.0, 0.0, 0.0], Some(aged(30))),
            Point::new(2, vec![0.0, 1.0, 0.0, 0.0], Some(aged(40))),
        ])
        .unwrap();

    col.upsert_node_payload(3, &aged(50)).unwrap();

    assert_older_than(&col.inner, 10, &[1, 2, 3]);
}

#[test]
fn a_node_upserted_as_metadata_is_matched_by_a_range_predicate() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(1, &aged(30)).unwrap();

    col.inner
        .upsert_metadata([Point::metadata_only(2, aged(40))])
        .unwrap();

    assert_older_than(&col.inner, 10, &[1, 2]);
}

#[test]
fn a_node_bulk_upserted_is_matched_by_a_range_predicate() {
    let (_dir, col) = make_test_collection(Some(4));
    col.upsert_node_payload(1, &aged(30)).unwrap();

    col.inner
        .upsert_bulk(&[Point::new(2, vec![1.0, 0.0, 0.0, 0.0], Some(aged(40)))])
        .unwrap();

    assert_older_than(&col.inner, 10, &[1, 2]);
}

#[test]
fn a_node_bulk_upserted_from_raw_vectors_is_matched_by_a_range_predicate() {
    let (_dir, col) = make_test_collection(Some(4));
    col.upsert_node_payload(1, &aged(30)).unwrap();

    col.inner
        .upsert_bulk_from_raw(&[1.0, 0.0, 0.0, 0.0], &[2], 4, Some(&[Some(aged(40))]))
        .unwrap();

    assert_older_than(&col.inner, 10, &[1, 2]);
}

#[test]
fn an_update_moves_one_node_out_of_the_range_and_another_into_it() {
    let (_dir, col) = make_test_collection(Some(4));
    col.upsert_node_payload(1, &aged(30)).unwrap();
    col.upsert_node_payload(2, &aged(50)).unwrap();
    col.upsert_node_payload(3, &aged(5)).unwrap();

    col.upsert_node(1, &aged(5), Some(vec![1.0, 0.0, 0.0, 0.0]))
        .unwrap();
    col.upsert_node(3, &aged(70), Some(vec![0.0, 1.0, 0.0, 0.0]))
        .unwrap();

    assert_older_than(&col.inner, 10, &[2, 3]);
}

#[test]
fn a_deleted_node_leaves_the_range_index() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(1, &aged(30)).unwrap();
    col.upsert_node_payload(2, &aged(40)).unwrap();

    col.delete(&[1]).unwrap();

    assert_older_than(&col.inner, 10, &[2]);
}

#[test]
fn a_node_deleted_from_a_metadata_only_collection_leaves_the_range_index() {
    let dir = tempdir().unwrap();
    let collection = Collection::create_metadata_only(dir.path().to_path_buf(), "meta").unwrap();
    collection.store_node_payload(1, &aged(30)).unwrap();
    collection.store_node_payload(2, &aged(40)).unwrap();

    collection.delete(&[1]).unwrap();

    assert_older_than(&collection, 10, &[2]);
}

// -------------------------------------------------------------------------
// The range prefilter is a superset of what WHERE accepts
// -------------------------------------------------------------------------
//
// The prefilter only rejects, so every node it drops must be one WHERE would
// have rejected too. Each case below is one where the index ordering and the
// WHERE comparison used to disagree.

/// The ids `MATCH (n:P) [WHERE {condition}]` returns, sorted.
fn matched_where(collection: &Collection, condition: Option<&str>) -> Vec<u64> {
    let filter = condition.map_or_else(String::new, |c| format!("WHERE {c} "));
    let sql = format!("MATCH (n:P) {filter}RETURN n LIMIT 100");
    let mut ids: Vec<u64> = collection
        .execute_query_str(&sql, &HashMap::new())
        .unwrap()
        .iter()
        .map(|result| result.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

fn labelled(properties: serde_json::Value) -> serde_json::Value {
    let mut payload = properties;
    payload["_labels"] = serde_json::json!(["P"]);
    payload
}

#[test]
fn a_float_equality_finds_only_the_exact_value() {
    // 8.0.0 removed the `0.001` tolerance a MATCH WHERE float equality had:
    // `0.5004` is not `0.5`.
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(1, &labelled(serde_json::json!({ "w": 0.5004 })))
        .unwrap();
    col.upsert_node_payload(2, &labelled(serde_json::json!({ "w": 0.5 })))
        .unwrap();
    col.upsert_node_payload(3, &labelled(serde_json::json!({ "w": 0.7 })))
        .unwrap();

    assert_eq!(matched_where(&col.inner, Some("n.w = 0.5")), vec![2]);
    assert_eq!(matched_where(&col.inner, Some("n.w = 0.5004")), vec![1]);
}

#[test]
fn an_integer_bound_above_2_pow_53_does_not_hide_the_next_integer() {
    let (_dir, col) = make_test_collection(None);
    // 2^53 + 1 rounds onto the bound 2^53 as an f64; 2^53 + 10 does not.
    col.upsert_node_payload(1, &aged(9_007_199_254_740_993))
        .unwrap();
    col.upsert_node_payload(2, &aged(9_007_199_254_741_002))
        .unwrap();

    assert_eq!(
        matched_where(&col.inner, Some("n.age > 9007199254740992")),
        vec![1, 2]
    );
    assert_eq!(
        matched_where(&col.inner, Some("n.age < 9007199254741002")),
        vec![1]
    );
}

#[test]
fn a_negative_zero_satisfies_a_zero_bound() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(1, &labelled(serde_json::json!({ "w": -0.0 })))
        .unwrap();
    col.upsert_node_payload(2, &labelled(serde_json::json!({ "w": 1.5 })))
        .unwrap();

    assert_eq!(matched_where(&col.inner, Some("n.w >= 0.0")), vec![1, 2]);
}

#[test]
fn a_top_level_dotted_key_does_not_hide_a_nested_property() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(1, &labelled(serde_json::json!({ "a": { "b": 5 } })))
        .unwrap();
    // WHERE reads `n.a.b` as a nested path, which this node does not have.
    col.upsert_node_payload(2, &labelled(serde_json::json!({ "a.b": 7 })))
        .unwrap();

    assert_eq!(matched_where(&col.inner, Some("n.a.b > 1")), vec![1]);
    assert!(
        !col.inner
            .graph
            .graph_range_indexes
            .read()
            .contains_key("P.a.b"),
        "a dotted top-level key is unreachable by WHERE and must not be indexed"
    );
}

#[test]
fn only_scalar_properties_are_range_indexed() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(
        1,
        &labelled(serde_json::json!({
            "age": 30,
            "name": "ada",
            "gone": null,
            "tags": [1, 2],
            "meta": { "x": 1 },
        })),
    )
    .unwrap();

    let mut keys: Vec<String> = col
        .inner
        .graph
        .graph_range_indexes
        .read()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert_eq!(keys, ["P.age", "P.gone", "P.name"]);
    // An array or an object never satisfies an index-eligible predicate.
    assert!(matched_where(&col.inner, Some("n.tags = 1")).is_empty());
    assert_eq!(matched_where(&col.inner, Some("n.age = 30")), vec![1]);
}

// -------------------------------------------------------------------------
// Bulk upserts: a point without a payload leaves the stored payload alone
// -------------------------------------------------------------------------
//
// Both bulk paths store nothing for such a point, so every index derived
// from the payload must also be left as it is.

fn bio_node(age: i64) -> serde_json::Value {
    serde_json::json!({ "_labels": ["P"], "age": age, "bio": "zebra crossing" })
}

/// Persists an ANALYZE, so the write paths maintain the `age` histogram.
fn analyze_and_persist(collection: &Collection) {
    let stats = collection.analyze().unwrap();
    collection.write_stats_guarded(&stats).unwrap();
}

/// How many values the persisted `age` histogram counts.
fn age_histogram_count(dir: &std::path::Path) -> u64 {
    let bytes = std::fs::read(dir.join("collection.stats.json")).unwrap();
    let stats: crate::collection::stats::CollectionStats = serde_json::from_slice(&bytes).unwrap();
    stats
        .get_column_histogram("age")
        .expect("ANALYZE built an age histogram")
        .buckets
        .iter()
        .map(|bucket| bucket.count)
        .sum()
}

/// Asserts that of nodes 1 and 2, both older than 10 and both carrying
/// "zebra" when whole, `ids` are in the label index, the range index, BM25
/// and the histogram.
fn assert_indexed(collection: &Collection, dir: &std::path::Path, ids: &[u64]) {
    assert_eq!(matched_where(collection, None), ids, "label index");
    assert_older_than(collection, 10, ids);
    let mut text: Vec<u64> = collection
        .text_search("zebra", 10)
        .unwrap()
        .iter()
        .map(|result| result.point.id)
        .collect();
    text.sort_unstable();
    assert_eq!(text, ids, "BM25");
    assert_eq!(age_histogram_count(dir), ids.len() as u64, "age histogram");
}

fn two_embedded_bio_nodes() -> (TempDir, GraphCollection) {
    let (dir, col) = make_test_collection(Some(4));
    col.upsert_node(1, &bio_node(30), Some(vec![1.0, 0.0, 0.0, 0.0]))
        .unwrap();
    col.upsert_node(2, &bio_node(40), Some(vec![0.0, 1.0, 0.0, 0.0]))
        .unwrap();
    analyze_and_persist(&col.inner);
    (dir, col)
}

/// An upsert replaces the row: without a payload, the node keeps none, and
/// leaves every index of its payload.
#[test]
fn a_node_upserted_in_bulk_without_its_payload_leaves_the_indexes() {
    let (dir, col) = two_embedded_bio_nodes();

    col.inner
        .upsert_bulk(&[Point::new(1, vec![0.0, 0.0, 1.0, 0.0], None)])
        .unwrap();

    assert_eq!(col.get_node_payload(1).unwrap(), None);
    assert_indexed(&col.inner, dir.path(), &[2]);
}

/// Vectors alone say nothing of the payloads: this is how a node is given
/// another embedding.
#[test]
fn re_embedding_a_node_through_upsert_bulk_from_raw_keeps_its_payload_indexed() {
    let (dir, col) = two_embedded_bio_nodes();

    col.inner
        .upsert_bulk_from_raw(&[0.0, 0.0, 1.0, 0.0], &[1], 4, None)
        .unwrap();

    assert_eq!(col.get_node_payload(1).unwrap(), Some(bio_node(30)));
    assert_indexed(&col.inner, dir.path(), &[1, 2]);
}

#[test]
fn a_none_payload_in_upsert_bulk_from_raw_leaves_the_indexes() {
    let (dir, col) = two_embedded_bio_nodes();

    col.inner
        .upsert_bulk_from_raw(&[0.0, 0.0, 1.0, 0.0], &[1], 4, Some(&[None]))
        .unwrap();

    assert_eq!(col.get_node_payload(1).unwrap(), None);
    assert_indexed(&col.inner, dir.path(), &[2]);
}

#[test]
fn a_payload_then_none_for_one_id_in_upsert_bulk_ends_without_one() {
    let (dir, col) = two_embedded_bio_nodes();

    col.inner
        .upsert_bulk(&[
            Point::new(1, vec![0.0, 0.0, 1.0, 0.0], Some(bio_node(35))),
            Point::new(1, vec![0.0, 0.0, 0.0, 1.0], None),
        ])
        .unwrap();

    assert_eq!(col.get_node_payload(1).unwrap(), None);
    assert_indexed(&col.inner, dir.path(), &[2]);
}

#[test]
fn none_then_a_payload_for_one_id_in_upsert_bulk_from_raw_replaces_the_old_one() {
    let (dir, col) = two_embedded_bio_nodes();
    col.inner.create_index("age").unwrap();

    col.inner
        .upsert_bulk_from_raw(
            &[0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
            &[1, 1],
            4,
            Some(&[None, Some(bio_node(35))]),
        )
        .unwrap();

    assert_eq!(col.get_node_payload(1).unwrap(), Some(bio_node(35)));
    assert_indexed(&col.inner, dir.path(), &[1, 2]);
    assert_older_than(&col.inner, 32, &[1, 2]);
    assert_eq!(
        col.inner
            .secondary_index_lookup(
                "age",
                &crate::index::JsonValue::from_json(&serde_json::json!(30)).unwrap(),
            )
            .unwrap_or_default(),
        Vec::<u64>::new(),
        "the superseded age must leave the secondary index"
    );
}

#[test]
fn a_node_bulk_upserted_is_found_through_a_secondary_index() {
    let (_dir, col) = make_test_collection(Some(4));
    col.inner.create_index("age").unwrap();

    col.inner
        .upsert_bulk(&[Point::new(1, vec![1.0, 0.0, 0.0, 0.0], Some(aged(30)))])
        .unwrap();

    let thirty = crate::index::JsonValue::from_json(&serde_json::json!(30)).unwrap();
    assert_eq!(
        col.inner.secondary_index_lookup("age", &thirty),
        Some(vec![1])
    );
}

#[test]
fn a_duplicate_id_in_one_upsert_resolves_to_its_last_payload() {
    let (_dir, col) = make_test_collection(Some(4));
    col.upsert_node_payload(2, &aged(40)).unwrap();

    col.inner
        .upsert([
            Point::new(1, vec![1.0, 0.0, 0.0, 0.0], Some(aged(30))),
            Point::new(1, vec![0.0, 1.0, 0.0, 0.0], Some(aged(5))),
        ])
        .unwrap();

    assert_older_than(&col.inner, 10, &[2]);
    assert_older_than(&col.inner, 0, &[1, 2]);
}

#[test]
fn a_node_id_above_u32_max_follows_its_payload_in_the_range_index() {
    let big = 1_u64 << 40;
    let (_dir, col) = make_test_collection(Some(4));
    col.upsert_node(big, &aged(30), Some(vec![1.0, 0.0, 0.0, 0.0]))
        .unwrap();
    col.upsert_node_payload(2, &aged(40)).unwrap();
    assert_older_than(&col.inner, 10, &[2, big]);

    // `Collection::upsert` with no payload deletes the stored one.
    col.inner
        .upsert([Point::new(big, vec![0.0, 1.0, 0.0, 0.0], None)])
        .unwrap();

    assert_eq!(col.get_node_payload(big).unwrap(), None);
    assert_older_than(&col.inner, 10, &[2]);
}

// ---------------------------------------------------------------------------
// len / is_empty / get count and read every stored node
// ---------------------------------------------------------------------------

/// A graph without embeddings stores every node as a payload: `len`,
/// `is_empty` and `get` see them all, as `all_node_ids` lists them.
#[test]
fn test_len_is_empty_and_get_see_the_nodes_of_a_graph_without_embeddings() {
    let (_dir, col) = make_test_collection(None);
    assert_eq!(col.len(), 0);
    assert!(col.is_empty());

    col.upsert_node_payload(10, &serde_json::json!({"name": "Alice"}))
        .unwrap();
    col.upsert_node_payload(20, &serde_json::json!({"name": "Bob"}))
        .unwrap();
    assert_eq!(col.len(), 2);
    assert!(!col.is_empty());
    assert_eq!(col.len(), col.all_node_ids().len());

    let got = col.get(&[10, 30, 20]).expect("test: read");
    let alice = got[0].as_ref().expect("a payload-only node is read");
    assert_eq!(alice.id, 10);
    assert!(alice.vector.is_empty(), "no embedding: an empty vector");
    assert_eq!(alice.payload, Some(serde_json::json!({"name": "Alice"})));
    assert!(got[1].is_none(), "an id naming no node reads None");
    assert_eq!(got[2].as_ref().map(|p| p.id), Some(20));

    col.delete(&[10]).unwrap();
    assert_eq!(col.len(), 1);
    assert!(col.get(&[10]).expect("test: read")[0].is_none());
    col.delete(&[20]).unwrap();
    assert!(col.is_empty());
}

/// In a graph with embeddings a node may carry a vector, a payload or both:
/// each is counted once, and `get` returns each with what it stores.
#[test]
fn test_len_counts_each_node_of_a_mixed_graph_once() {
    let (_dir, col) = make_test_collection(Some(2));
    // Vector and payload.
    col.upsert_node(1, &serde_json::json!({"k": 1}), Some(vec![1.0, 0.0]))
        .unwrap();
    // Payload only.
    col.upsert_node_payload(2, &serde_json::json!({"k": 2}))
        .unwrap();
    // Vector only (no payload): reachable through the inner store.
    col.inner
        .upsert(vec![Point::new(3, vec![0.0, 1.0], None)])
        .unwrap();

    assert_eq!(col.len(), 3, "no node is counted twice");
    assert!(!col.is_empty());
    assert_eq!(col.len(), col.all_node_ids().len());

    let got = col.get(&[1, 2, 3, 4]).expect("test: read");
    let both = got[0].as_ref().expect("node 1");
    assert_eq!(both.vector, vec![1.0, 0.0]);
    assert_eq!(both.payload, Some(serde_json::json!({"k": 1})));
    let payload_only = got[1].as_ref().expect("node 2");
    assert!(payload_only.vector.is_empty());
    assert_eq!(payload_only.payload, Some(serde_json::json!({"k": 2})));
    let vector_only = got[2].as_ref().expect("node 3");
    assert_eq!(vector_only.vector, vec![0.0, 1.0]);
    assert_eq!(vector_only.payload, None);
    assert!(got[3].is_none());

    // A graph whose only node is payload-only is not empty.
    let (_dir2, payload_graph) = make_test_collection(Some(2));
    payload_graph
        .upsert_node_payload(7, &serde_json::json!({}))
        .unwrap();
    assert!(!payload_graph.is_empty());
    assert_eq!(payload_graph.len(), 1);
}

/// `AnyCollection`'s graph arm reports the same node count.
#[test]
fn test_any_collection_counts_the_nodes_of_a_graph() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(10, &serde_json::json!({})).unwrap();
    let any = crate::collection::AnyCollection::Graph(col.clone());
    assert_eq!(any.point_count(), 1);
    assert!(!any.is_empty());
    assert_eq!(
        any.get(&[10]).expect("test: read")[0]
            .as_ref()
            .map(|p| p.id),
        Some(10)
    );
}

/// Every size a graph reports is its node count: `AnyCollection::config`'s
/// `point_count` and the diagnostics' `point_count` agree with `len`. Both
/// used to read the vector store, so a graph without embeddings holding a
/// node reported `point_count: 0` beside `is_empty() == false`. What is about
/// vectors stays about vectors: such a graph has none to search.
#[test]
fn test_every_size_a_payload_only_graph_reports_is_its_node_count() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(10, &serde_json::json!({})).unwrap();
    col.upsert_node_payload(20, &serde_json::json!({})).unwrap();
    let any = crate::collection::AnyCollection::Graph(col.clone());
    assert_eq!(any.config().point_count, 2);

    for diag in [col.diagnostics(), any.diagnostics()] {
        assert_eq!(diag.point_count, 2);
        assert!(!diag.has_vectors, "no node carries an embedding");
        assert!(!diag.search_ready);
        assert_eq!(diag.index_health, crate::collection::IndexHealth::Empty);
    }
}

/// In a graph with embeddings the node count includes the payload-only
/// nodes, while `has_vectors` and the index health follow the embeddings.
#[test]
fn test_a_mixed_graph_reports_its_nodes_and_its_embeddings_apart() {
    let (_dir, col) = make_test_collection(Some(2));
    col.upsert_node(1, &serde_json::json!({}), Some(vec![1.0, 0.0]))
        .unwrap();
    col.upsert_node_payload(2, &serde_json::json!({})).unwrap();
    let any = crate::collection::AnyCollection::Graph(col.clone());
    assert_eq!(any.config().point_count, 2);
    let diag = col.diagnostics();
    assert_eq!(diag.point_count, 2);
    assert!(diag.has_vectors);
    assert!(diag.search_ready);
    assert_eq!(diag.index_health, crate::collection::IndexHealth::Healthy);
}

/// An embedding search tags each row's score as its `vector_score`, as a
/// vector collection's search does.
#[test]
fn test_search_by_embedding_tags_the_vector_score() {
    let (_dir, col) = make_test_collection(Some(2));
    col.upsert_node(1, &serde_json::json!({}), Some(vec![1.0, 0.0]))
        .unwrap();
    col.upsert_node(2, &serde_json::json!({}), Some(vec![0.6, 0.8]))
        .unwrap();
    let rows = col.search_by_embedding(&[1.0, 0.0], 2).unwrap();
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(
            row.component_scores.as_deref(),
            Some(&[("vector_score", row.score)][..])
        );
    }
}

/// `len` is a storage count, a vector collection's convention: a node whose
/// TTL has passed is counted until the sweep removes it, while `get` already
/// hides it — in a graph as in a vector collection (`Collection::len` reads
/// the cached `point_count`, `Collection::get` filters expired points).
#[test]
fn test_len_counts_an_expired_unswept_node_that_get_hides() {
    let (_dir, graph) = make_test_collection(None);
    let expired = serde_json::Value::Object(serde_json::Map::from_iter([(
        crate::expiry::EXPIRES_AT_KEY.to_string(),
        serde_json::json!(1),
    )]));
    graph.upsert_node_payload(1, &expired).unwrap();
    graph
        .upsert_node_payload(2, &serde_json::json!({ "live": true }))
        .unwrap();

    assert_eq!(graph.len(), 2);
    assert!(graph.get(&[1]).expect("test: read")[0].is_none());
    assert!(graph.get(&[2]).expect("test: read")[0].is_some());

    let vectors = tempdir().unwrap();
    let collection =
        Collection::create(vectors.path().to_path_buf(), 2, DistanceMetric::Cosine).unwrap();
    collection
        .upsert(vec![crate::point::Point::new(
            1,
            vec![1.0, 0.0],
            Some(expired),
        )])
        .unwrap();
    assert_eq!(collection.len(), 1);
    assert!(collection.get(&[1]).expect("test: read")[0].is_none());
}

/// A graph without embeddings refuses a search as every other entry point
/// refuses a query vector on a collection that stores none (`VELES-015`),
/// and a wrong dimension as `VELES-004`; it used to answer `VELES-014`, the
/// code of a vector *write*.
#[test]
fn test_search_on_a_graph_without_embeddings_is_refused_with_veles_015() {
    let (_dir, plain) = make_test_collection(None);
    for refused in [
        plain.search(&[1.0, 0.0], 1),
        plain.search_by_embedding(&[1.0, 0.0], 1),
    ] {
        assert_eq!(refused.expect_err("no embeddings").code(), "VELES-015");
    }
    let (_dir, embedded) = make_test_collection(Some(2));
    let wrong = embedded.search(&[1.0, 0.0, 0.0], 1);
    assert_eq!(wrong.expect_err("wrong dimension").code(), "VELES-004");
}

/// A vector written to a graph without embeddings is refused as a metadata
/// collection refuses it (`VELES-014`), on every write entry point; it was
/// refused as a dimension mismatch against 0 (`VELES-004`).
#[test]
fn test_a_vector_written_to_a_graph_without_embeddings_is_refused_with_veles_014() {
    let (_dir, plain) = make_test_collection(None);
    let point = || crate::Point::new(5, vec![1.0, 0.0], None);
    let inner = &plain.inner;
    let refusals = [
        inner.upsert([point()]),
        inner.upsert_bulk(&[point()]).map(|_| ()),
        inner
            .upsert_bulk_from_raw(&[1.0, 0.0], &[5], 2, None)
            .map(|_| ()),
    ];
    for refused in refusals {
        assert_eq!(refused.expect_err("no embeddings").code(), "VELES-014");
    }
    assert_eq!(plain.len(), 0, "a refused write commits nothing");
}

/// A TTL-expired node is invisible to `get` (`get_stored_nodes`) — and so
/// must be to the embedding search on the same collection, as it is to
/// every vector-collection search (`expiry.rs`).
#[test]
fn test_search_by_embedding_excludes_ttl_expired_node() {
    let (_dir, col) = make_test_collection(Some(4));
    col.upsert_node(
        10,
        &serde_json::json!({"name": "expired", "_veles_expires_at": 1_000_u64}),
        Some(vec![1.0, 0.0, 0.0, 0.0]),
    )
    .unwrap();
    col.upsert_node(
        20,
        &serde_json::json!({"name": "live"}),
        Some(vec![0.0, 1.0, 0.0, 0.0]),
    )
    .unwrap();

    assert!(
        col.get(&[10]).expect("test: read")[0].is_none(),
        "get hides the expired node"
    );
    let ids: Vec<u64> = col
        .search_by_embedding(&[1.0, 0.0, 0.0, 0.0], 10)
        .unwrap()
        .iter()
        .map(|r| r.point.id)
        .collect();
    assert_eq!(
        ids,
        vec![20],
        "expired node 10 must not be returned by search"
    );
}

/// `get_node_payload` reads a node by the rule `get` reads it by
/// (`expiry.rs`): a TTL-expired node the sweep has not removed
/// yet has no payload to return.
#[test]
fn test_get_node_payload_hides_ttl_expired_node() {
    let (_dir, col) = make_test_collection(None);
    col.upsert_node_payload(
        10,
        &serde_json::json!({"name": "expired", "_veles_expires_at": 1_000_u64}),
    )
    .unwrap();
    col.upsert_node_payload(20, &serde_json::json!({"name": "live"}))
        .unwrap();

    assert!(
        col.get(&[10]).expect("test: read")[0].is_none(),
        "get hides the expired node"
    );
    assert!(col.get_node_payload(10).unwrap().is_none());
    let live = col.get_node_payload(20).unwrap().expect("a live node");
    assert_eq!(live["name"], "live");
}
