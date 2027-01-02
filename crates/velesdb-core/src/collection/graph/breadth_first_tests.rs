use super::*;

/// A store with these `(source, target)` edges, numbered from 1.
fn store(edges: &[(u64, u64)]) -> EdgeStore {
    let mut store = EdgeStore::new();
    for (id, &(source, target)) in (1..).zip(edges) {
        let edge = GraphEdge::new(id, source, target, "LINK").expect("test: valid edge");
        store.add_edge(edge).expect("test: add edge");
    }
    store
}

fn both(store: &EdgeStore, limit: usize) -> Vec<(u64, u32, Vec<u64>)> {
    let config = TraversalConfig::with_range(1, 3).with_limit(limit);
    let results = bfs_traverse_both(store, 1, &config);
    let results = results.into_iter();
    results.map(|r| (r.target_id, r.depth, r.path)).collect()
}

/// Each direction had half of the limit: with no incoming edge, half of the
/// results were lost.
#[test]
fn both_directions_give_as_many_results_as_asked() {
    let star: Vec<_> = (2..=11).map(|leaf| (1, leaf)).collect();
    for limit in [1, 9, 10, 100] {
        assert_eq!(both(&store(&star), limit).len(), limit.min(10));
    }
}

/// Node 3 is reached along one edge, then against another.
#[test]
fn both_directions_mix_along_a_path() {
    let graph = store(&[(1, 2), (3, 2), (3, 4)]);
    assert_eq!(
        both(&graph, 10),
        [(2, 1, vec![1]), (3, 2, vec![1, 2]), (4, 3, vec![1, 2, 3])]
    );
}

/// A node is expanded once per source, and no more once the walk is over.
#[test]
fn a_walk_lists_the_edges_of_a_node_once() {
    let mut asked = Vec::new();
    let config = TraversalConfig::with_range(1, 9).with_limit(3);
    let bounds = WalkBounds {
        max_depth: 9,
        max_nodes: usize::MAX,
    };
    let edges = |node: u64| {
        asked.push(node);
        // Back to the source, to a node already reached, and on.
        [(1, 100 + node), (2, 200 + node), (node + 1, 300 + node)]
    };
    let (results, walked) = breadth_first(&[1], &config, bounds, edges, || false);
    assert_eq!(asked, [1, 2, 3]);
    assert_eq!(results.len(), 3);
    let expected = Walked {
        reached: 3,
        deepest: 3,
    };
    assert_eq!(walked, expected);
}
