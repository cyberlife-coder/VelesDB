//! Which nodes a node links to.
//!
//! One rule decides it, for the links a new node takes and for those a full
//! list keeps when a new node links back: nearest first, a candidate is kept
//! unless a node kept before it stands for it ([`stands_for`]). A walk reaches
//! the candidates left out through that node.
//!
//! The slots the rule leaves empty stay empty. Filled with the next nearest,
//! a list has no room for the node of a far group that links back to it, and
//! the group is out of reach of the walk, though stored and linked.
//!
//! Under `DotProduct`, whether a row stands for another is asked of their
//! Euclidean distance ([`DistanceEngine::apart`]), and the best candidates left
//! out fill the empty slots. The rows a query wants are the longest that point
//! its way, and nearness to a node kept does not lead to them.

use super::super::distance::DistanceEngine;
use super::super::layer::{Layer, NodeId};
use super::NativeHnsw;
use crate::distance::DistanceMetric;
use crate::perf_optimizations::ContiguousVectors;

/// Whether a node kept, at `to_kept` of a candidate, stands for it in the list
/// of an owner at `to_owner` of it. A copy of the candidate always does.
///
/// `alpha` is that of `RobustPrune` (Subramanya et al., 2019): at 1 the rule
/// is HNSW's (Malkov and Yashunin, 2016, algorithm 4), and the larger it is,
/// the more candidates are kept.
fn stands_for(alpha: f32, to_owner: f32, to_kept: f32) -> bool {
    let kept_apart = to_kept > 0.0 && to_owner <= alpha * to_kept;
    !kept_apart
}

/// Adds to `links` the first `candidates` it does not hold, up to `max`.
fn fill(links: &mut Vec<NodeId>, candidates: &[(NodeId, f32)], max: usize) {
    for &(candidate, _) in candidates {
        if links.len() >= max {
            break;
        }
        if !links.contains(&candidate) {
            links.push(candidate);
        }
    }
}

impl<D: DistanceEngine> NativeHnsw<D> {
    /// The nodes a new node holding `owner` links to among `candidates`, given
    /// with their distance to it, nearest first: at most `max_neighbors`.
    pub(crate) fn select_neighbors(
        &self,
        owner: &[f32],
        candidates: &[(NodeId, f32)],
        max_neighbors: usize,
    ) -> Vec<NodeId> {
        self.with_vectors_read(|vectors| {
            self.choose_links(owner, candidates, max_neighbors, vectors)
        })
    }

    /// The first `max` of `candidates`, nearest first, that no candidate kept
    /// before them stands for ([`stands_for`]).
    fn choose_links(
        &self,
        owner: &[f32],
        candidates: &[(NodeId, f32)],
        max: usize,
        vectors: &ContiguousVectors,
    ) -> Vec<NodeId> {
        let by_inner_product = self.distance.metric() == DistanceMetric::DotProduct;
        let mut kept: Vec<(NodeId, &[f32])> = Vec::with_capacity(max.min(candidates.len()));
        for &(candidate, distance) in candidates {
            if kept.len() >= max {
                break;
            }
            let Some(vector) = vectors.get(candidate) else {
                continue;
            };
            let to_owner = if by_inner_product {
                self.distance.apart(vector, owner)
            } else {
                distance
            };
            if !self.is_stood_for(vector, to_owner, &kept) {
                kept.push((candidate, vector));
            }
        }
        let mut links = kept.into_iter().map(|(node, _)| node).collect();
        if by_inner_product {
            fill(&mut links, candidates, max);
        }
        links
    }

    /// Whether one of `kept` stands for `candidate`, at `to_owner` of the
    /// list's owner. The equality is for the copy a unit norm rounds away
    /// from itself.
    fn is_stood_for(&self, candidate: &[f32], to_owner: f32, kept: &[(NodeId, &[f32])]) -> bool {
        kept.iter().any(|&(_, other)| {
            candidate == other
                || stands_for(self.alpha, to_owner, self.distance.apart(candidate, other))
        })
    }

    /// Batch-connects a new node to all its selected neighbors in a single lock scope.
    ///
    /// Acquires vectors + layers read locks ONCE, sets forward neighbors for the
    /// new node, then connects back each neighbor (with pruning if needed).
    /// This reduces lock acquisitions from ~2-4 per neighbor to 1 total.
    ///
    /// # Lock Ordering
    ///
    /// Respects `vectors (10) → layers (20) → neighbors (30)`.
    #[inline]
    pub(in crate::index::hnsw::native::graph) fn connect_neighbors_batch(
        &self,
        new_node: NodeId,
        selected: &[NodeId],
        layer: usize,
        max_conn: usize,
    ) {
        self.with_vectors_and_layers_read(|vectors, layers| {
            // Forward: set the new node's neighbor list
            layers[layer].set_neighbors(new_node, selected.to_vec());

            // Backward: connect each neighbor back to the new node
            for &neighbor in selected {
                self.connect_back_with_pruning(
                    new_node, neighbor, layer, max_conn, vectors, layers,
                );
            }
        });
    }

    /// Links `neighbor` back to `new_node`. A list with `max_conn` entries
    /// makes the choice again, `new_node` among them, by the rule that chose
    /// it ([`Self::choose_links`]).
    ///
    /// The entries anchored to `neighbor` are kept whatever the rule says:
    /// each may be the last in-edge of its node (#2259).
    ///
    /// The write reports whether it changed the list: an edge already
    /// present, or a choice without `new_node`, leaves it as it was and
    /// stamps nothing.
    fn connect_back_with_pruning(
        &self,
        new_node: NodeId,
        neighbor: NodeId,
        layer: usize,
        max_conn: usize,
        vectors: &ContiguousVectors,
        layers: &[Layer],
    ) {
        let base = (layer == 0).then(|| &layers[0]);
        let is_anchored = |n: NodeId| base.is_some_and(|b| b.anchor_of(n) == Some(neighbor));
        layers[layer].update_neighbors(neighbor, |list| {
            if list.contains(&new_node) {
                return false;
            }
            if list.len() < max_conn {
                list.push(new_node);
                return true;
            }
            let chosen =
                self.choose_again(neighbor, list, new_node, max_conn, vectors, is_anchored);
            if let Some(chosen) = chosen {
                *list = chosen;
                return true;
            }
            false
        });
    }

    /// The entries `owner`'s full `list` holds once `new_node` is among the
    /// candidates, or `None` when the rule leaves `new_node` out.
    fn choose_again(
        &self,
        owner: NodeId,
        list: &[NodeId],
        new_node: NodeId,
        max_conn: usize,
        vectors: &ContiguousVectors,
        is_anchored: impl Fn(NodeId) -> bool,
    ) -> Option<Vec<NodeId>> {
        let owner_vector = vectors.get(owner)?;
        let (mut chosen, free): (Vec<NodeId>, Vec<NodeId>) =
            list.iter().copied().partition(|&n| is_anchored(n));
        let to_owner = |n: NodeId| {
            let vector = vectors.get(n)?;
            Some((n, self.distance.distance(owner_vector, vector)))
        };
        let mut candidates: Vec<(NodeId, f32)> = free
            .into_iter()
            .chain([new_node])
            .filter_map(to_owner)
            .collect();
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        let room = max_conn.saturating_sub(chosen.len());
        let kept = self.choose_links(owner_vector, &candidates, room, vectors);
        kept.contains(&new_node).then(|| {
            chosen.extend(kept);
            chosen
        })
    }
}

#[cfg(test)]
#[path = "neighbors_tests.rs"]
mod neighbors_tests;
