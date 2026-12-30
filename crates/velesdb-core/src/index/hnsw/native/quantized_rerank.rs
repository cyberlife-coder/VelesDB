//! The last step of a search by codes: its candidates ranked by their vectors.

use super::distance::DistanceEngine;
use super::layer::NodeId;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use super::quantized_traversal::DistNode;
use crate::distance::rank_scores;
use std::cmp::Ordering;

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// The `k` best of `found` by their vectors, with their scores in the space of
    /// the metric.
    ///
    /// `found` is the best first by the codes. Its first `least` are ranked, then
    /// twice as many at a time, until no one left can be better than the `k` there
    /// are ([`TraversalCodec::best_score`]).
    ///
    /// `query` must be in the form of the stored vectors.
    pub(super) fn ranked_by_vectors(
        &self,
        query: &[f32],
        quantizer: &C::Quantizer,
        found: &[DistNode<C::Dist>],
        k: usize,
        least: usize,
    ) -> Vec<(NodeId, f32)> {
        let mut best = Vec::new();
        let mut ranked = 0;
        while ranked < found.len() {
            let upto = (2 * ranked).max(least).clamp(1, found.len());
            self.score_into(&mut best, query, &found[ranked..upto]);
            self.inner.distance.metric().sort_results(&mut best);
            best.truncate(k);
            ranked = upto;
            let is_last_better = |next| self.can_be_better(quantizer, next, &best, k);
            if !found.get(ranked).is_some_and(is_last_better) {
                break;
            }
        }
        best
    }

    /// Whether `next`, or a node after it, may be among the `k` best.
    fn can_be_better(
        &self,
        quantizer: &C::Quantizer,
        next: &DistNode<C::Dist>,
        best: &[(NodeId, f32)],
        k: usize,
    ) -> bool {
        let metric = self.inner.distance.metric();
        let worst = best.last().filter(|_| best.len() >= k);
        match (C::best_score(quantizer, metric, next.dist), worst) {
            (Some(score), Some((_, worst))) => {
                rank_scores(score, *worst, metric.higher_is_better()) == Ordering::Less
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
