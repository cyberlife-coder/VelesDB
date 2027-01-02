//! Tests for `rows`: a collection's rows read and written by what they
//! store — a graph's nodes, and a metadata collection's payload rows.

use std::path::PathBuf;

use serde_json::json;
use tempfile::TempDir;

use crate::collection::graph::{GraphSchema, NodeType};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::Collection;
use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::index::sparse::SparseVector;
use crate::point::Point;
use crate::storage::VectorStorage;

fn graph(dimension: Option<usize>) -> (TempDir, Collection) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Collection::create_graph_collection(
        PathBuf::from(dir.path()),
        "g",
        GraphSchema::schemaless(),
        dimension,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    (dir, graph)
}

fn stored_vectors(collection: &Collection) -> usize {
    collection.storage.vector_storage.read().len()
}

/// What node `id` stores: its vector and its payload.
fn stored(collection: &Collection, id: u64) -> Option<(Vec<f32>, Option<serde_json::Value>)> {
    collection
        .get(&[id])
        .expect("test: read")
        .remove(0)
        .map(|point| (point.vector, point.payload))
}

fn name_is(name: &str) -> Filter {
    Filter::new(Condition::Eq {
        field: "name".into(),
        value: json!(name),
    })
}

/// A point without a vector is a node without an embedding: it never
/// reaches the vector store, where a graph without embeddings used to keep
/// a zero-length vector for it.
#[test]
fn an_upsert_without_vectors_writes_no_vector_into_a_graph() {
    for dimension in [None, Some(2)] {
        let (_dir, graph) = graph(dimension);
        graph
            .upsert([
                Point::metadata_only(1, json!({"name": "x"})),
                Point::metadata_only(2, json!({"name": "y"})),
            ])
            .expect("test: upsert");
        assert_eq!(stored_vectors(&graph), 0, "{dimension:?}");
        assert_eq!(graph.len(), 2, "{dimension:?}");
        assert_eq!(
            graph
                .rows_where(Some(&name_is("x")))
                .expect("test: read")
                .len(),
            1,
            "{dimension:?}"
        );
    }
}

/// A batch mixing both kinds writes each by what it stores, and a repeated
/// id resolves as the same writes made one after the other do: a later
/// write without a vector keeps the vector an earlier one gave the id.
#[test]
fn a_mixed_batch_writes_each_row_by_what_it_stores() {
    let (_dir, graph) = graph(Some(2));
    graph
        .upsert([
            Point::new(1, vec![1.0, 0.0], Some(json!({"name": "first"}))),
            Point::metadata_only(2, json!({"name": "y"})),
            Point::metadata_only(1, json!({"name": "last"})),
        ])
        .expect("test: upsert");
    assert_eq!(
        stored_vectors(&graph),
        1,
        "the later payload write of id 1 keeps the vector the first gave it"
    );
    assert_eq!(
        vec![stored(&graph, 1), stored(&graph, 2)],
        vec![
            Some((vec![1.0, 0.0], Some(json!({"name": "last"})))),
            Some((vec![], Some(json!({"name": "y"})))),
        ]
    );
}

/// One batch leaves a graph as the same upserts made one by one do,
/// whatever order its rows with and without a vector come in.
#[test]
fn a_batch_resolves_a_repeated_id_as_sequential_upserts_do() {
    let v = || vec![1.0, 0.0];
    let batches: Vec<Vec<Point>> = vec![
        vec![
            Point::new(1, v(), Some(json!({"a": 1}))),
            Point::metadata_only(1, json!({"b": 2})),
        ],
        vec![
            Point::metadata_only(1, json!({"a": 1})),
            Point::new(1, v(), Some(json!({"b": 2}))),
        ],
        vec![
            Point::new(1, v(), Some(json!({"a": 1}))),
            Point::new(1, vec![], None),
        ],
        vec![
            Point::new(1, v(), Some(json!({"a": 1}))),
            Point::metadata_only(1, json!({"b": 2})),
            Point::new(1, vec![0.0, 1.0], None),
        ],
    ];
    for batch in batches {
        let (_dir_one, in_one_batch) = graph(Some(2));
        in_one_batch.upsert(batch.clone()).expect("test: batch");
        let (_dir_two, one_by_one) = graph(Some(2));
        for point in batch.clone() {
            one_by_one.upsert([point]).expect("test: one");
        }
        assert_eq!(
            stored(&in_one_batch, 1),
            stored(&one_by_one, 1),
            "{batch:?}"
        );
    }
}

