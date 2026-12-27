//! `GraphStore.dfs` against the DFS of a `velesdb-core` edge store holding
//! the same edges: one walk, so the same nodes, depths and order.

use velesdb_core::collection::graph::{dfs_traverse, EdgeStore, TraversalConfig};

use crate::{GraphEdge, GraphNode, GraphStore};

/// Both stores, built from `(edge_id, source, target)` in this order.
fn stores(edges: &[(u64, u64, u64)]) -> (GraphStore, EdgeStore) {
    let mut wasm = GraphStore::new();
    let mut core = EdgeStore::new();
    for &(id, source, target) in edges {
        for node in [source, target] {
            wasm.add_node(GraphNode::new(node, "N"));
        }
        wasm.add_edge(GraphEdge::new(id, source, target, "E").expect("test: edge"))
            .expect("test: add edge");
        core.add_edge(
            velesdb_core::collection::graph::GraphEdge::new(id, source, target, "E")
                .expect("test: core edge"),
        )
        .expect("test: add core edge");
    }
    (wasm, core)
}

/// `(node, depth)` of each step, in order, from both stores.
fn both_walks(edges: &[(u64, u64, u64)], max_depth: u32, limit: usize) -> [Vec<(u64, u32)>; 2] {
    let (wasm, core) = stores(edges);
    let wasm_steps = wasm
        .dfs(1, max_depth as usize, limit)
        .into_iter()
        .map(|(id, depth)| (id.0, u32::try_from(depth).expect("test: depth")))
        .collect();
    let config = TraversalConfig {
        min_depth: 1,
        max_depth,
        limit,
        rel_types: Vec::new(),
        deadline: None,
    };
    let core_steps = dfs_traverse(&core, 1, &config)
        .into_iter()
        .map(|r| (r.target_id, r.depth))
        .collect();
    [wasm_steps, core_steps]
}

#[test]
fn a_node_met_first_at_max_depth_is_reached_through_its_shorter_path() {
    // 1 -> 2 -> 3 -> 4 and 1 -> 3, chain edge first: a visit-once DFS meets 3
    // at depth 2, the bound, and never reaches 4.
    let edges = [(100, 1, 2), (101, 2, 3), (102, 3, 4), (103, 1, 3)];
    let [wasm, core] = both_walks(&edges, 2, 10);
    assert_eq!(wasm, vec![(2, 1), (3, 1), (4, 2)]);
    assert_eq!(wasm, core);
}

#[test]
fn the_wasm_and_core_walks_agree_on_every_bound() {
    let edges = [
        (100, 1, 2),
        (101, 2, 3),
        (102, 3, 4),
        (103, 4, 5),
        (104, 1, 4),
        (105, 5, 2),
        (106, 2, 6),
        (107, 6, 1),
    ];
    for max_depth in 0..5 {
        for limit in 0..7 {
            let [wasm, core] = both_walks(&edges, max_depth, limit);
            assert_eq!(wasm, core, "max_depth {max_depth}, limit {limit}");
        }
    }
}
