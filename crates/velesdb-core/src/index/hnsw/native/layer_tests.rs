//! Tests for Layer module.

use super::layer::{Layer, Links, NodeId};

#[test]
fn test_layer_new_empty() {
    let layer = Layer::new(0);
    assert_eq!(layer.get_neighbors(0), Vec::<NodeId>::new());
}

#[test]
fn test_layer_new_with_capacity() {
    let layer = Layer::new(10);
    // All nodes should have empty neighbor lists
    for i in 0..10 {
        assert!(layer.get_neighbors(i).is_empty());
    }
}

#[test]
fn test_layer_set_and_get_neighbors() {
    let layer = Layer::new(5);
    let neighbors = vec![1, 2, 3];

    layer.set_neighbors(0, neighbors.clone());
    assert_eq!(layer.get_neighbors(0), neighbors);
}

#[test]
fn test_layer_get_neighbors_out_of_bounds() {
    let layer = Layer::new(5);
    // Should return empty vec for out of bounds
    assert!(layer.get_neighbors(100).is_empty());
}

#[test]
fn test_layer_set_neighbors_out_of_bounds() {
    let layer = Layer::new(5);
    // Should not panic, just no-op
    layer.set_neighbors(100, vec![1, 2, 3]);
    assert!(layer.get_neighbors(100).is_empty());
}

#[test]
fn test_layer_ensure_capacity_grows() {
    let mut layer = Layer::new(5);
    assert!(layer.get_neighbors(10).is_empty());

    layer.ensure_capacity(10);
    layer.set_neighbors(10, vec![1, 2]);
    assert_eq!(layer.get_neighbors(10), vec![1, 2]);
}

#[test]
fn test_layer_ensure_capacity_no_shrink() {
    let mut layer = Layer::new(10);
    layer.set_neighbors(5, vec![1, 2, 3]);

    // ensure_capacity with smaller value should not affect existing data
    layer.ensure_capacity(3);
    assert_eq!(layer.get_neighbors(5), vec![1, 2, 3]);
}

#[test]
fn test_layer_multiple_nodes() {
    let layer = Layer::new(3);

    layer.set_neighbors(0, vec![1, 2]);
    layer.set_neighbors(1, vec![0, 2]);
    layer.set_neighbors(2, vec![0, 1]);

    assert_eq!(layer.get_neighbors(0), vec![1, 2]);
    assert_eq!(layer.get_neighbors(1), vec![0, 2]);
    assert_eq!(layer.get_neighbors(2), vec![0, 1]);
}

#[test]
fn test_layer_overwrite_neighbors() {
    let layer = Layer::new(5);

    layer.set_neighbors(0, vec![1, 2, 3]);
    assert_eq!(layer.get_neighbors(0), vec![1, 2, 3]);

    layer.set_neighbors(0, vec![4, 5]);
    assert_eq!(layer.get_neighbors(0), vec![4, 5]);
}

#[test]
fn test_layer_empty_neighbors() {
    let layer = Layer::new(5);

    layer.set_neighbors(0, vec![1, 2, 3]);
    layer.set_neighbors(0, vec![]);

    assert!(layer.get_neighbors(0).is_empty());
}

#[test]
fn test_layer_with_neighbors_reads_slice() {
    let layer = Layer::new(4);
    layer.set_neighbors(2, vec![7, 8, 9]);

    let len = layer.with_neighbors(2, <[usize]>::len);
    assert_eq!(len, Some(3));

    let sum = layer.with_neighbors(2, |neighbors| neighbors.iter().sum::<usize>());
    assert_eq!(sum, Some(24));
}

#[test]
fn test_layer_with_neighbors_out_of_bounds_returns_none() {
    let layer = Layer::new(1);
    let result = layer.with_neighbors(99, <[usize]>::len);
    assert_eq!(result, None);
}

/// A base layer holding a ring of `nodes` (node `i` links to `i + 1`), its
/// CSR snapshot built.
fn base_ring(nodes: usize) -> Layer {
    let layer = Layer::new_base(nodes);
    for node in 0..nodes {
        layer.set_neighbors(node, vec![(node + 1) % nodes]);
    }
    layer.rebuild_csr();
    assert_served(&layer, nodes);
    layer
}

/// The snapshot serves all `nodes` populated nodes.
fn assert_served(layer: &Layer, nodes: usize) {
    let probe = layer.csr_probe();
    assert_eq!((probe.served, probe.populated), (nodes, nodes));
}

