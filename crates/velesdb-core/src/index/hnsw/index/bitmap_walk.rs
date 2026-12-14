//! The graph walk restricted to a bitmap of admitted ids.

use super::{HnswIndex, IndexRowScores, NativeSearch};
use crate::index::hnsw::params::SearchQuality;
use crate::scored_result::ScoredResult;

impl HnswIndex {
    /// Performs HNSW search with a pre-filter bitmap.
    ///
    /// Over-fetches candidates from the HNSW graph (using `ef_search` as the
    /// candidate pool size), then retains only results whose external ID is
    /// present in `allowed_ids`. This avoids the expensive payload-level
    /// post-filter for points that cannot match.
    ///
    /// Graph connectivity is preserved: the HNSW traversal explores all
    /// nodes for navigation, but only bitmap-matching nodes appear in the
    /// output. This maintains recall quality.
    pub(crate) fn search_hnsw_only_filtered(
        &self,
        query: &[f32],
        candidates_k: usize,
        ef_search: usize,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> Vec<ScoredResult> {
        let inner = self.inner.read();
        // GPU-aware entry point (falls back to CPU for < 500K vectors, RaBitQ,
        // or GPU errors). See `search_hnsw_only` for rationale.
        let neighbours = inner.search_auto(query, candidates_k, ef_search);

        let mut results: Vec<ScoredResult> = Vec::new();
        for &(node_id, raw_dist) in &neighbours {
            if let Some(id) = self.mappings.get_id(node_id) {
                // Bitmap uses u32 keys. IDs in the bitmap must match.
                // IDs > u32::MAX cannot be represented in the bitmap, so they
                // are passed through unconditionally to the post-filter.
                let in_bitmap = u32::try_from(id).is_ok_and(|id32| allowed_ids.contains(id32));
                let exceeds_bitmap_range = u32::try_from(id).is_err();
                if in_bitmap || exceeds_bitmap_range {
                    let score = inner.transform_score(raw_dist);
                    results.push(ScoredResult::new(id, score));
                }
            }
        }
        drop(inner);
        results
    }

    /// The `k` nearest rows of `allowed_ids`: an exact scan of the bitmap
    /// when the search reads every row, else the bitmap walk, its rows
    /// scored as [`Self::row_scores`] says a bitmap walk scores them.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if query dimension is wrong.
    pub(crate) fn search_bitmap(
        &self,
        query: &[f32],
        k: usize,
        quality: SearchQuality,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;
        // Special-quality modes must not be flattened into a single ef pass
        // (#2268): Perfect and small collections get the filtered exact scan,
        // Adaptive and AutoTune get the two-phase escalation — filtered, so
        // an escalated phase still respects `allowed_ids`.
        if self.scans_bitmap_rows(quality) {
            return self.full_scan_with_bitmap(query, k, allowed_ids);
        }
        let mut rows = self.bitmap_walk(query, k, quality, allowed_ids);
        if self.row_scores(NativeSearch::Bitmap, quality, rows.len()) != IndexRowScores::Graph {
            rows = self.rerank_candidates_simd(query, &rows);
            for row in &mut rows {
                row.score = self.metric.clamp_score(row.score);
            }
        }
        self.metric.top_k_scored_results(&mut rows, k);
        Ok(rows)
    }

    /// Every admitted candidate the bitmap walk for `k` rows reads,
    /// graph-scored, in no defined order.
    fn bitmap_walk(
        &self,
        query: &[f32],
        k: usize,
        quality: SearchQuality,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> Vec<ScoredResult> {
        let (ef_search, max_ef) = self.bitmap_ef_range(quality, k);
        // Over-fetch to compensate for bitmap filtering
        let candidates_k = k.saturating_mul(4).max(ef_search);

        let mut results =
            self.search_hnsw_only_filtered(query, candidates_k, ef_search, allowed_ids);

        // Adaptive/AutoTune phase 2: a scattered spread marks the query as
        // hard, so ef widens the same way the unfiltered path escalates —
        // filtered, because the bitmap contract must survive escalation.
        if let Some(ef) = self.escalated_bitmap_ef(ef_search, max_ef, &results) {
            let escalated_k = candidates_k.saturating_mul(2).min(10_000);
            results = self.search_hnsw_only_filtered(query, escalated_k, ef, allowed_ids);
        }

        // Adaptive retry: if too few results survived the bitmap filter,
        // double the candidate pool AND the ef budget, then retry once.
        // `ef_search` bounds the graph's result heap, so it is the knob that
        // actually deepens exploration: `candidates_k` beyond `ef` only
        // raises a truncation limit the heap never reaches. (A retry at the
        // same ef re-runs the identical traversal and returns the same
        // candidate set — the pre-fix behavior, which made this retry pure
        // cost.)
        if results.len() < k && candidates_k < 10_000 {
            let retry_k = (candidates_k.saturating_mul(2)).min(10_000);
            let retry_ef = (ef_search.saturating_mul(2)).min(10_000);
            let retry_results =
                self.search_hnsw_only_filtered(query, retry_k, retry_ef, allowed_ids);
            // Merge retry results, deduplicating by ID
            let existing_ids: rustc_hash::FxHashSet<u64> = results.iter().map(|r| r.id).collect();
            for r in retry_results {
                if !existing_ids.contains(&r.id) {
                    results.push(r);
                }
            }
        }
        results
    }

    fn bitmap_ef_range(&self, quality: SearchQuality, k: usize) -> (usize, usize) {
        match quality {
            SearchQuality::Adaptive { min_ef, max_ef } => (min_ef.max(k), max_ef),
            SearchQuality::AutoTune => {
                crate::index::hnsw::auto_ef::auto_ef_range(self.len(), self.dimension, k)
            }
            _ => {
                let ef = quality.ef_search_for_scale(k, self.len());
                (ef, ef)
            }
        }
    }

    fn escalated_bitmap_ef(
        &self,
        current: usize,
        maximum: usize,
        results: &[ScoredResult],
    ) -> Option<usize> {
        let next = current.saturating_mul(2).min(maximum);
        let [first, .., last] = results else {
            return None;
        };
        (next > current && super::search::should_escalate(self.metric, first.score, last.score))
            .then_some(next)
    }
}
