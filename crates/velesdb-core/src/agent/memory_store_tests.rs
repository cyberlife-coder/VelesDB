use tempfile::TempDir;

use super::*;
use crate::agent::procedural_memory::ProceduralMemory;
use crate::agent::semantic_memory::SemanticMemory;
use crate::index::sparse::SparseVector;

const NAME: &str = "_test_memory";

fn store(db: &Arc<Database>) -> MemoryStore {
    MemoryStore::open(Arc::clone(db), NAME, 4, OnMissing::Create, &[]).expect("test: a store")
}

fn collection(db: &Database, name: &str) -> crate::Result<Collection> {
    Ok(db.find_vector_collection(name)?.inner)
}

#[test]
fn an_embedding_of_another_dimension_is_refused() {
    let dir = TempDir::new().unwrap();
    let store = store(&Arc::new(Database::open(dir.path()).unwrap()));

    store.check_dimension(&[0.0; 4]).unwrap();
    let refused = [
        store.check_dimension(&[0.0; 8]).unwrap_err(),
        store.vector_of(Some(&[0.0; 8])).unwrap_err(),
    ];
    for error in refused {
        assert!(
            matches!(
                error,
                AgentMemoryError::DimensionMismatch {
                    expected: 4,
                    actual: 8
                }
            ),
            "{error:?}"
        );
    }
    assert_eq!(store.vector_of(None).unwrap(), vec![0.0; 4]);
}

/// A search among the facts that hold a value finds them however far they
/// are: each used to be looked for among a few times `k` neighbours.
#[test]
fn a_filtered_search_reads_on_until_it_has_its_rows() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(Database::open(dir.path()).unwrap());
    let store = store(&db);
    // 400 facts nearer to the query than the two that hold the field.
    let near = |id: u16| vec![1.0, f32::from(id) * 0.001, 0.0, 0.0];
    let point = |id: u16, kind: &str| {
        let fields = serde_json::json!({ "kind": kind, "a.b": kind });
        crate::Point::new(u64::from(id), near(id), Some(fields))
    };
    let mut points: Vec<_> = (0..400).map(|id| point(id, "near")).collect();
    points.extend([point(900, "far"), point(901, "far")]);
    store.collection().unwrap().upsert(points).unwrap();

    let among = |field: &str, page, holding| {
        let kind = if holding { "far" } else { "near" };
        let fields = Map::from_iter([(field.to_string(), kind.into())]);
        let found = store.search_among(&near(0), page, None, &fields, holding);
        let ids = found.unwrap().into_iter().map(|hit| hit.point.id);
        ids.collect::<Vec<u64>>()
    };
    let all = Page { k: 5, offset: 0 };
    let (collection, mut indexed) = (store.collection().unwrap(), false);
    loop {
        for holding in [true, false] {
            // An index "a.b" is of the field b in a, and this one has a dot in
            // its name.
            for field in ["kind", "a.b"] {
                let found = among(field, all, holding);
                assert_eq!(found, [900, 901], "{field} {holding} {indexed}");
            }
        }
        if indexed {
            break;
        }
        collection.create_index("kind").unwrap();
        collection.create_index("a.b").unwrap();
        indexed = true;
    }
    let second = Page { k: 5, offset: 1 };
    assert_eq!(among("kind", second, true), [901]);
    let past = Page { k: 5, offset: 9 };
    assert!(among("kind", past, true).is_empty());
}

#[test]
fn open_or_create_creates_new_collection() {
    let tmp = TempDir::new().unwrap();
    let db = Database::open(tmp.path()).unwrap();

    open_collection(&db, "test_coll", 64, OnMissing::Create).unwrap();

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
    open_collection(&db, "my_coll", 128, OnMissing::Create).unwrap();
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

/// Gives memory `id` of `collection_name` the sparse vector `kw` → term 7
/// through the collection API, the one surface that names sparse vectors.
fn give_sparse(db: &Database, collection_name: &str, id: u64) {
    let collection = self::collection(db, collection_name).unwrap();
    let mut point = collection
        .get(&[id])
        .expect("test: read")
        .remove(0)
        .expect("test: stored");
    point.sparse_vectors = Some(std::collections::BTreeMap::from([(
        "kw".to_string(),
        SparseVector::new(vec![(7, 1.0)]),
    )]));
    collection.upsert([point]).unwrap();
    assert_eq!(sparse_hits(db, collection_name), vec![id], "seeded");
}

/// The ids the sparse index `kw` of `collection_name` answers for term 7.
fn sparse_hits(db: &Database, collection_name: &str) -> Vec<u64> {
    collection(db, collection_name)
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
    let embedding = [1.0_f32, 0.0, 0.0, 0.0];

    let semantic = SemanticMemory::new_from_db(Arc::clone(&db), 4).unwrap();
    semantic.store(1, "a fact", &embedding).unwrap();
    give_sparse(&db, semantic.collection_name(), 1);
    semantic.set_ttl(1, 3600).unwrap();
    assert_eq!(sparse_hits(&db, semantic.collection_name()), vec![1], "TTL");
    let updates = serde_json::Map::from_iter([("source".to_string(), "chat".into())]);
    semantic.update_metadata(1, &updates).unwrap();
    assert_eq!(
        sparse_hits(&db, semantic.collection_name()),
        vec![1],
        "metadata update"
    );

    let procedural = ProceduralMemory::new_from_db(Arc::clone(&db), 4).unwrap();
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
    let embedding = [1.0_f32, 0.0, 0.0, 0.0];
    let semantic = SemanticMemory::new_from_db(Arc::clone(&db), 4).unwrap();
    semantic.store(1, "a fact", &embedding).unwrap();
    let confidence = serde_json::Map::from_iter([("_veles_c".to_string(), 1.into())]);
    semantic.update_metadata(1, &confidence).unwrap();

    let refused = [
        {
            let _unread = at_the_next_look("a payload");
            semantic.set_ttl(1, 3600).is_err()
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
            // Its index of the expiries is built from the payloads.
            let facts = collection(&db, semantic.collection_name()).unwrap();
            assert!(facts.drop_secondary_index(crate::expiry::EXPIRES_AT_KEY));
            let _unread = at_the_next_look("a payload");
            SemanticMemory::new_from_db(Arc::clone(&db), 4).is_err()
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
