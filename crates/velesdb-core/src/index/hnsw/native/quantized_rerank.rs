//! The last step of a search by codes: its candidates ranked by their vectors.

use super::admitted::{reached_beside, Cut, Sure};
use super::distance::DistanceEngine;
use super::layer::NodeId;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use super::quantized_traversal::DistNode;
use crate::distance::rank_scores;

/// What a search by codes found, ranked by the vectors.
pub(super) struct Ranked {
    /// What the cut keeps, with the scores of the metric.
    pub(super) best: Vec<(NodeId, f32)>,
    /// Whether none was left out as worse than all of `best`.
    pub(super) is_whole: bool,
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
        let mut round = cut.k().max(1);
        loop {
            let as_good = |next: &DistNode<C::Dist>| {
                let worst = best.last().filter(|_| best.len() >= cut.k());
                self.may_be_as_good(prepared, next.dist, worst.map(|&(_, score)| score))
            };
            // Taken from `found` before the vectors are locked.
            let nodes: Vec<_> = std::iter::from_fn(|| found.next_if(as_good))
                .take(round)
                .collect();
            if nodes.is_empty() {
                break;
            }
            self.score_into(&mut best, query, &nodes);
            self.inner.distance.metric().sort_results(&mut best);
            cut.apply(&mut best);
            round = round.saturating_mul(2);
        }
        let is_whole = found.peek().is_none();
        Ranked { best, is_whole }
    }

    /// The score of the last node `found` besides the last one kept, unless nodes were
    /// left out as worse than those kept.
    pub(super) fn reached(
        &self,
        query: &[f32],
        found: &[DistNode<C::Dist>],
        ranked: &Ranked,
    ) -> Option<f32> {
        let last = reached_beside(found, &ranked.best, |found| found.node);
        let last = last.filter(|_| ranked.is_whole)?;
        let mut scores = Vec::with_capacity(1);
        self.score_into(&mut scores, query, std::slice::from_ref(last));
        scores.pop().map(|(_, score)| score)
    }

    /// Whether a walk by the codes that ended at `last` may have left out a node better
    /// than one of `best` that must be `sure`: what is past its end is farther by the
    /// codes only.
    pub(super) fn may_miss(
        &self,
        prepared: &C::Prepared,
        last: C::Dist,
        best: &[(NodeId, f32)],
        sure: Sure,
    ) -> bool {
        let is_bounded = C::best_score(prepared, self.inner.distance.metric(), last).is_some();
        let may_hide = |best: &[(NodeId, f32)]| {
            self.may_be_as_good(prepared, last, best.last().map(|&(_, score)| score))
        };
        is_bounded && sure.among(best).is_some_and(may_hide)
    }

    /// Whether a node at `distance`, or one after it, may be as good as one of score
    /// `worst`. Any is when there is none.
    fn may_be_as_good(
        &self,
        prepared: &C::Prepared,
        distance: C::Dist,
        worst: Option<f32>,
    ) -> bool {
        let metric = self.inner.distance.metric();
        match (C::best_score(prepared, metric, distance), worst) {
            (Some(score), Some(worst)) => {
                rank_scores(score, worst, metric.higher_is_better()).is_le()
            }
            _ => true,
        }
    }

    /// Adds to `scores` those of `nodes` by their vectors.
    pub(super) fn score_into(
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
