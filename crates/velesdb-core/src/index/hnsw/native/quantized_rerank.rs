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
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// What `cut` keeps of `found` ranked by their vectors.
    ///
    /// `found` gives the best first by the codes. As many as the cut keeps are ranked,
    /// then twice as many at a time, until no one left can be as good as those there
    /// are ([`TraversalCodec::best_score`]).
    ///
    /// The query is given in the form of the stored vectors, and prepared.
    pub(super) fn ranked_by_vectors(
        &self,
        (query, prepared): (&[f32], &C::Prepared),
        found: impl Iterator<Item = DistNode<C::Dist>>,
        cut: Cut,
    ) -> Ranked {
        let mut found = found.peekable();
        let mut best = Vec::new();
        let mut reached = None;
        let mut round = cut.k().max(1);
        loop {
            let as_good =
                |next: &DistNode<C::Dist>| self.can_be_kept(prepared, next.dist, &best, cut);
            // Taken from `found` before the vectors are locked.
            let nodes: Vec<_> = std::iter::from_fn(|| found.next_if(as_good))
                .take(round)
                .collect();
            if nodes.is_empty() {
                break;
            }
            self.score_into(&mut best, query, &nodes);
            reached = best.last().map(|&(_, score)| score);
            self.inner.distance.metric().sort_results(&mut best);
            cut.apply(&mut best);
            round = round.saturating_mul(2);
        }
        let reached = reached.filter(|_| found.peek().is_none());
        Ranked { best, reached }
    }

    /// Whether a walk by the codes that ended at `last` may have left out a node better
    /// than one of `best`, which `cut` keeps: what is past its end is farther by the
    /// codes only.
    pub(super) fn may_miss(
        &self,
        prepared: &C::Prepared,
        last: C::Dist,
        best: &[(NodeId, f32)],
        cut: Cut,
    ) -> bool {
        let is_bounded = C::best_score(prepared, self.inner.distance.metric(), last).is_some();
        is_bounded && best.len() >= cut.k() && self.can_be_kept(prepared, last, best, cut)
    }

    /// Whether `cut` may keep a node at `distance`, or one after it, beside `best`.
    fn can_be_kept(
        &self,
        prepared: &C::Prepared,
        distance: C::Dist,
        best: &[(NodeId, f32)],
        cut: Cut,
    ) -> bool {
        let metric = self.inner.distance.metric();
        let worst = best.last().filter(|_| best.len() >= cut.k());
        match (C::best_score(prepared, metric, distance), worst) {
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
