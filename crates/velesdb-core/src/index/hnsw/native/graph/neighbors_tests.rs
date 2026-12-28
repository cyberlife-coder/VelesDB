//! Tests for the choice of a node's links.

use super::super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::super::layer::{Layer, NodeId};
use super::super::{NativeHnsw, DEFAULT_ALPHA};
use super::stands_for;
use crate::distance::DistanceMetric;

/// A `DotProduct` distance is below zero between vectors that agree: a node
/// farther than every entry of a full list displaces none.
#[test]
fn a_dot_product_list_keeps_its_entries_against_a_farther_node() {
    let g = graph(DistanceMetric::DotProduct, 2, DEFAULT_ALPHA);
    let rows: [&[f32]; 4] = [&[1.0, 0.0], &[0.9, 0.1], &[0.8, 0.2], &[0.1, 0.9]];
    let placed = g.allocate_batch(&rows).expect("test: place");
    let [owner, closest, close, far] = [placed[0].0, placed[1].0, placed[2].0, placed[3].0];
    let layers = [Layer::new_base(rows.len())];
    layers[0].set_neighbors(owner, vec![closest, close]);
    let guard = g.vectors.read();
    let vectors = guard.as_ref().expect("test: arena");

    g.connect_back_with_pruning(far, owner, 0, 2, vectors, &layers);

    drop(guard);
    assert_eq!(layers[0].get_neighbors(owner), [closest, close]);
}

/// Five 2-d points — an owner, its two neighbours, a node far from it and
/// one close to it — placed in `g`, and a base layer where the owner links
/// the two neighbours and every other node links the owner, all served.
fn star(g: &NativeHnsw<CachedSimdDistance>) -> (Layer, [NodeId; 5]) {
    let rows: [&[f32]; 5] = [&[0., 0.], &[1., 0.], &[0., 1.], &[9., 9.], &[0.1, 0.1]];
    let placed = g.allocate_batch(&rows).expect("test: place");
    let ids: [NodeId; 5] = std::array::from_fn(|i| placed[i].0);
    let layer = Layer::new_base(rows.len());
    layer.set_neighbors(ids[0], vec![ids[1], ids[2]]);
    for &node in &ids[1..] {
        layer.set_neighbors(node, vec![ids[0]]);
    }
    layer.rebuild_csr();
    assert_eq!(layer.csr_probe().served, rows.len());
    (layer, ids)
}

/// A back-link that leaves the neighbour's list as it was stamps nothing:
/// the edge already there, or a full list the new node does not improve.
/// The neighbour stays on the snapshot and no rebuild comes closer. A real
/// eviction is stamped.
#[test]
fn a_back_link_that_changes_nothing_keeps_its_node_served() {
    let g: NativeHnsw<CachedSimdDistance> = NativeHnsw::new(
        CachedSimdDistance::new(DistanceMetric::Euclidean, 2),
        24,
        100,
        8,
    );
    let (layer, [owner, a, b, far, close]) = star(&g);
    let layers = [layer];
    let guard = g.vectors.read();
    let vectors = guard.as_ref().expect("test: arena");
    let before = layers[0].csr_probe();

    g.connect_back_with_pruning(a, owner, 0, 2, vectors, &layers);
    g.connect_back_with_pruning(far, owner, 0, 2, vectors, &layers);
    let after = layers[0].csr_probe();
    assert_eq!(
        layers[0].get_neighbors(owner),
        [a, b],
        "a no-op changed the list"
    );
    assert_eq!(
        after.served, before.served,
        "a no-op back-link sent its node to the lock"
    );
    assert_eq!(
        after.dirty, before.dirty,
        "a no-op back-link dirtied its node"
    );

    g.connect_back_with_pruning(close, owner, 0, 2, vectors, &layers);
    drop(guard);
    assert!(layers[0].get_neighbors(owner).contains(&close));
    let served = layers[0].csr_probe().served;
    assert_eq!(served, before.served - 1, "an eviction went unstamped");
}

fn graph(metric: DistanceMetric, dimension: usize, alpha: f32) -> NativeHnsw<CachedSimdDistance> {
    let engine = CachedSimdDistance::new(metric, dimension);
    NativeHnsw::new_with_dimension_and_alpha(engine, 24, 100, 64, dimension, alpha)
        .expect("test: graph")
}

