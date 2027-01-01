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
//! Under `DotProduct`, near says two things, and a list gives each a part of its
//! slots. Three quarters go to the rows nearest in space
//! ([`DistanceEngine::apart`]), by the rule above: they lead from one group to
//! the next, and between the rows of a group. The last quarter goes to the rows
//! of best inner product, the long rows a query wants, but for copies of a row
//! the list holds.

use super::super::distance::DistanceEngine;
use super::super::layer::{Layer, Links, NodeId};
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

/// A node a list may link to.
#[derive(Clone, Copy)]
struct Candidate {
    node: NodeId,
    /// Its distance to the list's owner.
    to_owner: f32,
    /// Whether it is one of those the list chose together ([`Links::agreed`]).
    agreed: bool,
}

/// The nodes a list keeps, with their rows.
type Kept<'a> = Vec<(Candidate, &'a [f32])>;

impl<D: DistanceEngine> NativeHnsw<D> {
    /// The links of a new node holding `owner` among `candidates`, given
    /// with their distance to it, nearest first: at most `max_neighbors`.
    pub(crate) fn select_neighbors(
        &self,
        owner: &[f32],
        candidates: &[(NodeId, f32)],
        max_neighbors: usize,
    ) -> Links {
        let new = |&(node, to_owner)| Candidate {
            node,
            to_owner,
            agreed: false,
        };
        let candidates: Vec<Candidate> = candidates.iter().map(new).collect();
        self.with_vectors_read(|vectors| {
            self.choose_links(owner, &candidates, max_neighbors, vectors)
        })
    }

    /// The links of `owner` among `candidates`, nearest first: at most `max`.
    fn choose_links(
        &self,
        owner: &[f32],
        candidates: &[Candidate],
        max: usize,
        vectors: &ContiguousVectors,
    ) -> Links {
        let mut kept = Kept::with_capacity(max.min(candidates.len()));
        let agreed = if self.distance.metric() == DistanceMetric::DotProduct {
            self.keep_by_inner_product(&mut kept, owner, candidates, max, vectors)
        } else {
            self.keep(&mut kept, candidates, max, vectors);
            kept.len()
        };
        Links {
            nodes: kept.into_iter().map(|(kept, _)| kept.node).collect(),
            agreed,
        }
    }

    /// Adds to `kept`, up to `max`, those of `candidates` that no node kept
    /// before them stands for ([`stands_for`]).
    fn keep<'a>(
        &self,
        kept: &mut Kept<'a>,
        candidates: &[Candidate],
        max: usize,
        vectors: &'a ContiguousVectors,
    ) {
        for &candidate in candidates {
            if kept.len() >= max {
                break;
            }
            if let Some(vector) = vectors.get(candidate.node) {
                if !self.is_stood_for(candidate, vector, kept) {
                    kept.push((candidate, vector));
                }
            }
        }
    }

    /// The choice under `DotProduct`: three quarters of `max` by nearness in
    /// space, the rest by inner product, the order `candidates` come in. Returns
    /// how many the first part kept, those chosen by [`stands_for`].
    fn keep_by_inner_product<'a>(
        &self,
        kept: &mut Kept<'a>,
        owner: &[f32],
        candidates: &[Candidate],
        max: usize,
        vectors: &'a ContiguousVectors,
    ) -> usize {
        let apart = |&candidate: &Candidate| {
            let to_owner = self.distance.apart(vectors.get(candidate.node)?, owner);
            Some(Candidate {
                to_owner,
                ..candidate
            })
        };
        let mut nearest: Vec<Candidate> = candidates.iter().filter_map(apart).collect();
        nearest.sort_by(|a, b| a.to_owner.total_cmp(&b.to_owner));
        let in_space = max * 3 / 4;
        self.keep(kept, &nearest, in_space, vectors);

        let agreed = kept.len();
        let max = agreed + max - in_space;
        for &candidate in candidates {
            if kept.len() >= max {
                break;
            }
            if let Some(vector) = vectors.get(candidate.node) {
                let mut others = kept.iter();
                if others.all(|&(at, other)| at.node != candidate.node && other != vector) {
                    kept.push((candidate, vector));
                }
            }
        }
        agreed
    }

    /// Whether one of `kept` stands for `candidate`, whose row is `vector`. Two
    /// nodes the list chose together do not, and are not compared again. The
    /// equality is for the copy a unit norm rounds away from itself.
    fn is_stood_for(&self, candidate: Candidate, vector: &[f32], kept: &Kept<'_>) -> bool {
        kept.iter().any(|&(at, other)| {
            let chosen_together = at.agreed && candidate.agreed;
            !chosen_together
                && (vector == other
                    || stands_for(
                        self.alpha,
                        candidate.to_owner,
                        self.distance.apart(vector, other),
                    ))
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
        selected: &Links,
        layer: usize,
        max_conn: usize,
    ) {
        self.with_vectors_and_layers_read(|vectors, layers| {
            // Forward: set the new node's neighbor list
            layers[layer].set_links(new_node, selected.clone());

            // Backward: connect each neighbor back to the new node
            for &neighbor in &selected.nodes {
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
        layers[layer].update_links(neighbor, |list, agreed| {
            if list.contains(&new_node) {
                return ((), false);
            }
            if list.len() < max_conn {
                list.push(new_node);
                return ((), true);
            }
            let known = (list.as_slice(), *agreed);
            let chosen =
                self.choose_again(neighbor, known, new_node, max_conn, vectors, is_anchored);
            let Some(chosen) = chosen else {
                return ((), false);
            };
            *list = chosen.nodes;
            *agreed = chosen.agreed;
            ((), true)
        });
    }

    /// The links of `owner`, whose list is full, once `new_node` is among the
    /// candidates, or `None` when the rule leaves `new_node` out. The first
    /// `agreed` entries of `list` were chosen together.
    ///
    /// Costs a distance to the owner for each entry, and one for each pair but
    /// those chosen together: with one entry added since the last choice, a
    /// number of the order of the list's length, not of its square.
    fn choose_again(
        &self,
        owner: NodeId,
        (list, agreed): (&[NodeId], usize),
        new_node: NodeId,
        max_conn: usize,
        vectors: &ContiguousVectors,
        is_anchored: impl Fn(NodeId) -> bool,
    ) -> Option<Links> {
        let owner_vector = vectors.get(owner)?;
        let entries = list.iter().chain([&new_node]).enumerate();
        let mut anchored = Vec::new();
        let mut candidates = Vec::with_capacity(list.len() + 1);
        for (at, &node) in entries {
            if node != new_node && is_anchored(node) {
                anchored.push(node);
            } else if let Some(vector) = vectors.get(node) {
                candidates.push(Candidate {
                    node,
                    to_owner: self.distance.distance(owner_vector, vector),
                    agreed: at < agreed,
                });
            }
        }
        candidates.sort_by(|a, b| a.to_owner.total_cmp(&b.to_owner));
        let room = max_conn.saturating_sub(anchored.len());
        let mut chosen = self.choose_links(owner_vector, &candidates, room, vectors);
        chosen.nodes.contains(&new_node).then(|| {
            chosen.nodes.extend(anchored);
            chosen
        })
    }
}

#[cfg(test)]
#[path = "neighbors_tests.rs"]
mod neighbors_tests;