/// A payload write leaves an embedding the node already has in place.
#[test]
fn a_payload_write_keeps_the_embedding_a_node_has() {
    let (_dir, graph) = graph(Some(2));
    graph
        .upsert([Point::new(1, vec![1.0, 0.0], Some(json!({"name": "x"})))])
        .expect("test: embedded");
    graph
        .upsert([Point::metadata_only(1, json!({"name": "z"}))])
        .expect("test: payload write");
    let row = graph
        .get(&[1])
        .expect("test: read")
        .remove(0)
        .expect("test: node 1");
    assert_eq!(row.vector, vec![1.0, 0.0]);
    assert_eq!(row.payload, Some(json!({"name": "z"})));
}

/// A graph without embeddings still refuses a vector, before anything is
/// written.
#[test]
fn a_graph_without_embeddings_refuses_a_vector() {
    let (_dir, graph) = graph(None);
    let refused = graph.upsert([
        Point::metadata_only(1, json!({"name": "x"})),
        Point::new(2, vec![1.0], None),
    ]);
    assert!(refused.is_err());
    assert_eq!(graph.len(), 0, "a refused batch commits nothing");
}

/// The rows a filter keeps: payload-only and embedded nodes alike, through
/// the ids it names, a secondary index, or a scan.
#[test]
fn rows_where_reads_every_kind_of_node() {
    let (_dir, graph) = graph(Some(2));
    graph
        .upsert([
            Point::new(1, vec![1.0, 0.0], Some(json!({"name": "x"}))),
            Point::metadata_only(2, json!({"name": "x"})),
            Point::metadata_only(3, json!({"name": "y"})),
        ])
        .expect("test: upsert");
    let ids = |filter: Option<&Filter>| -> Vec<u64> {
        graph
            .rows_where(filter)
            .expect("test: read")
            .iter()
            .map(|p| p.id)
            .collect()
    };
    assert_eq!(ids(None), vec![1, 2, 3]);
    assert_eq!(ids(Some(&name_is("x"))), vec![1, 2]);
    let named = Filter::new(Condition::In {
        field: crate::filter::POINT_ID_FIELD.into(),
        values: vec![json!(2), json!(9)].into(),
    });
    assert_eq!(ids(Some(&named)), vec![2]);
    graph.create_index("name").expect("test: index");
    assert_eq!(ids(Some(&name_is("x"))), vec![1, 2]);
}

/// Rows come by ascending id, whatever order they were written or are stored
/// in: all of them, and those a filter keeps with no index to name them.
#[test]
fn rows_where_reads_by_ascending_id() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let vectors = Collection::create(dir.path().join("v"), 2, DistanceMetric::Cosine);
    let payloads = Collection::create_metadata_only(dir.path().join("m"), "m");
    let named = Some(json!({"name": "x"}));
    let written = [40, 3, 17, 33, 1, 20, 16, 2];
    for (collection, vector) in [(vectors, vec![1.0, 0.0]), (payloads, vec![])] {
        let collection = collection.expect("test: collection");
        collection
            .upsert(written.map(|id| Point::new(id, vector.clone(), named.clone())))
            .expect("test: upsert");
        for filter in [None, Some(name_is("x"))] {
            let rows = collection.rows_where(filter.as_ref()).expect("test: read");
            let read: Vec<u64> = rows.iter().map(|row| row.id).collect();
            assert_eq!(read, [1, 2, 3, 16, 17, 20, 33, 40]);
        }
    }
}

/// `get` reads a graph's rows: a payload-only node with an empty vector, as
/// SELECT reads it — every binding's point-get on a graph answers through it.
#[test]
fn get_reads_every_stored_node_of_a_graph() {
    let (_dir, graph) = graph(Some(2));
    graph
        .upsert([
            Point::new(1, vec![1.0, 0.0], Some(json!({"name": "x"}))),
            Point::metadata_only(2, json!({"name": "y"})),
        ])
        .expect("test: upsert");
    assert_eq!(
        vec![stored(&graph, 1), stored(&graph, 2), stored(&graph, 3)],
        vec![
            Some((vec![1.0, 0.0], Some(json!({"name": "x"})))),
            Some((vec![], Some(json!({"name": "y"})))),
            None,
        ]
    );
}

