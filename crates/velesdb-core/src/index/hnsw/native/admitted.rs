//! The nodes of a graph walk that a search may return.
//!
//! A walk goes through every node: one a delete left behind, or one a filter
//! refuses, still leads to the others. Which nodes come out is settled here, before
//! any is counted among the best or ranked by its vector.

use super::layer::NodeId;
use crate::distance::rank_scores;

/// Where a search cuts what a walk found, the best first.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Cut {
    /// After so many nodes.
    At(usize),
    /// After so many nodes and those that tie the last of them: for a caller that
    /// tells them apart by a finer score.
    PastTie(usize),
}

impl Cut {
    /// The nodes asked for, ties aside.
    pub(crate) const fn k(self) -> usize {
        match self {
            Self::At(k) | Self::PastTie(k) => k,
        }
    }

    /// How many nodes a walk `ef` wide must find: past a tie, one more than `k` at
    /// least, or nothing would tell that the cut falls inside one.
    pub(crate) fn width(self, ef: usize) -> usize {
        match self {
            Self::At(k) => ef.max(k),
            Self::PastTie(k) => ef.max(k.saturating_add(1)),
        }
    }

    /// Whether the node after `kept`, of this `score`, is kept too.
    fn keeps(self, kept: &[(NodeId, f32)], score: f32) -> bool {
        let ties = |&(_, last): &(NodeId, f32)| rank_scores(score, last, true).is_eq();
        kept.len() < self.k() || (matches!(self, Self::PastTie(_)) && kept.last().is_some_and(ties))
    }

    /// Drops the nodes of `best` past the cut.
    pub(super) fn apply(self, best: &mut Vec<(NodeId, f32)>) {
        let kept = (0..best.len()).find(|&rank| !self.keeps(&best[..rank], best[rank].1));
        best.truncate(kept.unwrap_or(best.len()));
    }
}

/// The best nodes a walk found among those a search may return.
pub(crate) struct Admitted {
    /// The nodes and their scores in the space of the metric, the best first.
    pub(crate) nodes: Vec<(NodeId, f32)>,
    /// The score of the last node the walk reached, `None` when a wider one would find
    /// no other. When it is that of the last node kept, others may tie it.
    pub(crate) reached: Option<f32>,
    /// Whether nodes are missing that a wider walk may find: this one found as many
    /// as its width allows, and some of them were refused.
    is_cut_short: bool,
}

impl Admitted {
    /// What `cut` keeps of the nodes of `found` that `admits` lets through. `found` is
    /// what a walk that could find `width` nodes returned, the best first, with the
    /// distances that `score` turns into scores.
    pub(crate) fn of(
        found: &[(NodeId, f32)],
        cut: Cut,
        width: usize,
        admits: impl Fn(NodeId) -> bool,
        score: impl Fn(f32) -> f32,
    ) -> Self {
        let mut nodes = Vec::with_capacity(cut.k().min(found.len()));
        for &(node, distance) in found.iter().filter(|(node, _)| admits(*node)) {
            let score = score(distance);
            if !cut.keeps(&nodes, score) {
                break;
            }
            nodes.push((node, score));
        }
        let reached = found.last().map(|&(_, distance)| score(distance));
        Self::settled(nodes, reached, cut, (found.len(), width))
    }

    /// `nodes` are all that `cut` keeps of the `walked` nodes a walk reached, the last
    /// of which has the score `reached`.
    pub(super) fn settled(
        nodes: Vec<(NodeId, f32)>,
        reached: Option<f32>,
        cut: Cut,
        (walked, width): (usize, usize),
    ) -> Self {
        let is_full = walked >= width;
        let is_cut_short = is_full && nodes.len() < cut.k() && nodes.len() < walked;
        Self {
            nodes,
            reached: reached.filter(|_| is_full),
            is_cut_short,
        }
    }

    /// Whether a wider walk is worth running for a search that needs `needed` nodes.
    pub(crate) fn lacks(&self, needed: usize) -> bool {
        self.is_cut_short && self.nodes.len() < needed
    }
}

#[cfg(test)]
#[path = "admitted_tests.rs"]
mod tests;
