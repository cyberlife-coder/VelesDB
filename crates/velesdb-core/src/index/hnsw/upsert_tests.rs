//! Tests for `walked_past_unmapped`: whether it walks again, and how wide.

use super::{walked_past_unmapped, width_past_unmapped, WIDEST_EF};
use crate::index::hnsw::native::admitted::{Admitted, Cut};
use std::cell::RefCell;

/// Nodes at or past this number map to no id.
const FIRST_UNMAPPED: usize = 1_000;

/// The nodes a search for `fetch` of them returns when a walk `ef` wide meets the
/// nodes of `order`, the nearest first, and the widths of its walks.
fn searched(
    order: &[usize],
    (fetch, needed): (usize, usize),
    ef: usize,
) -> (Vec<usize>, Vec<usize>) {
    let widths = RefCell::new(Vec::new());
    let walk = |ef: usize| {
        widths.borrow_mut().push(ef);
        let found: Vec<_> = order.iter().take(ef).map(|&node| (node, 0.0)).collect();
        let is_mapped = |node| node < FIRST_UNMAPPED;
        Admitted::of(&found, Cut::At(fetch), ef, is_mapped, |distance| distance)
    };
    let nodes = walked_past_unmapped(walk(ef), needed, ef, walk).nodes;
    let nodes = nodes.into_iter().map(|(node, _)| node).collect();
    (nodes, widths.into_inner())
}

/// `gone` nodes no id maps, then 200 that are mapped.
fn past(gone: usize) -> Vec<usize> {
    let gone = FIRST_UNMAPPED..FIRST_UNMAPPED + gone;
    gone.chain(0..200).collect()
}

/// The walk finds more nodes than the search returns: those no id maps cost nothing
/// while enough of the others are left.
#[test]
fn unmapped_nodes_take_no_second_walk_while_enough_are_left() {
    let ten: Vec<usize> = (0..10).collect();
    for gone in [0, 2, 54] {
        assert_eq!(searched(&past(gone), (10, 10), 64), (ten.clone(), vec![64]));
    }
}

#[test]
fn too_few_mapped_nodes_take_one_walk_twice_as_wide() {
    let ten: Vec<usize> = (0..10).collect();
    assert_eq!(searched(&past(55), (10, 10), 64), (ten, vec![64, 128]));
}

/// It walks again once: more unmapped nodes than twice the width are `vacuum`'s to
/// remove.
#[test]
fn it_walks_again_once() {
    assert_eq!(searched(&past(150), (10, 10), 64), (vec![], vec![64, 128]));
}

/// A walk that ran out of nodes is not run again: there are no more.
#[test]
fn an_exhausted_walk_is_not_widened() {
    let order = [FIRST_UNMAPPED, 0];
    assert_eq!(searched(&order, (5, 5), 64), (vec![0], vec![64]));
}

/// A search that keeps 10 of the 30 candidates it asks for is content with 25.
#[test]
fn candidates_beyond_what_the_search_needs_do_not_trigger_a_walk() {
    let (nodes, widths) = searched(&past(39), (30, 10), 64);
    assert_eq!((nodes.len(), widths), (25, vec![64]));
}

/// `ef` bounds what a walk returns: fewer nodes than asked, none of them refused,
/// say nothing of a delete.
#[test]
fn a_walk_narrower_than_the_page_is_not_widened_for_that() {
    assert_eq!(searched(&past(0), (10, 10), 4), (vec![0, 1, 2, 3], vec![4]));
}

#[test]
fn the_wider_walk_stops_at_the_widest() {
    assert_eq!(width_past_unmapped(64), 128);
    assert_eq!(width_past_unmapped(WIDEST_EF - 1), WIDEST_EF);
    assert_eq!(width_past_unmapped(WIDEST_EF + 1), WIDEST_EF + 1);
}
