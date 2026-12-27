use super::*;

// --- validate_dimension ---

#[test]
fn validate_dimension_matching_returns_ok() {
    assert!(validate_dimension(128, 128).is_ok());
}

#[test]
fn validate_dimension_zero_matches_zero() {
    assert!(validate_dimension(0, 0).is_ok());
}

#[test]
fn validate_dimension_mismatch_returns_error() {
    let err = validate_dimension(128, 64).unwrap_err();
    assert!(
        matches!(
            err,
            AgentMemoryError::DimensionMismatch {
                expected: 128,
                actual: 64
            }
        ),
        "Expected DimensionMismatch, got: {err:?}"
    );
}

#[test]
fn validate_dimension_swapped_values_are_distinct() {
    // validate_dimension(64, 128) should give expected=64, actual=128
    let err = validate_dimension(64, 128).unwrap_err();
    assert!(matches!(
        err,
        AgentMemoryError::DimensionMismatch {
            expected: 64,
            actual: 128
        }
    ));
}

// --- rebuild_stored_ids ---

#[test]
#[expect(clippy::significant_drop_tightening)] // Reason: the guard under test is held to the assertion on purpose
fn rebuild_stored_ids_populates_from_points() {
    let stored_ids = RwLock::new(HashSet::new());
    let points = vec![
        Point::without_payload(10, vec![0.0; 4]),
        Point::without_payload(20, vec![0.0; 4]),
        Point::without_payload(30, vec![0.0; 4]),
    ];

    rebuild_stored_ids(&stored_ids, &points);

    let ids = stored_ids.read();
    assert_eq!(ids.len(), 3);
    assert!(ids.contains(&10));
    assert!(ids.contains(&20));
    assert!(ids.contains(&30));
}

#[test]
#[expect(clippy::significant_drop_tightening)] // Reason: the guard under test is held to the assertion on purpose
fn rebuild_stored_ids_clears_previous_ids() {
    let mut initial = HashSet::new();
    initial.insert(1);
    initial.insert(2);
    let stored_ids = RwLock::new(initial);

    let points = vec![Point::without_payload(99, vec![0.0; 4])];
    rebuild_stored_ids(&stored_ids, &points);

    let ids = stored_ids.read();
    assert_eq!(ids.len(), 1);
    assert!(ids.contains(&99));
    assert!(!ids.contains(&1));
    assert!(!ids.contains(&2));
}

#[test]
fn rebuild_stored_ids_empty_points_clears_all() {
    let mut initial = HashSet::new();
    initial.insert(5);
    let stored_ids = RwLock::new(initial);

    rebuild_stored_ids(&stored_ids, &[]);

    assert!(stored_ids.read().is_empty());
}

#[test]
#[expect(clippy::significant_drop_tightening)] // Reason: the guard under test is held to the assertion on purpose
fn rebuild_stored_ids_deduplicates() {
    let stored_ids = RwLock::new(HashSet::new());
    let points = vec![
        Point::without_payload(1, vec![0.0; 4]),
        Point::without_payload(1, vec![1.0; 4]), // same ID
    ];

    rebuild_stored_ids(&stored_ids, &points);

    let ids = stored_ids.read();
    assert_eq!(ids.len(), 1);
    assert!(ids.contains(&1));
}

// --- filter_live_far_end ---

use crate::agent::ttl::{MemoryKind, MemoryTtl};
use crate::collection::graph::GraphEdge;

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "RELATES").expect("non-empty label")
}

#[test]
fn filter_live_far_end_keeps_edges_whose_far_end_is_not_tracked() {
    let ttl = MemoryTtl::new();
    let edges = vec![edge(1, 10, 20), edge(2, 10, 21)];

    let kept = filter_live_far_end(edges.clone(), &ttl, MemoryKind::Semantic, GraphEdge::target);

    assert_eq!(kept, edges);
}

