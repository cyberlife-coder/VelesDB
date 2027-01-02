//! An expired row is invisible on every read surface: it takes no place in
//! a search's `k`, nor in a hybrid branch's, and a search for `k` rows
//! returns `k` live ones while the collection holds them.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value};

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::index::sparse::SparseVector;
use crate::point::{Point, SearchResult};

fn ids(results: &[SearchResult]) -> Vec<u64> {
    results.iter().map(|r| r.point.id).collect()
}

fn expired(payload: Value) -> Value {
    let mut payload = payload;
    payload["_veles_expires_at"] = json!(1);
    payload
}

/// 1 and 2, expired, are the best BM25 and sparse hits and far from the
/// query `[1, 0]`; 10 is the second nearest and the best live hit; 11 is the
/// nearest, with no hit; 12 neither.
fn hybrid(dir: &std::path::Path) -> Collection {
    let collection =
        Collection::create(dir.join("h"), 2, DistanceMetric::Cosine).expect("test: collection");
    let sparse = |weight: f32| {
        Some(BTreeMap::from([(
            String::new(),
            SparseVector::new(vec![(7, weight)]),
        )]))
    };
    collection
        .upsert(vec![
            Point::with_sparse(
                1,
                vec![0.0, 1.0],
                Some(expired(json!({"content": "apple apple apple apple"}))),
                sparse(9.0),
            ),
            Point::with_sparse(
                2,
                vec![0.1, 1.0],
                Some(expired(json!({"content": "apple apple apple apple"}))),
                sparse(8.0),
            ),
            Point::with_sparse(
                10,
                vec![0.9, 0.3],
                Some(json!({"content": "apple apple apple zzz"})),
                sparse(5.0),
            ),
            Point::with_sparse(
                11,
                vec![1.0, 0.0],
                Some(json!({"content": "xx yy zz ww"})),
                None,
            ),
            Point::with_sparse(
                12,
                vec![0.5, 0.5],
                Some(json!({"content": "qq rr ss tt"})),
                None,
            ),
        ])
        .expect("test: upsert");
    collection
}

#[test]
fn an_expired_row_takes_no_place_in_a_hybrid_branch() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = hybrid(dir.path());

    let best: Vec<u64> = collection
        .bm25_rows_where("apple", 2, RowUniverse::Vectors, |_| true, None)
        .expect("test: read")
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(best, [10]);
    let hits = collection
        .hybrid_search(&[1.0, 0.0], "apple", 1, None, None)
        .expect("test: hybrid search");
    assert_eq!(ids(&hits), [10]);
}

/// 1..=6, expired, are the nearest vectors and the best text; 10..=13 live
/// ones further away.
fn nearest_expired(dir: &std::path::Path) -> Collection {
    let collection =
        Collection::create(dir.join("n"), 2, DistanceMetric::Cosine).expect("test: collection");
    collection
        .upsert((1..=6u64).map(|id| {
            #[allow(clippy::cast_precision_loss)]
            let vector = vec![1.0, 0.001 * id as f32];
            Point::new(
                id,
                vector,
                Some(expired(json!({"content": "apple apple apple apple"}))),
            )
        }))
        .expect("test: upsert expired");
    collection
        .upsert((10..=13u64).map(|id| {
            #[allow(clippy::cast_precision_loss)]
            let vector = vec![0.2, 1.0 + 0.01 * id as f32];
            Point::new(id, vector, Some(json!({"content": "apple zz yy xx"})))
        }))
        .expect("test: upsert live");
    collection
}

#[test]
fn a_search_returns_k_live_rows_past_the_expired_nearest() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = nearest_expired(dir.path());
    let live: HashSet<u64> = (10..=13).collect();

    for k in [1, 2, 3] {
        for hits in [
            collection.search(&[1.0, 0.0], k).expect("test: search"),
            collection
                .search_with_quality(&[1.0, 0.0], k, crate::SearchQuality::Balanced)
                .expect("test: search with quality"),
            collection
                .hybrid_search(&[1.0, 0.0], "apple", k, None, None)
                .expect("test: hybrid search"),
        ] {
            assert_eq!(hits.len(), k, "k = {k}: {:?}", ids(&hits));
            assert!(
                ids(&hits).iter().all(|id| live.contains(id)),
                "k = {k}: {:?}",
                ids(&hits)
            );
        }
    }
}

/// `rows` rows, every odd one expired, `cat` `a` for ids below 4 and `b`
/// above, all holding "apple".
fn half_expired(dir: &std::path::Path, rows: u64) -> Collection {
    let collection =
        Collection::create(dir.join("a"), 2, DistanceMetric::Cosine).expect("test: collection");
    collection
        .upsert((1..=rows).map(|id| {
            let cat = if id < 4 { "a" } else { "b" };
            let payload = json!({"k": 1, "cat": cat, "content": "apple"});
            let payload = if id % 2 == 1 {
                expired(payload)
            } else {
                payload
            };
            Point::new(id, vec![1.0, 0.5], Some(payload))
        }))
        .expect("test: upsert");
    collection
}

fn aggregate(collection: &Collection, sql: &str) -> Value {
    let query = crate::velesql::Parser::parse(sql).expect("test: parse");
    collection
        .execute_aggregate(&query, &std::collections::HashMap::new())
        .expect("test: aggregate")
}