/// Every node reads, through whatever the layer serves, its live list.
fn assert_reads_live(layer: &Layer, nodes: usize) {
    let snapshot = layer.csr_snapshot();
    for node in 0..nodes {
        let read: Vec<NodeId> = layer
            .with_neighbors_resolved(node, snapshot.as_deref(), |n| n.iter().collect())
            .unwrap_or_default();
        assert_eq!(read, layer.get_neighbors(node), "node {node}");
    }
}

#[test]
fn a_reorder_rebuilds_the_snapshot_after_the_epochs_ran_out() {
    let nodes = 16;
    let mut layer = base_ring(nodes);
    layer.exhaust_csr_epochs();
    layer.set_neighbors(3, vec![5]);

    // Reverse the numbering.
    let old_to_new: Vec<usize> = (0..nodes).rev().collect();
    layer.remap_ids(&old_to_new);

    assert!(
        layer.csr_snapshot().is_some(),
        "no snapshot after the reorder"
    );
    assert_served(&layer, nodes);
    assert_reads_live(&layer, nodes);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn a_reorder_whose_rebuild_fails_leaves_no_old_numbering_published() {
    let nodes = 16;
    let mut layer = base_ring(nodes);
    // An id past `u32`: the rebuild that ends the reorder cannot succeed.
    layer.set_neighbors(0, vec![u32::MAX as usize + 1]);

    let old_to_new: Vec<usize> = (0..nodes).rev().collect();
    layer.remap_ids(&old_to_new);

    assert!(layer.csr_snapshot().is_none(), "the old snapshot survived");
    assert_reads_live(&layer, nodes);
}

#[test]
fn a_presized_load_stamps_only_the_nodes_it_fills() {
    // A load writes every presized slot back, the empty ones included.
    let capacity = 100_000;
    let real = 3_000;
    let layer = Layer::new_base(capacity);
    for node in 0..capacity {
        let list = if node < real {
            vec![(node + 1) % real]
        } else {
            vec![]
        };
        layer.set_neighbors(node, list);
    }
    layer.with_neighbors_mut(capacity - 1, |_| ((), false));

    let probe = layer.csr_probe();
    assert_eq!(probe.live, real, "empty slots became live");
    assert_eq!(probe.stats.writes, real as u64, "empty slots were stamped");
    assert_eq!(probe.stamp_chunks, real.div_ceil(1_024));
}

#[test]
fn a_write_that_leaves_a_list_unchanged_keeps_its_node_served() {
    let nodes = 16;
    let layer = base_ring(nodes);
    let before = layer.csr_probe();
    // The same list set again, and an edge already present linked again.
    layer.set_neighbors(3, vec![4]);
    layer.with_neighbors_mut(5, |list| {
        if list.contains(&6) {
            return ((), false);
        }
        list.push(6);
        ((), true)
    });

    let after = layer.csr_probe();
    assert_eq!(
        after.served, nodes,
        "a no-op write sent its node to the lock"
    );
    assert_eq!(after.dirty, before.dirty, "a no-op write dirtied its node");
    assert_eq!(after.stats.writes, before.stats.writes);

    layer.set_neighbors(3, vec![4, 5]);
    assert_eq!(
        layer.csr_probe().served,
        nodes - 1,
        "a real write was not stamped"
    );
}

/// What a list knows of its entries holds until something else writes the
/// list, and goes with a renumbering, which moves the lists.
#[test]
fn a_list_written_otherwise_forgets_what_was_chosen_together() {
    let layer = Layer::new_base(2);
    let links = Links {
        nodes: vec![1],
        agreed: 1,
    };
    let agreed = |layer: &Layer, node| {
        let read = |_: &mut Vec<NodeId>, agreed: &mut usize| (*agreed, false);
        layer.update_links(node, read).expect("test: list")
    };
    layer.set_links(0, links.clone());
    layer.with_neighbors_mut(0, |_| ((), false));
    assert_eq!(agreed(&layer, 0), 1, "a write that changed nothing");

    layer.with_neighbors_mut(0, |list| (list.push(0), true));
    assert_eq!(agreed(&layer, 0), 0, "a changed list");

    layer.set_links(0, links.clone());
    layer.set_neighbors(0, vec![1]);
    assert_eq!(agreed(&layer, 0), 0, "a list set whole");

    let mut layer = layer;
    layer.set_links(0, links);
    layer.remap_ids(&[1, 0]);
    for node in [0, 1] {
        assert_eq!(agreed(&layer, node), 0, "a renumbered layer, node {node}");
    }
}
