//! The bounds of a collection's traversals, and the answers of several
//! sources.

use std::time::{Duration, Instant};

use crate::collection::graph::{GraphEdge, TraversalConfig, TraversalResult};
use crate::collection::types::Collection;
use crate::error::Result;
use crate::guardrails::{QueryClockSkewGuard, QueryLimits};
use crate::DistanceMetric;
use tempfile::TempDir;

/// A collection with these `(source, target)` edges, numbered from 1.
fn graph(edges: &[(u64, u64)]) -> (Collection, TempDir) {
    let temp = TempDir::new().expect("test: temp dir");
    let collection = Collection::create(temp.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create collection");
    for (id, &(source, target)) in (1..).zip(edges) {
        for node in [source, target] {
            collection
                .store_node_payload(node, &serde_json::json!({}))
                .expect("test: store node");
        }
        let edge = GraphEdge::new(id, source, target, "NEXT").expect("test: valid edge");
        collection.add_edge(edge).expect("test: add edge");
    }
    (collection, temp)
}

fn chain(nodes: u64) -> (Collection, TempDir) {
    let edges: Vec<_> = (1..nodes).map(|node| (node, node + 1)).collect();
    graph(&edges)
}

fn limit_to(collection: &Collection, limits: &QueryLimits) {
    collection.runtime.guard_rails.update_limits(limits);
}

type Traversal = fn(&Collection, &TraversalConfig) -> Result<Vec<TraversalResult>>;

/// The three traversals, from node 1.
const ALL: [(&str, Traversal); 3] = [
    ("bfs", |on, config| on.traverse_bfs_config(1, config)),
    ("dfs", |on, config| on.traverse_dfs_config(1, config)),
    ("parallel", |on, config| {
        on.traverse_bfs_parallel(&[1], config)
    }),
];

/// What each traversal is refused with.
fn refusals(collection: &Collection, config: &TraversalConfig) -> Vec<String> {
    let refused = ALL.map(|(name, traverse)| {
        let refused = traverse(collection, config).expect_err(name);
        assert_eq!(refused.code(), "VELES-027", "{name}: {refused}");
        refused.to_string()
    });
    refused.to_vec()
}

fn nodes(results: &[TraversalResult]) -> Vec<(u64, u32)> {
    results.iter().map(|r| (r.target_id, r.depth)).collect()
}

fn all_hops(max_depth: u32) -> TraversalConfig {
    TraversalConfig::with_range(1, max_depth).with_limit(usize::MAX)
}

#[test]
fn a_traversal_deeper_than_the_limit_is_refused() {
    let (collection, _temp) = chain(12);
    for refused in refusals(&collection, &all_hops(u32::MAX)) {
        assert!(refused.contains("max=10, actual=11"), "{refused}");
    }
    // What is asked may be deeper than the limit, if the graph is not.
    let (shallow, _temp) = chain(11);
    for (name, traverse) in ALL {
        let found = traverse(&shallow, &all_hops(u32::MAX)).expect(name);
        assert_eq!(found.len(), 10, "{name}");
        let found = traverse(&collection, &all_hops(10)).expect(name);
        assert_eq!(found.len(), 10, "{name}");
    }
}

#[test]
fn a_traversal_that_reaches_too_many_nodes_is_refused() {
    let star: Vec<_> = (2..=9).map(|leaf| (1, leaf)).collect();
    let (collection, _temp) = graph(&star);
    limit_to(&collection, &QueryLimits::default().with_max_cardinality(7));
    for refused in refusals(&collection, &all_hops(3)) {
        assert!(refused.contains("max=7, actual=8"), "{refused}");
    }
    // Nodes too near to be results are reached all the same.
    let config = TraversalConfig::with_range(2, 3);
    assert_eq!(refusals(&collection, &config).len(), 3);

    limit_to(&collection, &QueryLimits::default().with_max_cardinality(8));
    for (name, traverse) in ALL {
        let found = traverse(&collection, &all_hops(3)).expect(name);
        assert_eq!(found.len(), 8, "{name}");
    }
}

/// A breadth-first traversal reads no further than its results.
#[test]
fn a_limit_keeps_a_breadth_first_traversal_within_the_bounds() {
    let star: Vec<_> = (2..=9).map(|leaf| (1, leaf)).collect();
    let (collection, _temp) = graph(&star);
    limit_to(&collection, &QueryLimits::default().with_max_cardinality(7));
    let config = TraversalConfig::with_range(1, 3).with_limit(5);
    for (name, traverse) in [ALL[0], ALL[2]] {
        let found = traverse(&collection, &config).expect(name);
        assert_eq!(found.len(), 5, "{name}");
    }
}

#[test]
fn a_traversal_out_of_time_is_refused() {
    let (collection, _temp) = chain(4);
    {
        let limits = QueryLimits::default().with_timeout_ms(500);
        limit_to(&collection, &limits);
        let _skew = QueryClockSkewGuard::activate(&collection.runtime.guard_rails, 1_000);
        for refused in refusals(&collection, &all_hops(3)) {
            assert!(refused.contains("max=500ms"), "{refused}");
        }
    }
    let now = Instant::now();
    assert_eq!(
        refusals(&collection, &all_hops(3).with_deadline(now)).len(),
        3
    );
    let later = all_hops(3).with_deadline(now + Duration::from_secs(3_600));
    for (name, traverse) in ALL {
        assert_eq!(traverse(&collection, &later).expect(name).len(), 3);
    }
}

/// The limit was spent on nodes too near to be results.
#[test]
fn several_sources_give_as_many_results_as_asked_from_min_depth_on() {
    let (collection, _temp) = graph(&[(1, 2), (1, 3), (1, 4), (2, 5), (3, 6), (4, 7)]);
    let config = TraversalConfig::with_range(2, 2).with_limit(2);
    for (name, traverse) in ALL {
        let found = traverse(&collection, &config).expect(name);
        assert_eq!(nodes(&found), [(5, 2), (6, 2)], "{name}");
    }
}

#[test]
fn several_sources_give_the_nearest_nodes_first() {
    let (collection, _temp) = graph(&[(1, 2), (2, 3), (10, 2), (10, 11), (11, 12)]);
    let from = |sources: &[u64], limit| {
        let config = all_hops(2).with_limit(limit);
        let found = collection.traverse_bfs_parallel(sources, &config);
        found.expect("test: traversal")
    };
    let all = [(2, 1), (2, 1), (11, 1), (3, 2), (3, 2), (12, 2)];
    assert_eq!(nodes(&from(&[1, 10], usize::MAX)), all);
    for limit in 0..=all.len() {
        assert_eq!(nodes(&from(&[1, 10], limit)), all[..limit]);
    }
    assert_eq!(nodes(&from(&[1, 10, 1], usize::MAX)), all, "1 counts once");
    // Each result is a path of its own source.
    let paths: Vec<_> = from(&[1, 10], 5).into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [vec![1], vec![3], vec![4], vec![1, 2], vec![3, 2]]);
}

/// The limits are those of the call, not of each source.
#[test]
fn several_sources_share_the_limits() {
    let (collection, _temp) = graph(&[(1, 2), (1, 3), (10, 11), (10, 12)]);
    limit_to(&collection, &QueryLimits::default().with_max_cardinality(3));
    let refused = collection.traverse_bfs_parallel(&[1, 10], &all_hops(2));
    assert_eq!(refused.expect_err("test: 4 nodes").code(), "VELES-027");
    let found = collection.traverse_bfs_parallel(&[1, 2], &all_hops(2));
    assert_eq!(found.expect("test: 2 nodes").len(), 2);
}
