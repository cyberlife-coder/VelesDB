//! Tests for neighbour-list eviction.

use super::super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::super::layer::{Layer, NodeId};
use super::super::NativeHnsw;
use crate::distance::DistanceMetric;

/// DotProduct distances between positively correlated vectors are negative
/// (`-dot`), below the `0.0` the scan for the farthest entry used to start
/// from: a node farther than every entry still displaced one. It displaces
/// none now.
#[test]
fn a_dot_product_list_keeps_its_entries_against_a_farther_node() {
    let g: NativeHnsw<CachedSimdDistance> = NativeHnsw::new(
        CachedSimdDistance::new(DistanceMetric::DotProduct, 2),
        24,
        100,
        8,
    );
    let rows: [&[f32]; 4] = [&[1.0, 0.0], &[0.9, 0.1], &[0.8, 0.2], &[0.1, 0.9]];
    let placed = g.allocate_batch(&rows).expect("test: place");
    let [owner, closest, close, far] = [placed[0].0, placed[1].0, placed[2].0, placed[3].0];
    let guard = g.vectors.read();
    let vectors = guard.as_ref().expect("test: arena");
    let owner_vec = vectors.get(owner).expect("test: owner");
    let far_dist = g.distance.distance(owner_vec, rows[3]);
    assert!(
        far_dist < 0.0,
        "a DotProduct distance here is below 0.0: {far_dist}"
    );

    let mut list = vec![closest, close];
    g.evict_most_redundant(&mut list, owner_vec, far, far_dist, vectors, |_| false);
    drop(guard);
    assert_eq!(list, [closest, close]);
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