fn text_ids(collection: &Collection, query: &str) -> Vec<u64> {
    let mut ids: Vec<u64> = collection
        .text_search(query, 10)
        .expect("test: text search")
        .iter()
        .map(|hit| hit.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// A node written without a vector is indexed for full-text search, and
/// found by it, in a graph with embeddings or without: the node-payload
/// write never reached BM25, and the text search hydrated only rows with
/// a vector.
#[test]
fn a_payload_write_indexes_its_text_for_full_text_search() {
    for dimension in [None, Some(2)] {
        let (_dir, graph) = graph(dimension);
        graph
            .store_node_payload(1, &json!({"content": "hello world"}))
            .expect("test: node payload");
        graph
            .upsert([Point::metadata_only(2, json!({"content": "hello there"}))])
            .expect("test: upsert");
        assert_eq!(text_ids(&graph, "hello"), vec![1, 2], "{dimension:?}");
        let first = Filter::new(Condition::Eq {
            field: "content".into(),
            value: json!("hello world"),
        });
        let filtered: Vec<u64> = graph
            .text_search_with_filter("hello", 10, &first)
            .expect("test: filtered text search")
            .iter()
            .map(|hit| hit.point.id)
            .collect();
        assert_eq!(filtered, vec![1], "{dimension:?}");
    }
}

/// Its text goes, then comes back: the last row of the batch decides.
#[test]
fn a_repeated_id_is_found_by_the_text_of_its_last_row() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let row = |text: Option<&str>| {
        Point::new(1, vec![1.0, 1.0], text.map(|text| json!({ "text": text })))
    };
    collection
        .upsert([row(Some("apple")), row(None), row(Some("banana"))])
        .expect("test: upsert");
    assert_eq!(text_ids(&collection, "banana"), [1]);
    assert!(text_ids(&collection, "apple").is_empty());
    collection
        .upsert([row(Some("cherry")), row(None)])
        .expect("test: upsert");
    assert!(text_ids(&collection, "banana").is_empty());
    assert!(text_ids(&collection, "cherry").is_empty());
}

/// A payload write over an embedded node replaces its terms, as the vector
/// upsert does: the old text no longer matches, the new one does, and the
/// embedding stays.
#[test]
fn a_payload_write_replaces_the_terms_of_an_embedded_node() {
    let (_dir, graph) = graph(Some(2));
    graph
        .upsert([Point::new(
            3,
            vec![1.0, 0.0],
            Some(json!({"content": "hello again"})),
        )])
        .expect("test: embedded");
    graph
        .store_node_payload(3, &json!({"content": "bye now"}))
        .expect("test: node payload");
    assert_eq!(text_ids(&graph, "again"), Vec::<u64>::new());
    assert_eq!(text_ids(&graph, "bye"), vec![3]);
    graph
        .upsert([Point::metadata_only(3, json!({"content": "later"}))])
        .expect("test: payload row");
    assert_eq!(text_ids(&graph, "bye"), Vec::<u64>::new());
    assert_eq!(text_ids(&graph, "later"), vec![3]);
    assert_eq!(stored(&graph, 3).map(|(v, _)| v), Some(vec![1.0, 0.0]));
}

/// How many values the persisted `age` histogram counts.
fn age_histogram_count(dir: &std::path::Path) -> u64 {
    let bytes = std::fs::read(dir.join("collection.stats.json")).expect("test: stats file");
    let stats: crate::collection::stats::CollectionStats =
        serde_json::from_slice(&bytes).expect("test: stats json");
    stats
        .get_column_histogram("age")
        .expect("test: ANALYZE built an age histogram")
        .buckets
        .iter()
        .map(|bucket| bucket.count)
        .sum()
}

/// A payload write keeps the persisted histograms in step, as every other
/// write path does: a new node adds its value, an overwrite replaces it
/// (values inside the range ANALYZE bucketed, outside of which a histogram
/// counts nothing).
#[test]
fn a_payload_write_maintains_the_histograms() {
    let (dir, graph) = graph(Some(2));
    graph
        .upsert([
            Point::new(1, vec![1.0, 0.0], Some(json!({"age": 30}))),
            Point::metadata_only(2, json!({"age": 40})),
        ])
        .expect("test: upsert");
    let stats = graph.analyze().expect("test: analyze");
    graph.write_stats_guarded(&stats).expect("test: persist");
    let before = age_histogram_count(dir.path());
    graph
        .store_node_payload(3, &json!({"age": 35}))
        .expect("test: node payload");
    graph
        .upsert([Point::metadata_only(4, json!({"age": 32}))])
        .expect("test: payload row");
    assert_eq!(
        age_histogram_count(dir.path()),
        before + 2,
        "two new values"
    );
    graph
        .store_node_payload(1, &json!({"age": 38}))
        .expect("test: overwrite");
    assert_eq!(
        age_histogram_count(dir.path()),
        before + 2,
        "a replaced value"
    );
}

fn sparse(name: &str, term: u32) -> std::collections::BTreeMap<String, SparseVector> {
    std::collections::BTreeMap::from([(name.to_string(), SparseVector::new(vec![(term, 1.0)]))])
}

/// The ids the sparse index `name` answers for `term`.
fn sparse_ids(collection: &Collection, name: &str, term: u32) -> Vec<u64> {
    if !collection.query.sparse_indexes.read().contains_key(name) {
        return Vec::new();
    }
    collection
        .sparse_hits(name, &SparseVector::new(vec![(term, 1.0)]), 10, None, None)
        .expect("test: sparse search")
        .iter()
        .map(|hit| hit.point.id)
        .collect()
}

/// A sparse vector is independent of the dense one: a graph row without a
/// dense vector stores the sparse vectors it carries, searchable, where it
/// used to drop them; their names are checked as on a row with a vector.
#[test]
fn the_sparse_vectors_of_a_row_without_a_vector_are_stored() {
    for dimension in [None, Some(2)] {
        let (_dir, graph) = graph(dimension);
        graph
            .upsert([Point::with_sparse(
                1,
                vec![],
                Some(json!({"name": "x"})),
                Some(sparse("kw", 7)),
            )])
            .expect("test: upsert");
        assert_eq!(sparse_ids(&graph, "kw", 7), vec![1], "{dimension:?}");
        assert_eq!(stored_vectors(&graph), 0, "{dimension:?}");
        let refused = graph.upsert([Point::with_sparse(
            2,
            vec![],
            Some(json!({"name": "y"})),
            Some(sparse("../escape", 7)),
        )]);
        assert_eq!(
            refused.expect_err("test: a hostile name").code(),
            "VELES-017",
            "{dimension:?}"
        );
        assert_eq!(graph.len(), 1, "{dimension:?}");
    }
}

fn strict_graph() -> (TempDir, Collection) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let schema = GraphSchema::new().with_node_type(NodeType::new("Person"));
    let graph = Collection::create_graph_collection(
        PathBuf::from(dir.path()),
        "s",
        schema,
        Some(2),
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    (dir, graph)
}

/// A strict schema checks the labels of every row, with a vector or without,
/// on every write entry point: a row carrying a vector used to skip it.
#[test]
fn a_strict_graph_checks_the_labels_of_every_row() {
    let (_dir, graph) = strict_graph();
    let alien = || Some(json!({"_labels": ["Alien"]}));
    let refusals = [
        graph.upsert([Point::new(1, vec![1.0, 0.0], alien())]),
        graph.upsert([Point::new(2, vec![], alien())]),
        graph
            .upsert_bulk(&[Point::new(3, vec![1.0, 0.0], alien())])
            .map(|_| ()),
        graph.upsert_metadata([Point::new(4, vec![], alien())]),
    ];
    for refused in refusals {
        assert_eq!(refused.expect_err("test: undeclared").code(), "VELES-017");
    }
    assert_eq!(graph.len(), 0, "a refused batch commits nothing");
    graph
        .upsert([Point::new(
            5,
            vec![1.0, 0.0],
            Some(json!({"_labels": ["Person"]})),
        )])
        .expect("test: declared");
}

/// The bulk entry points write a graph's rows by the same rule, keeping
/// their own contract that a row without a payload leaves the stored one:
/// a row without a vector never reaches the vector store of a graph without
/// embeddings, and a graph with embeddings takes it.
#[test]
fn a_bulk_write_follows_the_graph_rule() {
    let (_dir, plain) = graph(None);
    plain
        .upsert_bulk(&[Point::metadata_only(1, json!({"n": 1}))])
        .expect("test: bulk");
    plain
        .upsert_bulk_from_raw(&[], &[2], 0, Some(&[Some(json!({"n": 2}))]))
        .expect("test: raw bulk");
    assert_eq!(stored_vectors(&plain), 0);
    assert_eq!(plain.len(), 2);

    let (_dir, embedded) = graph(Some(2));
    embedded
        .upsert_bulk(&[
            Point::metadata_only(9, json!({"n": 9})),
            Point::new(10, vec![1.0, 0.0], Some(json!({"n": 10}))),
        ])
        .expect("test: mixed bulk");
    assert_eq!(stored_vectors(&embedded), 1);
    assert_eq!(stored(&embedded, 9), Some((vec![], Some(json!({"n": 9})))));
    assert!(embedded
        .upsert_bulk(&[Point::new(11, vec![1.0, 0.0, 0.0], None)])
        .is_err());
    embedded
        .upsert_bulk(&[
            Point::new(9, vec![], None),
            Point::new(10, vec![0.0, 1.0], None),
        ])
        .expect("test: rows without a payload");
    assert_eq!(stored(&embedded, 9), Some((vec![], Some(json!({})))));
    assert_eq!(stored(&embedded, 10), Some((vec![0.0, 1.0], None)));
}

/// `upsert_metadata` on a graph writes payload rows as the node-payload
/// write does: an embedding the node has stays, and the vector count with it.
#[test]
fn upsert_metadata_on_a_graph_keeps_the_embedding() {
    let (_dir, graph) = graph(Some(2));
    graph
        .upsert([Point::new(1, vec![1.0, 0.0], Some(json!({"n": 1})))])
        .expect("test: embedded");
    graph
        .upsert_metadata([
            Point::metadata_only(1, json!({"n": 2})),
            Point::metadata_only(2, json!({"n": 3})),
        ])
        .expect("test: metadata write");
    assert_eq!(
        stored(&graph, 1),
        Some((vec![1.0, 0.0], Some(json!({"n": 2}))))
    );
    assert_eq!(stored_vectors(&graph), 1, "the vector count");
    assert_eq!(graph.len(), 2, "every stored node");
}

/// A row carrying nothing — no vector, no payload, no sparse vector — is a
/// node with an empty payload, whether its id is new or stored: what
/// `upsert` makes of it, and counted as written.
#[test]
fn a_bulk_row_carrying_nothing_is_an_empty_node() {
    for dimension in [None, Some(2)] {
        let (_dir, graph) = graph(dimension);
        graph
            .store_node_payload(2, &json!({"n": 2}))
            .expect("test: stored node");

        let written = graph
            .upsert_bulk(&[Point::new(1, vec![], None), Point::new(2, vec![], None)])
            .expect("test: bulk");

        assert_eq!(written, 2, "{dimension:?}");
        for id in [1, 2] {
            let empty = Some((vec![], Some(json!({}))));
            assert_eq!(stored(&graph, id), empty, "{dimension:?} {id}");
        }
    }
}

/// Every kind of collection, each storing rows 1 to 4 whole.
fn kinds_of_rows() -> Vec<(&'static str, TempDir, Collection)> {
    let vectors = || {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let path = PathBuf::from(dir.path());
        let docs = Collection::create(path, 2, DistanceMetric::Cosine);
        (dir, docs.expect("test: vector collection"))
    };
    let kinds = [
        ("vector", vectors()),
        ("graph with embeddings", graph(Some(2))),
        ("graph", graph(None)),
        ("metadata", metadata_rows()),
    ];
    let with_rows = kinds.map(|(kind, (dir, rows))| {
        let whole = (1..=4).map(|id| sent(&rows, id, true, true));
        rows.upsert(whole).expect("test: whole rows");
        (kind, dir, rows)
    });
    with_rows.into()
}

/// Row `id` as `rows` takes one, with a payload and a sparse vector or not.
fn sent(rows: &Collection, id: u64, payload: bool, sparse: bool) -> Point {
    let vector = vec![0.6; rows.config().dimension];
    let weights = SparseVector::new(vec![(7, 1.5)]);
    Point::with_sparse(
        id,
        vector,
        payload.then(|| json!({ "n": id })),
        sparse.then(|| std::collections::BTreeMap::from([(String::new(), weights)])),
    )
}

/// What `rows` stores of rows 1 to 4.
fn all_four(rows: &Collection) -> serde_json::Value {
    serde_json::to_value(rows.get(&[1, 2, 3, 4]).expect("test: read")).expect("test: rows")
}

/// A REST upsert, an import and a stream write through `upsert_bulk`, and
/// the other surfaces through `upsert`: a row is not one thing through the
/// first and another through the second.
#[test]
fn upsert_bulk_leaves_the_rows_upsert_leaves() {
    let carried = [(true, true), (true, false), (false, true), (false, false)];
    for ((kind, _a, one), (_, _b, bulk)) in kinds_of_rows().into_iter().zip(kinds_of_rows()) {
        let batch: Vec<Point> = (1..)
            .zip(carried)
            .map(|(id, (payload, sparse))| sent(&one, id, payload, sparse))
            .collect();
        one.upsert(batch.clone()).expect("test: upsert");
        bulk.upsert_bulk(&batch).expect("test: bulk");

        let left = all_four(&one);
        assert_eq!(all_four(&bulk), left, "{kind}");
        assert!(left[0]["sparse_vectors"].is_object(), "{kind}: {left}");
        assert!(left[1].get("sparse_vectors").is_none(), "{kind}: {left}");
        assert_ne!(left[2]["payload"], json!({"n": 3}), "{kind}: {left}");
    }
}

/// A flat buffer carries no sparse vector, and a payload only where the
/// caller gives them: what it cannot say is left as it is.
#[test]
fn a_flat_bulk_write_keeps_what_its_buffer_does_not_say() {
    for (kind, _dir, rows) in kinds_of_rows() {
        let dimension = rows.config().dimension;
        let before = all_four(&rows);
        let vectors = vec![0.6; dimension * 2];
        rows.upsert_bulk_from_raw(&vectors, &[1, 2], dimension, None)
            .expect("test: vectors alone");
        assert_eq!(all_four(&rows), before, "{kind}: without payloads");

        let payloads = [Some(json!({"n": 9})), None];
        rows.upsert_bulk_from_raw(&vectors, &[1, 2], dimension, Some(&payloads))
            .expect("test: with payloads");
        let after = all_four(&rows);
        assert_eq!(after[0]["payload"], json!({"n": 9}), "{kind}");
        assert_ne!(after[1]["payload"], json!({"n": 2}), "{kind}");
        for row in 0..2 {
            let sparse = &after[row]["sparse_vectors"];
            assert_eq!(sparse, &before[row]["sparse_vectors"], "{kind}");
            assert!(sparse.is_object(), "{kind}: {after}");
        }
    }
}

fn metadata_rows() -> (TempDir, Collection) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let rows = Collection::create_metadata_only(PathBuf::from(dir.path()), "m")
        .expect("test: metadata collection");
    (dir, rows)
}

