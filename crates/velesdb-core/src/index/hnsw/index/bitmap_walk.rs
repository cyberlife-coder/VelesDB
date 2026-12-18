//! The graph walk restricted to a bitmap of admitted ids.

use super::tied_cut::{Walked, MAX_BITMAP_WALK};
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
    ///
    /// Under a metric whose graph score can tie rows their stored vectors
    /// tell apart, the walk reads one node past its cut, admitted or not:
    /// that node's score is the [`Walked::cut`] the tie rule compares with
    /// the last row kept, so a walk that merely stops on an admitted row is
    /// not read as a cut inside a tie.
    pub(in crate::index::hnsw) fn search_hnsw_only_filtered(
        &self,
        query: &[f32],
        candidates_k: usize,
        ef_search: usize,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> Walked {
        let ahead = usize::from(self.stored_score_splits_graph_ties());
        // `ef_search` bounds what a walk returns, whatever `candidates_k`.
        let read = candidates_k.min(ef_search);
        let inner = self.inner.read();
        // GPU-aware entry point (falls back to CPU for < 500K vectors, RaBitQ,
        // or GPU errors). See `search_hnsw_only` for rationale.
        let neighbours = inner.search_auto(
            query,
            candidates_k.saturating_add(ahead),
            ef_search.saturating_add(ahead),
        );
        let rows = neighbours
            .iter()
            .take(read)
            .filter_map(|&(node_id, raw_dist)| {
                let id = self.mappings.get_id(node_id)?;
                // Bitmap uses u32 keys. IDs > u32::MAX cannot be represented
                // in the bitmap, so they are passed through unconditionally
                // to the post-filter.
                let admitted = u32::try_from(id).map_or(true, |id32| allowed_ids.contains(id32));
                admitted.then(|| ScoredResult::new(id, inner.transform_score(raw_dist)))
            })
            .collect();
        let cut = neighbours
            .get(read)
            .map(|&(_, raw_dist)| inner.transform_score(raw_dist));
        drop(inner);
        Walked { rows, cut }
    }

    /// The `k` nearest rows of `allowed_ids` by `search` — the bitmap walk,
    /// or what a `rerank` option makes of it
    /// ([`NativeSearch::within_bitmap`]): an exact scan of the bitmap when
    /// the search reads every row, else the bitmap walk, its rows scored as
    /// [`Self::row_scores`] says `search` scores them: the rows with a claim
    /// on the page — the walk read past a cut that splits a tie of the
    /// graph, the same cut rule as the unrestricted walk
    /// ([`Self::read_past_tied_cut`]) — on their stored vectors.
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
        search: NativeSearch,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;
        let scorer = self.row_scores(search, quality, self.len());
        // Special-quality modes must not be flattened into a single ef pass
        // (#2268): Perfect and small collections get the filtered exact scan,
        // Adaptive and AutoTune get the two-phase escalation — filtered, so
        // an escalated phase still respects `allowed_ids`.
        if self.scans_bitmap_rows(quality) {
            return self.scan_bitmap(query, k, allowed_ids, scorer);
        }
        if scorer == IndexRowScores::Graph {
            let mut rows = self.bitmap_walk(query, k, 1, quality, allowed_ids).rows;
            self.metric.top_k_scored_results(&mut rows, k);
            return Ok(rows);
        }
        let walk = |scale: usize| self.bitmap_walk(query, k, scale, quality, allowed_ids);
        let mut rows = self.read_past_tied_cut(k, walk);
        let device = scorer == IndexRowScores::Rerank { device: true };
        self.rescore_and_sort(query, &mut rows, device);
        rows.truncate(k);
        Ok(rows)
    }

    /// The `k` nearest rows of `allowed_ids` by an exact scan of them,
    /// scored by `scorer`: when the caller asked for the graph's scores, the
    /// rows the scan keeps carry them, best first by them.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if query dimension is wrong.
    pub(crate) fn scan_bitmap(
        &self,
        query: &[f32],
        k: usize,
        allowed_ids: &roaring::RoaringBitmap,
        scorer: IndexRowScores,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        let mut rows = self.full_scan_with_bitmap(query, k, allowed_ids)?;
        if scorer == IndexRowScores::Graph {
            rows = self.graph_scored(query, &rows);
            self.metric.sort_scored_results(&mut rows);
        }
        Ok(rows)
    }

    /// `rows`, each with the score of its stored vector, best first, scored
    /// on `device` — the decision [`Self::row_scores`] made for the search.
    fn rescore_and_sort(&self, query: &[f32], rows: &mut Vec<ScoredResult>, device: bool) {
        *rows = self.rerank_candidates(query, rows, device);
        self.metric.sort_scored_results(rows);
    }

    /// Every admitted candidate the bitmap walk for `k` rows reads, at
    /// `scale` times its `ef_search`.
    fn bitmap_walk(
        &self,
        query: &[f32],
        k: usize,
        scale: usize,
        quality: SearchQuality,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> Walked {
        let (ef_search, max_ef) = self.bitmap_ef_range(quality, k);
        let ef_search = ef_search.saturating_mul(scale).min(MAX_BITMAP_WALK);
        // Over-fetch to compensate for bitmap filtering
        let candidates_k = k.saturating_mul(4).max(ef_search);

        let mut walked =
            self.search_hnsw_only_filtered(query, candidates_k, ef_search, allowed_ids);

        // Adaptive/AutoTune phase 2: a scattered spread marks the query as
        // hard, so ef widens the same way the unfiltered path escalates —
        // filtered, because the bitmap contract must survive escalation.
        if let Some(ef) = self.escalated_bitmap_ef(ef_search, max_ef, &walked.rows) {
            let escalated_k = candidates_k.saturating_mul(2).min(MAX_BITMAP_WALK);
            walked = self.search_hnsw_only_filtered(query, escalated_k, ef, allowed_ids);
        }

        // Adaptive retry: if too few results survived the bitmap filter,
        // double the candidate pool AND the ef budget, then retry once.
        // `ef_search` bounds the graph's result heap, so it is the knob that
        // actually deepens exploration: `candidates_k` beyond `ef` only
        // raises a truncation limit the heap never reaches. (A retry at the
        // same ef re-runs the identical traversal and returns the same
        // candidate set — the pre-fix behavior, which made this retry pure
        // cost.)
        if walked.rows.len() < k && candidates_k < MAX_BITMAP_WALK {
            let retry_k = (candidates_k.saturating_mul(2)).min(MAX_BITMAP_WALK);
            let retry_ef = (ef_search.saturating_mul(2)).min(MAX_BITMAP_WALK);
            let retry = self.search_hnsw_only_filtered(query, retry_k, retry_ef, allowed_ids);
            walked = self.merged(walked, retry);
        }
        walked
    }

    /// The rows of a walk and of its deeper retry, each id once, best first
    /// by the graph's score, cut where the retry was.
    fn merged(&self, first: Walked, retry: Walked) -> Walked {
        let mut rows = first.rows;
        let seen: rustc_hash::FxHashSet<u64> = rows.iter().map(|row| row.id).collect();
        rows.extend(retry.rows.into_iter().filter(|row| !seen.contains(&row.id)));
        self.metric.sort_scored_results(&mut rows);
        Walked {
            rows,
            cut: retry.cut,
        }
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
        let scattered = super::search::should_escalate(self.metric, first.score, last.score);
        (next > current && scattered).then_some(next)
    }
}