#[test]
fn filter_live_far_end_drops_edges_whose_far_end_expired() {
    let ttl = MemoryTtl::new();
    ttl.set_expiry(MemoryKind::Semantic, 21, 0); // 0 <= now() => expired
    let edges = vec![edge(1, 10, 20), edge(2, 10, 21)];

    let kept = filter_live_far_end(edges, &ttl, MemoryKind::Semantic, GraphEdge::target);

    assert_eq!(kept, vec![edge(1, 10, 20)]);
}

#[test]
fn filter_live_far_end_checks_source_for_incoming_edges() {
    let ttl = MemoryTtl::new();
    ttl.set_expiry(MemoryKind::Semantic, 10, 0); // source of edge 1 expired
    let edges = vec![edge(1, 10, 20), edge(2, 11, 20)];

    let kept = filter_live_far_end(edges, &ttl, MemoryKind::Semantic, GraphEdge::source);

    assert_eq!(kept, vec![edge(2, 11, 20)]);
}

#[test]
fn filter_live_far_end_scopes_expiry_to_the_given_kind() {
    let ttl = MemoryTtl::new();
    // Expired under a different subsystem — must not affect Semantic's view.
    ttl.set_expiry(MemoryKind::Episodic, 20, 0);
    let edges = vec![edge(1, 10, 20)];

    let kept = filter_live_far_end(edges.clone(), &ttl, MemoryKind::Semantic, GraphEdge::target);

    assert_eq!(kept, edges);
}

// --- open_collection (requires persistence + tempdir) ---