/// `upsert_bulk` writes a metadata collection's rows as `upsert` does: a
/// point without a vector is a payload row. The bulk path used to run the
/// vector checks, which refused every such point with `VELES-014` — the
/// points `upsert` accepts, and the bulk path took before.
#[test]
fn upsert_bulk_writes_the_rows_of_a_metadata_collection() {
    let (dir, rows) = metadata_rows();
    let written = rows
        .upsert_bulk(&[
            Point::new(4, vec![], Some(json!({"a": 4}))),
            Point::new(5, vec![], Some(json!({"a": 5}))),
        ])
        .expect("test: bulk");
    assert_eq!(written, 2, "both rows are written");
    assert_eq!(rows.len(), 2);
    assert_eq!(stored(&rows, 4), Some((vec![], Some(json!({"a": 4})))));
    rows.flush().expect("test: flush");
    drop(rows);
    let reopened = Collection::open(PathBuf::from(dir.path())).expect("test: reopen");
    assert_eq!(reopened.len(), 2, "reopened");
    assert_eq!(stored(&reopened, 5), Some((vec![], Some(json!({"a": 5})))));
}

/// A vector is refused on a metadata collection as `upsert` refuses it,
/// before anything is written.
#[test]
fn upsert_bulk_refuses_a_vector_on_a_metadata_collection() {
    let (_dir, rows) = metadata_rows();
    rows.upsert_bulk(&[Point::new(4, vec![], Some(json!({"a": 4})))])
        .expect("test: bulk");

    let refused = rows.upsert_bulk(&[
        Point::new(6, vec![], Some(json!({"a": 6}))),
        Point::new(7, vec![1.0], Some(json!({"a": 7}))),
    ]);
    assert!(
        matches!(refused, Err(crate::Error::VectorNotAllowed(_))),
        "{refused:?}"
    );
    assert_eq!(
        rows.upsert([Point::new(7, vec![1.0], None)])
            .map_err(|e| e.code()),
        Err("VELES-014"),
        "as upsert refuses it"
    );
    assert_eq!(rows.len(), 1, "a refused batch writes nothing");
}

