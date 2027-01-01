//! What a walk's nodes become once those a search may not return are refused.

use super::{Admitted, Cut};

/// What a search for 3 nodes takes from a walk that found nodes 0 to `found` - 1, the
/// nearest first, when `width` was the most it could find.
fn of(found: u16, width: usize, admits: impl Fn(usize) -> bool) -> (Vec<usize>, bool) {
    let found: Vec<_> = (0..found)
        .map(|node| (usize::from(node), f32::from(node)))
        .collect();
    let admitted = Admitted::of(&found, Cut::At(3), width, admits, |distance| distance);
    let lacks = admitted.lacks(3);
    (numbers(admitted), lacks)
}

fn numbers(admitted: Admitted) -> Vec<usize> {
    let nodes = admitted.nodes.into_iter().map(|(node, _)| node);
    nodes.collect()
}

#[test]
fn a_refused_node_leaves_its_place_to_the_next() {
    assert_eq!(of(8, 8, |node| node % 2 == 1), (vec![1, 3, 5], false));
}

#[test]
fn a_walk_that_reached_its_width_may_have_left_nodes_behind() {
    assert_eq!(of(8, 8, |node| node > 5), (vec![6, 7], true));
}

#[test]
fn a_walk_short_of_its_width_found_all_there_is() {
    assert_eq!(of(8, 9, |node| node > 5), (vec![6, 7], false));
}

/// Two nodes for three asked, none refused: the width is the caller's own choice.
#[test]
fn a_width_under_the_page_lacks_nothing() {
    assert_eq!(of(2, 2, |_| true), (vec![0, 1], false));
}

/// Nodes of these distances, scored `1 - distance`, node 1 refused.
fn past_tie(distances: &[f32], width: usize) -> (Vec<usize>, Option<f32>) {
    let found: Vec<_> = distances.iter().copied().enumerate().collect();
    let cut = Cut::PastTie(2);
    let admitted = Admitted::of(&found, cut, width, |node| node != 1, |far| 1.0 - far);
    let reached = admitted.reached;
    (numbers(admitted), reached)
}

/// The graph rounds a score: `1 - 1e-9` and `1 - 2e-9` are both 1.
#[test]
fn the_nodes_that_tie_the_last_one_are_kept_with_it() {
    let (kept, reached) = past_tie(&[0.0, 0.0, 1e-9, 2e-9, 0.5], 5);
    assert_eq!((kept, reached), (vec![0, 2, 3], Some(0.5)));
}

#[test]
fn a_walk_that_ends_inside_the_tie_says_so() {
    let (kept, reached) = past_tie(&[0.0, 0.0, 1e-9, 2e-9], 4);
    assert_eq!((kept, reached), (vec![0, 2, 3], Some(1.0)));
}

/// The last node kept is the last one found: it does not tie itself.
#[test]
fn a_walk_that_ends_on_the_last_node_kept_is_inside_no_tie() {
    let (kept, reached) = past_tie(&[0.0, 0.25, 0.5], 3);
    assert_eq!((kept, reached), (vec![0, 2], Some(0.75)));
}

#[test]
fn a_walk_that_ran_out_of_nodes_leaves_no_tie_open() {
    let (kept, reached) = past_tie(&[0.0, 0.0, 1e-9, 2e-9], 5);
    assert_eq!((kept, reached), (vec![0, 2, 3], None));
}

#[test]
fn a_cut_past_a_tie_needs_one_node_more_than_the_page() {
    assert_eq!((Cut::At(10).width(4), Cut::At(10).width(64)), (10, 64));
    assert_eq!(
        (Cut::PastTie(10).width(4), Cut::PastTie(10).width(64)),
        (11, 64)
    );
}

/// A page of none keeps none, tie or not.
#[test]
fn an_empty_page_keeps_nothing() {
    let mut best = vec![(0, 1.0), (1, 1.0)];
    Cut::PastTie(0).apply(&mut best);
    assert!(best.is_empty());
}