#[cfg(feature = "persistence")]
mod persistence_tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn open_or_create_creates_new_collection() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(tmp.path()).unwrap();

        let dim = open_collection(&db, "test_coll", 64, OnMissing::Create).unwrap();
        assert_eq!(dim, 64);

        // Collection should now be retrievable.
        assert!(db.get_vector_collection("test_coll").is_some());
    }

    #[test]
    fn open_refuses_an_absent_collection_without_creating_it() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(tmp.path()).unwrap();

        let err = open_collection(&db, "absent", 64, OnMissing::Refuse).unwrap_err();

        assert!(matches!(err, AgentMemoryError::NotFound(_)), "{err:?}");
        assert!(db.get_vector_collection("absent").is_none());
    }

    #[test]
    fn open_or_create_returns_existing_with_matching_dim() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(tmp.path()).unwrap();

        // First call creates.
        open_collection(&db, "my_coll", 128, OnMissing::Create).unwrap();

        // Second call with same dim should succeed.
        let dim = open_collection(&db, "my_coll", 128, OnMissing::Create).unwrap();
        assert_eq!(dim, 128);
    }

    #[test]
    fn open_or_create_errors_on_dimension_mismatch() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(tmp.path()).unwrap();

        open_collection(&db, "dim_coll", 64, OnMissing::Create).unwrap();

        let err = open_collection(&db, "dim_coll", 128, OnMissing::Create).unwrap_err();
        assert!(
            matches!(
                err,
                AgentMemoryError::DimensionMismatch {
                    expected: 64,
                    actual: 128
                }
            ),
            "Expected DimensionMismatch, got: {err:?}"
        );
    }

    use crate::agent::procedural_memory::ProceduralMemory;
    use crate::agent::semantic_memory::SemanticMemory;
    use crate::index::sparse::SparseVector;
    use std::sync::Arc;

    /// Gives memory `id` of `collection_name` the sparse vector `kw` → term 7
    /// through the collection API, the one surface that names sparse vectors.
    fn give_sparse(db: &Database, collection_name: &str, id: u64) {
        let collection = get_collection(db, collection_name).unwrap();
        let mut point = collection.get(&[id]).remove(0).expect("test: stored");
        point.sparse_vectors = Some(std::collections::BTreeMap::from([(
            "kw".to_string(),
            SparseVector::new(vec![(7, 1.0)]),
        )]));
        collection.upsert([point]).unwrap();
        assert_eq!(sparse_hits(db, collection_name), vec![id], "seeded");
    }

    /// The ids the sparse index `kw` of `collection_name` answers for term 7.
    fn sparse_hits(db: &Database, collection_name: &str) -> Vec<u64> {
        get_collection(db, collection_name)
            .unwrap()
            .sparse_hits("kw", &SparseVector::new(vec![(7, 1.0)]), 10, None, None)
            .unwrap()
            .iter()
            .map(|hit| hit.point.id)
            .collect()
    }

    /// A memory operation that rewrites a point it read — a durable TTL, a
    /// metadata update, a reinforcement — changes its payload and nothing
    /// else. Each used to upsert the point back, and a read returns no
    /// sparse vectors, so the point left its sparse indexes.
    #[test]
    fn rewriting_a_memory_keeps_its_sparse_vectors() {
        let tmp = TempDir::new().unwrap();
        let db = Arc::new(Database::open(tmp.path()).unwrap());
        let ttl = Arc::new(MemoryTtl::new());
        let embedding = [1.0_f32, 0.0, 0.0, 0.0];

        let semantic = SemanticMemory::new(Arc::clone(&db), 4, Arc::clone(&ttl)).unwrap();
        semantic.store(1, "a fact", &embedding).unwrap();
        give_sparse(&db, semantic.collection_name(), 1);
        semantic.set_ttl_durable(1, 3600).unwrap();
        assert_eq!(sparse_hits(&db, semantic.collection_name()), vec![1], "TTL");
        let updates = serde_json::Map::from_iter([("source".to_string(), "chat".into())]);
        semantic.update_metadata(1, &updates).unwrap();
        assert_eq!(
            sparse_hits(&db, semantic.collection_name()),
            vec![1],
            "metadata update"
        );

        let procedural = ProceduralMemory::new(Arc::clone(&db), 4, ttl).unwrap();
        procedural
            .learn(
                2,
                "a procedure",
                &["step".to_string()],
                Some(&embedding),
                0.5,
            )
            .unwrap();
        give_sparse(&db, procedural.collection_name(), 2);
        procedural.reinforce(2, true).unwrap();
        assert_eq!(
            sparse_hits(&db, procedural.collection_name()),
            vec![2],
            "reinforcement"
        );
    }

    /// A memory operation that writes back a point it read, or writes the
    /// points down, fails when a payload cannot be read: it would write the
    /// memory without its content.
    #[test]
    fn a_memory_whose_payload_cannot_be_read_is_not_written_without_it() {
        use crate::storage::presence::fault::at_the_next_look;
        let tmp = TempDir::new().unwrap();
        let db = Arc::new(Database::open(tmp.path()).unwrap());
        let ttl = Arc::new(MemoryTtl::new());
        let embedding = [1.0_f32, 0.0, 0.0, 0.0];
        let semantic = SemanticMemory::new(Arc::clone(&db), 4, Arc::clone(&ttl)).unwrap();
        semantic.store(1, "a fact", &embedding).unwrap();
        let confidence = serde_json::Map::from_iter([("_veles_c".to_string(), 1.into())]);
        semantic.update_metadata(1, &confidence).unwrap();

        let refused = [
            {
                let _unread = at_the_next_look("a payload");
                semantic.set_ttl_durable(1, 3600).is_err()
            },
            {
                let _unread = at_the_next_look("a payload");
                semantic.update_metadata(1, &confidence).is_err()
            },
            {
                let _unread = at_the_next_look("a payload");
                semantic.store(1, "again", &embedding).is_err()
            },
            {
                let _unread = at_the_next_look("a payload");
                semantic.serialize().is_err()
            },
            {
                let _unread = at_the_next_look("a payload");
                SemanticMemory::new(Arc::clone(&db), 4, ttl).is_err()
            },
        ];

        assert_eq!(refused, [true; 5]);
        assert_eq!(semantic.get(1).unwrap().unwrap().0, "a fact");
        assert!(semantic
            .get_metadata(1)
            .unwrap()
            .unwrap()
            .contains_key("_veles_c"));
    }
}