/// The flat bulk path writes a metadata collection's rows by the rule
/// `upsert_bulk` writes them by. It used to take the vector path, whose
/// finiteness check splits the buffer into rows of the collection's
/// dimension — 0 here, a panic — and whose storage is the vector store a
/// metadata collection does not have.
#[test]
fn the_flat_bulk_path_writes_the_rows_of_a_metadata_collection() {
    let (dir, rows) = metadata_rows();
    let written = rows
        .upsert_bulk_from_raw(
            &[],
            &[4, 5, 6],
            0,
            Some(&[Some(json!({"a": 4})), None, Some(json!({"a": 6}))]),
        )
        .expect("test: flat bulk");
    assert_eq!(written, 3, "a row without a payload is created empty");
    assert_eq!(rows.len(), 3);
    assert_eq!(stored(&rows, 4), Some((vec![], Some(json!({"a": 4})))));
    assert_eq!(
        rows.upsert_bulk_from_raw(&[], &[4], 0, None).ok(),
        Some(0),
        "a stored row given nothing keeps its payload"
    );
    assert_eq!(stored(&rows, 4), Some((vec![], Some(json!({"a": 4})))));
    rows.flush().expect("test: flush");
    drop(rows);
    let reopened = Collection::open(PathBuf::from(dir.path())).expect("test: reopen");
    assert_eq!(reopened.len(), 3, "reopened");
    assert_eq!(stored(&reopened, 6), Some((vec![], Some(json!({"a": 6})))));
}

