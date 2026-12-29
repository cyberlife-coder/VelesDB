//! Tests for the choice of a node's links.

use super::super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::super::layer::{Layer, NodeId};
use super::super::{NativeHnsw, DEFAULT_ALPHA};
use super::stands_for;
use crate::distance::DistanceMetric;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::sync::atomic::{AtomicUsize, Ordering};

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
            g.select_neighbors(&[0.0, 0.0], &candidates, 4).nodes,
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
    let links = g.select_neighbors(rows[0], &candidates, max).nodes;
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

/// Three quarters of an inner-product list go to the rows nearest in space that
/// no other stands for, the rest to the best scores, long rows that are near
/// none. The slots the first part leaves empty are not given to the second.
#[test]
fn an_inner_product_list_is_near_rows_then_best_scores() {
    let rows: [&[f32]; 8] = [
        &[1.0, 1.0],
        &[1.0, 1.1],
        &[1.0, 1.2],
        &[1.2, 0.9],
        &[-1.0, 1.0],
        &[9.0, 1.0],
        &[1.0, 9.0],
        &[8.0, 1.0],
    ];
    // 1 and 3 stand for every row but 4, and 5 and 6 score best.
    let links = |max| links_among(DistanceMetric::DotProduct, &rows, max);
    assert_eq!(links(4), [1, 3, 4, 5]);
    assert_eq!(links(8), [1, 3, 4, 5, 6], "three of the six stay empty");
}

/// A row that is not a number differs from itself, and still takes one link.
#[test]
fn a_row_that_is_not_a_number_takes_one_link() {
    let rows: [&[f32]; 2] = [&[1.0, 1.0], &[f32::NAN, 1.0]];
    assert_eq!(links_among(DistanceMetric::DotProduct, &rows, 4), [1]);
}

/// Sixty copies of a row stored at a unit norm, whose distance to itself is
/// not always zero, take one link.
#[test]
fn copies_at_a_unit_norm_take_one_link() {
    let mut draw = StdRng::seed_from_u64(7);
    for dimension in [32, 128, 384] {
        for _ in 0..20 {
            let row: Vec<f32> = (0..dimension).map(|_| draw.random()).collect();
            let engine = CachedSimdDistance::new_prenormalized(DistanceMetric::Cosine, dimension);
            let g = NativeHnsw::new_with_dimension(engine, 24, 100, 64, dimension)
                .expect("test: graph");
            let placed = g
                .allocate_batch(&[row.as_slice(); 60])
                .expect("test: place");
            let links = g.with_vectors_read(|vectors| {
                let at = |n: NodeId| vectors.get(n).expect("test: vector");
                let owner = at(placed[0].0);
                let nodes = placed[1..].iter().map(|p| p.0);
                let candidates: Vec<(NodeId, f32)> = nodes
                    .map(|n| (n, g.distance.distance(owner, at(n))))
                    .collect();
                g.select_neighbors(owner, &candidates, 48).nodes
            });
            assert_eq!(links.len(), 1, "{dimension}: {links:?}");
        }
    }
}

/// Rows of other values and the same bits lie at no Hamming distance.
#[test]
fn rows_at_no_distance_take_one_link() {
    let rows: [&[f32]; 4] = [&[0.6, 0.1], &[0.7, 0.2], &[0.8, 0.3], &[0.9, 0.4]];
    assert_eq!(links_among(DistanceMetric::Hamming, &rows, 3), [1]);
}

/// `count` rows of independent coordinates: hardly any stands for another.
fn scattered(count: usize, dimension: usize) -> Vec<Vec<f32>> {
    let mut draw = StdRng::seed_from_u64(11);
    let mut row = || (0..dimension).map(|_| draw.random::<f32>() - 0.5).collect();
    (0..count).map(|_| row()).collect()
}

/// Every list of a graph of `rows` inserted one by one; with `forgetful`, no
/// list keeps from one insertion to the next what it chose together.
fn lists(metric: DistanceMetric, rows: &[Vec<f32>], forgetful: bool) -> Vec<Vec<Vec<NodeId>>> {
    let dimension = rows[0].len();
    let engine = CachedSimdDistance::new_prenormalized(metric, dimension);
    let g =
        NativeHnsw::new_with_dimension(engine, 6, 40, rows.len(), dimension).expect("test: graph");
    for row in rows {
        g.insert(row).expect("test: insert");
        if forgetful {
            for layer in g.layers.write().iter_mut() {
                layer.forget_agreed();
            }
        }
    }
    let layers = g.layers.read();
    let of = |layer: &Layer| (0..rows.len()).map(|n| layer.get_neighbors(n)).collect();
    layers.iter().map(of).collect()
}

/// What a list remembers of its last choice spares comparisons, and changes no
/// link.
#[test]
fn the_links_are_those_of_a_choice_that_compares_every_pair() {
    let near = |i: usize, row: Vec<f32>| -> Vec<f32> {
        let group = if i % 7 < 3 { 2.0 } else { -1.0 };
        row.iter().map(|x| group + x * 0.1).collect()
    };
    let scattered = scattered(600, 16);
    let grouped: Vec<Vec<f32>> = scattered
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, row)| near(i, row))
        .collect();
    for metric in [
        DistanceMetric::Euclidean,
        DistanceMetric::Cosine,
        DistanceMetric::DotProduct,
    ] {
        for rows in [&scattered, &grouped] {
            assert!(
                lists(metric, rows, false) == lists(metric, rows, true),
                "{metric:?}"
            );
        }
    }
}

/// An engine that counts the distances asked of it.
struct Counting(CachedSimdDistance, AtomicUsize);

impl DistanceEngine for Counting {
    fn distance(&self, a: &[f32], b: &[f32]) -> f32 {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.distance(a, b)
    }

    fn metric(&self) -> DistanceMetric {
        self.0.metric()
    }
}

/// A full list whose entries were chosen together compares the newcomer with
/// each, not each with each: 48 entries make over 1,100 pairs.
#[test]
fn a_full_list_compares_a_new_node_with_its_entries_only() {
    let (dimension, max) = (64, 48);
    let mut rows = vec![vec![0.0; dimension]];
    rows.extend(scattered(max + 1, dimension));
    let rows: Vec<&[f32]> = rows.iter().map(Vec::as_slice).collect();
    let engine = CachedSimdDistance::new(DistanceMetric::Euclidean, dimension);
    let engine = Counting(engine, AtomicUsize::new(0));
    let g =
        NativeHnsw::new_with_dimension(engine, max / 2, 100, 64, dimension).expect("test: graph");
    let placed = g.allocate_batch(&rows).expect("test: place");
    let (owner, new) = (placed[0].0, placed[max + 1].0);
    let mut candidates: Vec<(NodeId, f32)> = (1..=max)
        .map(|i| (placed[i].0, g.distance.distance(rows[0], rows[i])))
        .collect();
    candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
    let links = g.select_neighbors(rows[0], &candidates, max);
    assert_eq!(links.nodes.len(), max, "test: a full list");
    let layers = [Layer::new_base(rows.len())];
    layers[0].set_links(owner, links);
    let guard = g.vectors.read();
    let vectors = guard.as_ref().expect("test: arena");
    g.distance.1.store(0, Ordering::Relaxed);

    g.connect_back_with_pruning(new, owner, 0, max, vectors, &layers);

    drop(guard);
    let asked = g.distance.1.load(Ordering::Relaxed);
    assert!(asked <= 2 * (max + 1), "{asked} distances");
}
