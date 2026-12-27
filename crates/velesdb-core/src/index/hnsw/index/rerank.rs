//! HNSW two-stage reranking methods extracted from `search.rs`.
//!
//! Contains SIMD and GPU reranking, candidate resolution, and latency-aware
//! rerank adaptation for the `HnswIndex`.

use super::{HnswIndex, IndexRowScores, NativeSearch};
use crate::index::hnsw::params::SearchQuality;
use crate::scored_result::ScoredResult;
use std::time::Instant;

impl HnswIndex {
    /// Searches with SIMD-based re-ranking for improved precision.
    ///
    /// This method first retrieves `rerank_k` candidates using the HNSW index,
    /// then re-ranks them using our SIMD-optimized distance functions for
    /// exact distance computation, returning the top `k` results.
    ///
    /// It re-ranks whether or not the index enables its exact-distance
    /// features (`enable_vector_storage`): the graph always holds the
    /// vectors, and the flag only gates what the index runs on its own.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    pub fn search_with_rerank(
        &self,
        query: &[f32],
        k: usize,
        rerank_k: usize,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        // Issue #699 follow-up: align with HnswIndex::search_with_quality which
        // uses ef_search_for_scale. The Accurate quality profile expects a
        // scaled ef on >10K datasets; without scaling here, the rerank pool was
        // smaller than what an explicit `search_with_quality(Accurate)` call
        // would produce.
        let ef_search = SearchQuality::Accurate.ef_search_for_scale(rerank_k, self.len());
        let adaptive_rerank_k = self
            .oversampled_pool(SearchQuality::Accurate, k, ef_search)
            .unwrap_or(rerank_k.min(self.len().max(k)));
        self.search_with_rerank_with_ef(query, k, adaptive_rerank_k, ef_search)
    }

    /// Searches with SIMD-based re-ranking using an explicit `ef_search` value.
    ///
    /// Lower-level variant of [`Self::search_with_rerank`] that accepts a pre-computed
    /// `ef_search` and `rerank_k` directly.
    pub(crate) fn search_with_rerank_with_ef(
        &self,
        query: &[f32],
        k: usize,
        rerank_k: usize,
        ef_search: usize,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.search_with_rerank_with_ef_needing(query, k, rerank_k, ef_search, k)
    }

    /// [`Self::search_with_rerank_with_ef`] whose candidate walk runs again
    /// past unmapped nodes only when they leave fewer than `needed`
    /// candidates, not fewer than `rerank_k`.
    pub(crate) fn search_with_rerank_with_ef_needing(
        &self,
        query: &[f32],
        k: usize,
        rerank_k: usize,
        ef_search: usize,
        needed: usize,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;
        let candidates = self.search_hnsw_only_needing(query, rerank_k, needed, ef_search);
        let device = self.rescores_on_device(candidates.len());
        Ok(self.rerank_sort_and_truncate(query, &candidates, k, device))
    }

    /// Searches with SIMD-based re-ranking using a custom quality for initial search.
    ///
    /// Like [`Self::search_with_rerank`], it re-ranks whether or not
    /// `enable_vector_storage` is set. Under `Perfect` the candidates come
    /// from the exhaustive scan, which reads every row.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    pub fn search_with_rerank_quality(
        &self,
        query: &[f32],
        k: usize,
        rerank_k: usize,
        initial_quality: SearchQuality,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;

        // `Perfect` stays exhaustive: its scan scores every stored vector.
        let mut candidates =
            self.search_with_quality_needing(query, rerank_k, k, initial_quality)?;
        // Each candidate is scored on its stored vector once. The search
        // says who scored its rows: only the graph's scores are
        // left to replace. Rows it scored on their stored vectors already
        // come best first by that score.
        let scorer = self.row_scores(NativeSearch::Automatic, initial_quality, rerank_k);
        if scorer != IndexRowScores::Graph {
            candidates.truncate(k);
            return Ok(candidates);
        }
        let device = self.rescores_on_device(candidates.len());
        Ok(self.rerank_sort_and_truncate(query, &candidates, k, device))
    }

    /// Rescores `candidates` on `device` or the host, sorts, truncates, and
    /// updates the latency EMA.
    ///
    /// The batch path in `batch.rs` uses `rerank_sort_and_truncate_timed`
    /// directly for aggregated EMA updates.
    pub(super) fn rerank_sort_and_truncate(
        &self,
        query: &[f32],
        candidates: &[ScoredResult],
        k: usize,
        device: bool,
    ) -> Vec<ScoredResult> {
        let (results, elapsed) = self.rerank_sort_and_truncate_timed(query, candidates, k, device);
        if elapsed > 0 {
            self.update_rerank_latency_ema(elapsed);
        }
        results
    }

    /// Reranks, sorts, and truncates without updating the EMA.
    ///
    /// Returns `(results, elapsed_us)` so the caller can aggregate latencies
    /// from a parallel batch and update the EMA once (avoiding lost samples).
    pub(super) fn rerank_sort_and_truncate_timed(
        &self,
        query: &[f32],
        candidates: &[ScoredResult],
        k: usize,
        device: bool,
    ) -> (Vec<ScoredResult>, u64) {
        if candidates.is_empty() {
            return (Vec::new(), 0);
        }

        let rerank_start = Instant::now();

        let mut reranked = self.rerank_candidates(query, candidates, device);

        self.metric.sort_scored_results(&mut reranked);
        reranked.truncate(k);

        let elapsed_micros = rerank_start.elapsed().as_micros();
        let elapsed = u64::try_from(elapsed_micros).unwrap_or(u64::MAX);
        (reranked, elapsed)
    }

    /// Rescores `candidates` on their stored vectors, on the device when
    /// `device` says so — never for a search restricted to a bitmap, else
    /// the decision [`Self::rescores_on_device`] made for
    /// the pool, passed down; none is made here. Falls back to SIMD when
    /// there is no device, the metric has no device scorer, or the device
    /// fails. Both return the mapped rows in input order.
    pub(super) fn rerank_candidates(
        &self,
        query: &[f32],
        candidates: &[ScoredResult],
        device: bool,
    ) -> Vec<ScoredResult> {
        #[cfg(test)]
        record_rescoring(device, candidates.len());
        #[cfg(feature = "gpu")]
        if device {
            if let Some(results) = self.rerank_candidates_gpu(query, candidates) {
                return results;
            }
        }
        #[cfg(not(feature = "gpu"))]
        let _ = device;
        self.rerank_candidates_simd(query, candidates)
    }

    /// Rescores `rows` on their stored vectors, on the device when
    /// [`Self::rescores_on_device`] says so for this pool: the rescoring of
    /// a pool no search decided before it (a PQ candidate pool). Every
    /// rescoring of rows on their stored vectors goes through
    /// [`Self::rerank_candidates`], so the one device decision and the
    /// record of each rescoring cover them all. Mapped rows, in input order.
    pub(crate) fn rescore(&self, query: &[f32], rows: &[ScoredResult]) -> Vec<ScoredResult> {
        self.rerank_candidates(query, rows, self.rescores_on_device(rows.len()))
    }

    /// Resolves candidate external IDs to internal indices.
    ///
    /// Shared by both SIMD and GPU reranking paths to eliminate duplication.
    fn resolve_candidate_indices(&self, candidates: &[ScoredResult]) -> Vec<(u64, usize)> {
        candidates
            .iter()
            .filter_map(|sr| {
                let idx = self.mappings.get_idx(sr.id)?;
                Some((sr.id, idx))
            })
            .collect()
    }

    /// Clamps a GPU-computed score to the mathematical range of the metric.
    ///
    /// GPU shaders use f32 with different reduction trees than CPU SIMD, so
    /// floating-point rounding can push bounded metrics (Cosine, Jaccard)
    /// slightly outside their theoretical range. Clamping guarantees
    /// downstream assertions and comparisons are never violated.
    ///
    /// Which metrics are bounded, and to what, is
    /// [`DistanceMetric::score_range`]'s to say — this path needs a clamp for
    /// its own reason (GPU rounding) but must not carry a second copy of the
    /// range table, or the two drift and the same document scores differently
    /// depending on which engine ranked it. The wildcard arm the local table
    /// needed is gone with it: `score_range` matches every variant, so adding
    /// a metric fails to compile there instead of silently landing in `_`.
    ///
    /// [`DistanceMetric::score_range`]: crate::distance::DistanceMetric::score_range
    #[cfg(feature = "gpu")]
    #[inline]
    pub(crate) fn clamp_score_for_metric(&self, score: f32) -> f32 {
        self.metric.clamp_score(score)
    }

    /// Re-ranks candidates using GPU batch distance computation.
    ///
    /// Snapshots candidate vectors under a brief read lock, then releases
    /// the lock before the GPU round-trip (buffer upload + compute + poll +
    /// readback = 5-50 ms). This prevents writer starvation during GPU dispatch.
    ///
    /// Returns `None` if GPU is unavailable, the metric has no GPU shader,
    /// or a GPU error occurs. The caller falls back to SIMD in that case.
    #[cfg(feature = "gpu")]
    pub(crate) fn rerank_candidates_gpu(
        &self,
        query: &[f32],
        candidates: &[ScoredResult],
    ) -> Option<Vec<ScoredResult>> {
        use crate::gpu::GpuAccelerator;

        let gpu = GpuAccelerator::global()?;

        // Snapshot vectors under a brief read lock, then release before GPU dispatch
        let (entries, flat_vectors) = {
            let inner = self.inner.read();
            inner.with_contiguous_vectors(|vectors| {
                let entries = self.resolve_candidate_indices(candidates);
                if entries.is_empty() {
                    return None;
                }
                let indices: Vec<usize> = entries.iter().map(|&(_, idx)| idx).collect();
                let flat = vectors.gather_flat(&indices);
                // Early validation: gather_flat may skip invalidated indices,
                // producing fewer elements. Detect before paying GPU round-trip.
                let expected_len = indices.len() * self.dimension;
                if flat.len() != expected_len {
                    return None;
                }
                Some((entries, flat))
            })
        }?;

        // Lock released -- GPU dispatch is lock-free
        let scores = gpu
            .batch_distance_for_metric(self.metric, &flat_vectors, query, self.dimension)?
            .ok()?;

        // Guard: GPU must return exactly one score per entry. If mismatched
        // (e.g., shader error or buffer desync), fall back to SIMD.
        if scores.len() != entries.len() {
            return None;
        }

        let reranked = entries
            .iter()
            .zip(scores.iter())
            .map(|(&(id, _), &score)| ScoredResult::new(id, self.clamp_score_for_metric(score)))
            .collect();

        Some(reranked)
    }

    /// Re-ranks candidates using SIMD-optimized exact distance computation.
    ///
    /// Reads vector slices directly from `ContiguousVectors` (64-byte
    /// aligned, cache-friendly) — the single vector store since PERF1.
    pub(crate) fn rerank_candidates_simd(
        &self,
        query: &[f32],
        candidates: &[ScoredResult],
    ) -> Vec<ScoredResult> {
        let inner = self.inner.read();

        inner.with_contiguous_vectors(|vectors| {
            let candidate_indices = self.resolve_candidate_indices(candidates);

            let prefetch_distance = crate::simd_native::calculate_prefetch_distance(self.dimension);
            let mut reranked: Vec<ScoredResult> = Vec::with_capacity(candidate_indices.len());

            for (i, &(id, idx)) in candidate_indices.iter().enumerate() {
                // Prefetch upcoming vectors from contiguous storage
                if i + prefetch_distance < candidate_indices.len() {
                    vectors.prefetch(candidate_indices[i + prefetch_distance].1);
                }

                // Zero-copy: get &[f32] slice directly from ContiguousVectors
                if let Some(vec) = vectors.get(idx) {
                    let exact_dist = self.compute_distance(query, vec);
                    reranked.push(ScoredResult::new(id, exact_dist));
                }
            }

            reranked
        })
    }
}

#[cfg(test)]
thread_local! {
    static RESCORINGS: std::cell::RefCell<Vec<(bool, usize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_rescoring(device: bool, rows: usize) {
    RESCORINGS.with(|calls| calls.borrow_mut().push((device, rows)));
}

/// The rescorings of a candidate list run on this thread since the last
/// call, oldest first: the device each ran on and the rows it scored.
#[cfg(test)]
pub(crate) fn take_rescorings() -> Vec<(bool, usize)> {
    RESCORINGS.with(std::cell::RefCell::take)
}

#[cfg(test)]
#[path = "rescoring_device_tests.rs"]
mod device_tests;

#[cfg(all(test, feature = "gpu"))]
#[path = "rerank_tests.rs"]
mod tests;
