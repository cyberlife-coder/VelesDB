//! Tests for `graph_walk` — the depth-first walk core and WASM share.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, VecDeque};

use crate::graph_walk::{ShortestDepthFirst, WalkBounds, WalkStep};

/// Adjacency lists, `(target, edge_id)` in edge order.
type Graph = BTreeMap<u64, Vec<(u64, u64)>>;

fn graph(edges: &[(u64, u64)]) -> Graph {
    let mut adjacency = Graph::new();
    for (edge_id, &(source, target)) in (1u64..).zip(edges) {
        adjacency.entry(source).or_default().push((target, edge_id));
    }
    adjacency
}

fn bounds(max_depth: u32) -> WalkBounds {
    WalkBounds {
        max_depth,
        max_nodes: usize::MAX,
    }
}

/// Every step of a walk from `source`, and how many times it listed a
/// node's edges.
fn walk(adjacency: &Graph, source: u64, walk_bounds: WalkBounds) -> (Vec<WalkStep>, usize) {
    let mut expansions = 0usize;
    let outgoing = |node: u64| {
        expansions += 1;
        adjacency.get(&node).cloned().unwrap_or_default()
    };
    let steps = ShortestDepthFirst::new(source, walk_bounds, outgoing, || false).collect();
    (steps, expansions)
}

/// The fewest-hops depth of every node within `max_depth`, source excluded.
fn bfs_depths(adjacency: &Graph, source: u64, max_depth: u32) -> BTreeMap<u64, u32> {
    let mut depths = BTreeMap::from([(source, 0)]);
    let mut queue = VecDeque::from([source]);
    while let Some(node) = queue.pop_front() {
        let depth = depths[&node];
        if depth == max_depth {
            continue;
        }
        for &(target, _) in adjacency.get(&node).into_iter().flatten() {
            if let Entry::Vacant(slot) = depths.entry(target) {
                slot.insert(depth + 1);
                queue.push_back(target);
            }
        }
    }
    depths.remove(&source);
    depths
}

/// 1 -> 2 -> 3 -> 4 and 1 -> 3, chain edge first: a visit-once DFS meets 3
/// at depth 2.
fn shortcut_graph() -> Graph {
    graph(&[(1, 2), (2, 3), (3, 4), (1, 3)])
}

#[test]
fn steps_are_a_depth_first_preorder_of_fewest_hops_paths() {
    let (steps, _) = walk(&shortcut_graph(), 1, bounds(5));
    let order: Vec<(u64, u32, u64)> = steps.iter().map(|s| (s.node, s.depth, s.parent)).collect();
    // 1's edges in order are 1->2 (edge 1) then 1->3 (edge 4); 3 is one hop
    // from 1, so it is not entered through 2.
    assert_eq!(order, vec![(2, 1, 1), (3, 1, 1), (4, 2, 3)]);
    assert_eq!(steps[1].edge_id, 4);
}

#[test]
fn reaches_every_node_within_the_bound_at_its_fewest_hops_depth() {
    // A chain 0 -> ... -> 9 with shortcuts 0 -> {3, 6}, chain edges first.
    let mut edges: Vec<(u64, u64)> = (0..9).map(|k| (k, k + 1)).collect();
    edges.extend([(0, 3), (0, 6)]);
    let adjacency = graph(&edges);
    for max_depth in 0..6 {
        let (steps, _) = walk(&adjacency, 0, bounds(max_depth));
        let reached: BTreeMap<u64, u32> = steps.iter().map(|s| (s.node, s.depth)).collect();
        assert_eq!(reached.len(), steps.len(), "a node is a step once");
        assert_eq!(
            reached,
            bfs_depths(&adjacency, 0, max_depth),
            "max_depth {max_depth}"
        );
    }
}

#[test]
fn a_prefix_of_the_walk_is_what_a_smaller_take_yields() {
    let adjacency = graph(&[(1, 2), (1, 3), (2, 4), (3, 4), (4, 5), (2, 5), (5, 1)]);
    let (all, _) = walk(&adjacency, 1, bounds(4));
    assert_eq!(all.len(), 4, "control: the walk reaches 2, 3, 4 and 5");
    for take in 0..=all.len() {
        let prefix: Vec<WalkStep> =
            ShortestDepthFirst::new(1, bounds(4), |n| adjacency[&n].clone(), || false)
                .take(take)
                .collect();
        assert_eq!(prefix, all[..take], "take {take}");
    }
}

#[test]
fn the_source_is_never_a_step_even_on_a_cycle() {
    let (steps, _) = walk(&graph(&[(1, 2), (2, 1), (2, 3), (3, 1)]), 1, bounds(10));
    let nodes: Vec<u64> = steps.iter().map(|s| s.node).collect();
    assert_eq!(nodes, vec![2, 3]);
}

#[test]
fn a_chain_with_shortcuts_is_walked_in_linear_expansions() {
    // The chain 0 -> 1 -> ... -> 2999 with a shortcut 0 -> k to every node,
    // chain edge first: re-expanding a node each time a shorter path reaches
    // it costs O(V × max_depth) expansions here.
    let n = 3_000u64;
    let mut edges: Vec<(u64, u64)> = (0..n - 1).map(|k| (k, k + 1)).collect();
    edges.extend((2..n).map(|k| (0, k)));
    let (steps, expansions) = walk(&graph(&edges), 0, bounds(3_000));
    assert_eq!(steps.len() as u64, n - 1, "every node is reached");
    assert!(expansions as u64 <= 2 * n, "{expansions} expansions");
}

#[test]
fn a_complete_digraph_is_walked_in_linear_expansions() {
    let n = 200u64;
    let edges: Vec<(u64, u64)> = (0..n)
        .flat_map(|s| (0..n).filter(move |&t| t != s).map(move |t| (s, t)))
        .collect();
    let (steps, expansions) = walk(&graph(&edges), 0, bounds(199));
    assert_eq!(steps.len() as u64, n - 1, "every node is reached");
    assert!(expansions as u64 <= 2 * n, "{expansions} expansions");
}

#[test]
fn max_nodes_bounds_what_one_hub_adds() {
    // Issue #906: one high-out-degree hub must not grow the walk past its
    // node bound.
    let edges: Vec<(u64, u64)> = (1..=5_000).map(|t| (0, t)).collect();
    let walk_bounds = WalkBounds {
        max_depth: 3,
        max_nodes: 10,
    };
    let (steps, _) = walk(&graph(&edges), 0, walk_bounds);
    assert_eq!(steps.len(), 9, "ten nodes, the source included");
}

#[test]
fn stop_ends_the_walk() {
    let adjacency = graph(&[(1, 2), (2, 3), (3, 4)]);
    let mut asked = 0u32;
    // Three expansions in the breadth-first pass, then the source's in the
    // depth-first one; the stop fires on the expansion of 2.
    let steps: Vec<u64> = ShortestDepthFirst::new(
        1,
        bounds(5),
        |n| adjacency.get(&n).cloned().unwrap_or_default(),
        || {
            asked += 1;
            asked > 5
        },
    )
    .map(|s| s.node)
    .collect();
    assert_eq!(steps, vec![2]);

    let stopped_at_once: Vec<WalkStep> =
        ShortestDepthFirst::new(1, bounds(5), |n| adjacency[&n].clone(), || true).collect();
    assert!(stopped_at_once.is_empty());
}