/// The owner of a list at the origin, five nodes of one group beside it and
/// one node of a group a hundred times farther, the other way.
fn owner_group_and_far(g: &NativeHnsw<CachedSimdDistance>) -> (NodeId, Vec<NodeId>, NodeId) {
    let rows: [&[f32]; 7] = [
        &[0.0, 0.0],
        &[-1.0, 0.0],
        &[-1.1, 0.0],
        &[-1.2, 0.0],
        &[-1.3, 0.0],
        &[-1.4, 0.0],
        &[100.0, 0.0],
    ];
    let placed = g.allocate_batch(&rows).expect("test: place");
    let ids: Vec<NodeId> = placed.iter().map(|p| p.0).collect();
    (ids[0], ids[1..6].to_vec(), ids[6])
}

/// The five nearest candidates are one direction: the first stands for them,
/// and the only way to the far group is kept.
#[test]
fn a_new_node_links_to_a_far_group_past_nearer_nodes_of_one_direction() {
    for alpha in [1.0, 1.2] {
        let g = graph(DistanceMetric::Euclidean, 2, alpha);
        let (owner, group, far) = owner_group_and_far(&g);
        let candidates = g.with_vectors_read(|vectors| {
            let at = |n: NodeId| vectors.get(n).expect("test: vector");
            let nodes = group.iter().copied().chain([far]);
            nodes
                .map(|n| (n, g.distance.distance(at(owner), at(n))))
                .collect::<Vec<(NodeId, f32)>>()
        });

        assert_eq!(
            g.select_neighbors(&[0.0, 0.0], &candidates, 4),
            [group[0], far],
            "{alpha}"
        );
    }
}

/// A full list of one direction makes room for the far group's node that
/// links back to it, which it used to turn away as farther than every entry.
#[test]
fn a_full_list_takes_the_link_back_from_a_far_group() {
    let g = graph(DistanceMetric::Euclidean, 2, 1.0);
    let (owner, group, far) = owner_group_and_far(&g);
    let layers = [Layer::new_base(7)];
    layers[0].set_neighbors(owner, group.clone());
    let guard = g.vectors.read();
    let vectors = guard.as_ref().expect("test: arena");

    g.connect_back_with_pruning(far, owner, 0, group.len(), vectors, &layers);

    drop(guard);
    assert_eq!(layers[0].get_neighbors(owner), [group[0], far]);
}

/// The larger alpha, the fewer candidates a node kept stands for.
#[test]
fn a_larger_alpha_keeps_more_links() {
    assert!(stands_for(1.0, 1.1, 1.0));
    assert!(!stands_for(1.2, 1.1, 1.0));
}

/// The rows an owner at `rows[0]` links to among the others, `max` at most.
fn links_among(metric: DistanceMetric, rows: &[&[f32]], max: usize) -> Vec<usize> {
    let g = graph(metric, 2, DEFAULT_ALPHA);
    let placed = g.allocate_batch(rows).expect("test: place");
    let nodes: Vec<NodeId> = placed.iter().map(|p| p.0).collect();
    let mut candidates: Vec<(NodeId, f32)> = (1..rows.len())
        .map(|i| (nodes[i], g.distance.distance(rows[0], rows[i])))
        .collect();
    candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
    let links = g.select_neighbors(rows[0], &candidates, max);
    let row_of = |link: &NodeId| nodes.iter().position(|node| node == link);
    links.iter().filter_map(row_of).collect()
}

/// The owner is one of many copies of a row: one of the others is enough, and
/// the row far from them has a slot.
#[test]
fn one_copy_stands_for_the_others() {
    let copy: &[f32] = &[0.3, 0.7];
    for metric in [
        DistanceMetric::Euclidean,
        DistanceMetric::Cosine,
        DistanceMetric::DotProduct,
    ] {
        let links = links_among(metric, &[copy, copy, copy, copy, &[-9.0, -8.0]], 2);
        assert_eq!(links, [1, 4], "{metric:?}");
    }
}

/// The second row scores above every other with every row, for being long: it
/// stands for none. The third does for the fourth, which is beside it.
#[test]
fn a_long_row_stands_for_no_other_under_an_inner_product() {
    let rows: [&[f32]; 5] = [
        &[1.0, 1.0],
        &[9.0, 10.0],
        &[1.5, 1.4],
        &[1.5, 1.3],
        &[0.2, 1.0],
    ];
    assert_eq!(links_among(DistanceMetric::DotProduct, &rows, 3), [1, 2, 4]);
}