/// A vector handed to a metadata collection through the flat bulk path is
/// refused as `upsert_bulk` refuses it, before anything is written.
#[test]
fn the_flat_bulk_path_refuses_a_vector_on_a_metadata_collection() {
    let (_dir, rows) = metadata_rows();
    let refused = rows.upsert_bulk_from_raw(&[1.0, 2.0], &[7, 8], 1, None);
    assert_eq!(refused.map_err(|e| e.code()), Err("VELES-014"));
    assert_eq!(rows.len(), 0, "a refused batch writes nothing");
}

/// The three kinds of collection, each holding row 1 with a payload and the
/// sparse vector `kw` → term 7: a vector collection's row and a graph's
/// embedded node carry a vector; a graph's other node, the node of a graph
/// without embeddings and a metadata row none.
fn rows_with_sparse() -> Vec<(&'static str, TempDir, Collection)> {
    let vectors_dir = tempfile::tempdir().expect("test: tempdir");
    let vectors = Collection::create(PathBuf::from(vectors_dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: vector collection");
    let (embedded_dir, embedded) = graph(Some(2));
    let (bare_dir, bare) = graph(Some(2));
    let (plain_dir, plain) = graph(None);
    let (metadata_dir, metadata) = metadata_rows();
    let kinds = vec![
        ("vectors", vec![1.0, 0.0], vectors_dir, vectors),
        ("embedded node", vec![1.0, 0.0], embedded_dir, embedded),
        ("bare node", vec![], bare_dir, bare),
        ("plain graph", vec![], plain_dir, plain),
        ("metadata", vec![], metadata_dir, metadata),
    ];
    kinds
        .into_iter()
        .map(|(kind, vector, dir, collection)| {
            collection
                .upsert([Point::with_sparse(
                    1,
                    vector,
                    Some(json!({"n": 1})),
                    Some(sparse("kw", 7)),
                )])
                .expect("test: upsert");
            (kind, dir, collection)
        })
        .collect()
}

/// A row read by id or by scroll is the whole row: upserted again, it changes
/// nothing, on every kind of collection and across a reopen.
#[test]
fn a_row_read_and_upserted_again_keeps_all_it_stored() {
    for (kind, dir, collection) in rows_with_sparse() {
        let whole = |collection: &Collection| {
            let row = collection
                .get(&[1])
                .expect("test: read")
                .remove(0)
                .expect("test: row 1");
            (row.vector, row.payload, row.sparse_vectors)
        };
        let before = whole(&collection);
        assert_eq!(before.2, Some(sparse("kw", 7)), "{kind}: read by id");
        let scrolled = collection.scroll_batch(None, 10, None).expect("test");
        let read = collection.get(&[1]).expect("test: read");
        for rows in [scrolled.points, read.into_iter().flatten().collect()] {
            assert_eq!(rows.len(), 1, "{kind}");
            collection.upsert(rows).expect("test: upsert");
            assert_eq!(whole(&collection), before, "{kind}");
            assert_eq!(sparse_ids(&collection, "kw", 7), vec![1], "{kind}");
        }
        collection.flush().expect("test: flush");
        drop(collection);
        let reopened = Collection::open(PathBuf::from(dir.path())).expect("test: reopen");
        assert_eq!(whole(&reopened), before, "{kind}: reopened");
    }
}

/// A search hit carries no sparse vector. `write_back` is the write of such a
/// row: it replaces the vector and the payload and leaves the sparse vectors
/// the row did not carry, where an upsert drops them.
#[test]
fn write_back_keeps_the_sparse_vectors_a_row_does_not_carry() {
    for (kind, dir, collection) in rows_with_sparse() {
        let mut row = collection
            .get(&[1])
            .expect("test: read")
            .remove(0)
            .expect("test: row 1");
        row.sparse_vectors = None;
        row.payload = Some(json!({"n": 2}));
        collection
            .write_back([row.clone()])
            .expect("test: write back");
        assert_eq!(sparse_ids(&collection, "kw", 7), vec![1], "{kind}");
        assert_eq!(
            stored(&collection, 1).and_then(|(_, payload)| payload),
            Some(json!({"n": 2})),
            "{kind}: the payload is replaced"
        );
        collection.flush().expect("test: flush");
        drop(collection);
        let reopened = Collection::open(PathBuf::from(dir.path())).expect("test: reopen");
        assert_eq!(sparse_ids(&reopened, "kw", 7), vec![1], "{kind}: reopened");

        reopened.upsert([row]).expect("test: upsert");
        assert!(
            sparse_ids(&reopened, "kw", 7).is_empty(),
            "{kind}: an upsert without sparse vectors drops them"
        );
    }
}

/// On a vector collection `upsert_metadata` writes payloads only: a sparse
/// vector is refused as a dense one is, not dropped without a word, and the
/// ones stored stay.
#[test]
fn a_payload_write_refuses_a_sparse_vector_and_keeps_the_stored_ones() {
    let rows = rows_with_sparse();
    let (_, _dir, collection) = rows
        .into_iter()
        .find(|(_, _, collection)| collection.row_universe() == RowUniverse::Vectors)
        .expect("test: a vector collection");
    let payload = || Some(json!({"n": 2}));
    let refused = collection.upsert_metadata([Point::with_sparse(
        1,
        vec![],
        payload(),
        Some(sparse("kw", 9)),
    )]);
    assert!(
        matches!(refused, Err(crate::Error::VectorNotAllowed(_))),
        "{refused:?}"
    );

    collection
        .upsert_metadata([Point::new(1, vec![], payload())])
        .expect("test: payload");
    let row = collection
        .get(&[1])
        .expect("test: read")
        .remove(0)
        .expect("test: row 1");
    assert_eq!(row.payload, payload());
    assert_eq!(row.sparse_vectors, Some(sparse("kw", 7)));
}

/// `write_back` writes the sparse vectors a row does carry, by name, next
/// to the stored ones it does not name; and a row it creates is a row.
#[test]
fn write_back_writes_the_sparse_vectors_a_row_carries() {
    for (kind, _dir, collection) in rows_with_sparse() {
        let mut row = collection
            .get(&[1])
            .expect("test: read")
            .remove(0)
            .expect("test: row 1");
        row.sparse_vectors = Some(sparse("tags", 9));
        let mut created = row.clone();
        created.id = 2;
        collection
            .write_back([row, created])
            .expect("test: write back");
        assert_eq!(sparse_ids(&collection, "kw", 7), vec![1], "{kind}");
        let mut tagged = sparse_ids(&collection, "tags", 9);
        tagged.sort_unstable();
        assert_eq!(tagged, vec![1, 2], "{kind}");
        assert_eq!(collection.len(), 2, "{kind}");
    }
}

/// A batch naming an id twice is written as the same rows written one after
/// the other: the last payload is the one stored, the sparse vector a row
/// names is written, and a later row naming none leaves it.
#[test]
fn write_back_resolves_a_repeated_id_as_sequential_writes_do() {
    for (kind, _dir, collection) in rows_with_sparse() {
        let row = collection
            .get(&[1])
            .expect("test: read")
            .remove(0)
            .expect("test: row 1");
        let mut tagged = row.clone();
        tagged.payload = Some(json!({"n": 2}));
        tagged.sparse_vectors = Some(sparse("tags", 9));
        let mut last = row;
        last.payload = Some(json!({"n": 3}));

        collection
            .write_back([tagged, last])
            .expect("test: write back");

        assert_eq!(
            stored(&collection, 1).and_then(|(_, payload)| payload),
            Some(json!({"n": 3})),
            "{kind}: the last payload"
        );
        assert_eq!(sparse_ids(&collection, "kw", 7), vec![1], "{kind}");
        assert_eq!(sparse_ids(&collection, "tags", 9), vec![1], "{kind}");
        assert_eq!(collection.len(), 1, "{kind}");
    }
}

/// `write_back` stores a sparse vector in the form an upsert does: a repeated
/// index scores its summed weight and a zero weight matches nothing, in the
/// open collection as after a reopen, which replays the sparse WAL.
#[test]
fn write_back_stores_a_sparse_vector_in_its_normal_form() {
    let score = |collection: &Collection, term: u32| -> Vec<f32> {
        collection
            .sparse_hits("", &SparseVector::new(vec![(term, 1.0)]), 10, None, None)
            .expect("test: sparse search")
            .iter()
            .map(|hit| hit.score)
            .collect()
    };
    for (kind, dir, collection) in rows_with_sparse() {
        let mut row = collection
            .get(&[1])
            .expect("test: read")
            .remove(0)
            .expect("test: row 1");
        let written = SparseVector {
            indices: vec![5, 5, 9],
            values: vec![1.0, 2.0, 0.0],
        };
        row.sparse_vectors = Some([(String::new(), written)].into());
        collection.write_back([row]).expect("test: write back");
        assert_eq!(score(&collection, 5), [3.0], "{kind}: live");
        assert!(score(&collection, 9).is_empty(), "{kind}: live");
        drop(collection);
        let reopened = Collection::open(PathBuf::from(dir.path())).expect("test: reopen");
        assert_eq!(score(&reopened, 5), [3.0], "{kind}: reopened");
        assert!(score(&reopened, 9).is_empty(), "{kind}: reopened");
    }
}

#[path = "rows_scan_tests.rs"]
mod scan;