/// An aggregate counts the rows a SELECT returns: an expired one in none,
/// whatever its WHERE and GROUP BY.
#[test]
fn an_aggregate_counts_no_expired_row() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = half_expired(dir.path(), 8);

    assert_eq!(
        aggregate(&collection, "SELECT COUNT(*) FROM a"),
        json!({"count": 4})
    );
    assert_eq!(
        aggregate(
            &collection,
            "SELECT COUNT(*) FROM a WHERE content MATCH 'apple'"
        ),
        json!({"count": 4})
    );
    assert_eq!(
        aggregate(
            &collection,
            "SELECT cat, COUNT(*) FROM a GROUP BY cat ORDER BY cat"
        ),
        json!([{"cat": "a", "count": 1}, {"cat": "b", "count": 3}])
    );
}

/// The parallel scan of a large aggregate skips expired rows too.
#[test]
fn a_parallel_aggregate_counts_no_expired_row() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = half_expired(dir.path(), 10_000);

    assert_eq!(
        aggregate(&collection, "SELECT COUNT(*) FROM a WHERE k = 1"),
        json!({"count": 5_000})
    );
}

/// `m`: 1 to 5 at that distance from the origin, 1 and 2 expired.
fn two_expired(dir: &std::path::Path) -> Collection {
    let collection =
        Collection::create(dir.join("m"), 2, DistanceMetric::Euclidean).expect("test: collection");
    let row = |id: u8| {
        let payload = json!({"rank": 9 - id, "_labels": ["Doc"]});
        let payload = if id < 3 { expired(payload) } else { payload };
        Point::new(id.into(), vec![f32::from(id), 0.0], Some(payload))
    };
    collection.upsert((1..6).map(row)).expect("test: upsert");
    collection
}

fn origin() -> HashMap<String, Value> {
    HashMap::from([("v".to_owned(), json!([0.0, 0.0]))])
}

fn match_clause(sql: &str) -> crate::velesql::MatchClause {
    let query = crate::velesql::Parser::parse(sql).expect("test: parse");
    query.match_clause.expect("test: a MATCH")
}

/// An expired row takes no place in the `LIMIT` of a MATCH, by whichever
/// entry point.
#[test]
fn an_expired_row_takes_no_place_in_a_match() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = two_expired(dir.path());
    let params = origin();

    for (sql, expected) in [
        ("MATCH (n) WHERE vector NEAR $v RETURN n LIMIT 2", [3, 4]),
        (
            "MATCH (n) WHERE vector NEAR $v RETURN n ORDER BY n.rank LIMIT 2",
            [5, 4],
        ),
        (
            "MATCH (n) RETURN n ORDER BY similarity(n.vector, $v) DESC LIMIT 2",
            [3, 4],
        ),
        ("MATCH (n) RETURN n ORDER BY n.rank DESC LIMIT 2", [3, 4]),
        (
            "MATCH (n:Doc) RETURN n ORDER BY n.rank DESC LIMIT 2",
            [3, 4],
        ),
    ] {
        let query = crate::velesql::Parser::parse(sql).expect("test: parse");
        let found = collection
            .execute_query(&query, &params)
            .expect("test: match");
        assert_eq!(ids(&found), expected, "{sql}");
        let rows = collection
            .match_query_ordered(&match_clause(sql), &params)
            .expect("test: match");
        let nodes: Vec<u64> = rows.iter().map(|row| row.node_id).collect();
        assert_eq!(nodes, expected, "{sql}, ordered");
    }
    for sql in [
        "MATCH (n) RETURN n LIMIT 3",
        "MATCH (n:Doc) RETURN n LIMIT 3",
    ] {
        let query = crate::velesql::Parser::parse(sql).expect("test: parse");
        let found = collection.execute_query(&query, &params);
        let found: HashSet<u64> = ids(&found.expect("test: match")).into_iter().collect();
        assert_eq!(found, HashSet::from([3, 4, 5]), "{sql}");
    }
    let rows = collection
        .execute_match_with_similarity(
            &match_clause("MATCH (n) RETURN n LIMIT 2"),
            &[0.0, 0.0],
            None,
            &params,
        )
        .expect("test: match");
    let nodes: Vec<u64> = rows.iter().map(|row| row.node_id).collect();
    assert_eq!(nodes, [3, 4]);
}

/// No path starts from an expired node, ends on one or passes through one.
#[test]
fn a_path_goes_through_no_expired_node() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let schema = GraphSchema::schemaless();
    let metric = DistanceMetric::Euclidean;
    let graph =
        Collection::create_graph_collection(dir.path().join("g"), "g", schema, None, metric)
            .expect("test: graph");
    for id in 1..=6 {
        graph
            .store_node_payload(id, &json!({"id": id}))
            .expect("test: node");
    }
    // 1 → 2 → 3 and 4 → 5 → 6.
    for (edge, from, to) in [(1, 1, 2), (2, 2, 3), (3, 4, 5), (4, 5, 6)] {
        let edge = GraphEdge::new(edge, from, to, "NEXT").expect("test: edge");
        graph.add_edge(edge).expect("test: edge");
    }
    let paths = |sql: &str| {
        let rows = graph.execute_match(&match_clause(sql), &HashMap::new());
        let ends = rows
            .expect("test: match")
            .into_iter()
            .map(|row| row.node_id);
        ends.collect::<std::collections::BTreeSet<u64>>()
    };
    let (one, two) = (
        "MATCH (a)-[:NEXT]->(b) RETURN b",
        "MATCH (a)-[:NEXT*2..2]->(b) RETURN b",
    );
    assert_eq!(paths(one), [2, 3, 5, 6].into());
    assert_eq!(paths(two), [3, 6].into());

    graph
        .store_node_payload(2, &expired(json!({"id": 2})))
        .expect("test: expired");
    assert_eq!(paths(one), [5, 6].into(), "2 is neither an end nor a start");
    assert_eq!(paths(two), [6].into(), "nor on the way");
}
