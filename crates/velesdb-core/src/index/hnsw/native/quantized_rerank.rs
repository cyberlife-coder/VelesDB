//! The last step of a search by codes: its candidates ranked by their vectors.

use super::admitted::Cut;
use super::distance::DistanceEngine;
use super::layer::NodeId;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use super::quantized_traversal::DistNode;
use crate::distance::rank_scores;

/// What a search by codes found, ranked by the vectors.
pub(super) struct Ranked {
    /// What the cut keeps, with the scores of the metric.
    pub(super) best: Vec<(NodeId, f32)>,
    /// The score of the last node found, unless it was left out as worse than all of
    /// `best`.
    pub(super) reached: Option<f32>,
    /// Whether the nodes not found may be better than those kept: these are nearer to
    /// the query than the codes can measure, and the last found may be too.
    pub(super) is_in_doubt: bool,
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// What `cut` keeps of `found` ranked by their vectors.
    ///
    /// `found` gives the best first by the codes. The first `least` are ranked, then
    /// twice as many at a time, until no one left can be as good as those
    /// there are ([`TraversalCodec::best_score`]).
    ///
    /// The query is given in the form of the stored vectors, and prepared.
    pub(super) fn ranked_by_vectors(
        &self,
        (query, prepared): (&[f32], &C::Prepared),
        found: impl Iterator<Item = DistNode<C::Dist>>,
        cut: Cut,
        least: usize,
    ) -> Ranked {
        let mut found = found.peekable();
        let mut best = Vec::new();
        let mut reached = None;
        let mut farthest = None;
        let mut round = least.max(1);
        while let Some(next) = found.peek() {
            if !self.can_be_kept(prepared, next, &best, cut) {
                return Ranked {
                    best,
                    reached: None,
                    is_in_doubt: false,
                };
            }
            // Taken from `found` before the vectors are locked.
            let nodes: Vec<_> = found.by_ref().take(round).collect();
            self.score_into(&mut best, query, &nodes);
            reached = best.last().map(|&(_, score)| score);
            farthest = nodes.last().copied();
            self.inner.distance.metric().sort_results(&mut best);
            cut.apply(&mut best);
            round = round.saturating_mul(2);
        }
        let metric = self.inner.distance.metric();
        let is_measured = |&(_, worst): &(NodeId, f32)| C::measures(prepared, metric, worst);
        let is_in_doubt = !best.last().is_none_or(is_measured)
            && farthest.is_some_and(|node| self.can_be_kept(prepared, &node, &best, cut));
        Ranked {
            best,
            reached,
            is_in_doubt,
        }
    }

    /// Whether `cut` may keep `next`, or a node after it, beside `best`.
    fn can_be_kept(
        &self,
        prepared: &C::Prepared,
        next: &DistNode<C::Dist>,
        best: &[(NodeId, f32)],
        cut: Cut,
    ) -> bool {
        let metric = self.inner.distance.metric();
        let worst = best.last().filter(|_| best.len() >= cut.k());
        match (C::best_score(prepared, metric, next.dist), worst) {
            (Some(score), Some((_, worst))) => {
                rank_scores(score, *worst, metric.higher_is_better()).is_le()
            }
            _ => true,
        }
    }

    fn score_into(
        &self,
        scores: &mut Vec<(NodeId, f32)>,
        query: &[f32],
        nodes: &[DistNode<C::Dist>],
    ) {
        let vectors = self.inner.vectors.read();
        scores.extend(nodes.iter().filter_map(|found| {
            let distance = self
                .inner
                .compute_distance(query, vectors.as_ref()?.get(found.node)?);
            Some((found.node, self.inner.transform_score(distance)))
        }));
    }
}

#[cfg(test)]
#[path = "quantized_rerank_tests.rs"]
mod tests;
