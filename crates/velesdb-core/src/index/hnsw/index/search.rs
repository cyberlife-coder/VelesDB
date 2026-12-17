//! HNSW search methods: quality-based, reranking, and latency adaptation.
//!
//! Brute-force and GPU search methods are in `brute_force.rs`.

use super::{HnswIndex, IndexRowScores, NativeSearch};
use crate::distance::DistanceMetric;
use crate::index::hnsw::params::SearchQuality;
use crate::scored_result::ScoredResult;
use crate::validation::validate_dimension_match;
use std::sync::atomic::Ordering;

impl HnswIndex {
    pub(super) fn exact_small_index(&self) -> bool {
        self.len() <= 100 && self.enable_vector_storage && self.graph_vector_count() > 0
    }

    /// Sets a soft latency target (microseconds) for two-stage reranking adaptation.
    ///
    /// A value of `0` disables latency-aware adaptation.
    pub fn set_rerank_latency_target_us(&self, target_us: u64) {
        self.rerank_latency_target_us
            .store(target_us, Ordering::Relaxed);
    }

    /// Returns the configured soft latency target for reranking (microseconds).
    #[must_use]
    pub fn rerank_latency_target_us(&self) -> u64 {
        self.rerank_latency_target_us.load(Ordering::Relaxed)
    }

    /// Returns the exponential moving average of reranking latency (microseconds).
    #[must_use]
    pub fn rerank_latency_ema_us(&self) -> u64 {
        self.rerank_latency_ema_us.load(Ordering::Relaxed)
    }

    /// Validates that the query/vector dimension matches the index dimension.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if `data.len() != self.dimension`.
    #[inline]
    pub(crate) fn validate_dimension(&self, data: &[f32]) -> crate::error::Result<()> {
        validate_dimension_match(self.dimension, data.len())
    }

    /// The exact score of a stored `vector` against `query`, in the metric's
    /// declared range: the metric's SIMD kernel, clamped as the graph clamps
    /// its own score. The one scorer of a stored vector on the host — every
    /// rescoring, every exhaustive scan and [`Self::score_as_stored`] call it,
    /// so a row carries the same bits whichever of them read it (a Jaccard
    /// kernel can leave `[0, 1]` on vectors with negative components).
    ///
    /// # Invariant
    ///
    /// This method intentionally uses metric-specific `simd_native` functions
    /// (e.g. `euclidean_native` which includes sqrt) rather than the HNSW inner
    /// engine's `compute_distance()` (which returns squared L2 for Euclidean
    /// via `CachedSimdDistance`). This ensures reranking scores in
    /// `rerank_candidates_simd` are already in the user-visible metric space
    /// and do not require a subsequent `transform_score()` call. Changing this
    /// to use the inner engine's `compute_distance()` would produce squared L2
    /// scores that break reranking sort order against `transform_score`-applied
    /// HNSW results.
    #[inline]
    pub(crate) fn compute_distance(&self, query: &[f32], vector: &[f32]) -> f32 {
        #[cfg(feature = "internal-bench")]
        crate::index::hnsw::eval_count::record_eval();
        let raw = match self.metric {
            DistanceMetric::Cosine => crate::simd_native::cosine_similarity_native(query, vector),
            DistanceMetric::Euclidean => crate::simd_native::euclidean_native(query, vector),
            DistanceMetric::DotProduct => crate::simd_native::dot_product_native(query, vector),
            DistanceMetric::Hamming => crate::simd_native::hamming_distance_native(query, vector),
            DistanceMetric::Jaccard => crate::simd_native::jaccard_similarity_native(query, vector),
        };
        self.metric.clamp_score(raw)
    }

    /// Performs HNSW-only search (no reranking).
    ///
    /// `pub(crate)` to allow reuse in `batch.rs` for `search_batch_parallel`.
    ///
    /// Uses [`NativeHnswInner::search_auto`] so that when the `gpu` feature is
    /// enabled and the index is large enough (> 500K vectors, Standard backend),
    /// layer-0 traversal is offloaded to the GPU via the SONG 3-stage pipeline.
    /// Falls through to the CPU SIMD path transparently otherwise — the caller
    /// sees the same `(node_id, raw_dist)` pairs and must still apply
    /// [`NativeHnswInner::transform_score`] exactly as before.
    ///
    /// [`NativeHnswInner::search_auto`]: crate::index::hnsw::native_inner::NativeHnswInner::search_auto
    /// [`NativeHnswInner::transform_score`]: crate::index::hnsw::native_inner::NativeHnswInner::transform_score
    pub(crate) fn search_hnsw_only(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
    ) -> Vec<ScoredResult> {
        self.search_hnsw_only_needing(query, k, k, ef_search)
    }

    /// [`Self::search_hnsw_only`] for `fetch` candidates of which the caller
    /// cannot do without `needed` (a reranked search keeps `k` of its
    /// `rerank_k` candidates): nodes a delete or an upsert left behind make
    /// it walk again only when they leave fewer than `needed`.
    pub(crate) fn search_hnsw_only_needing(
        &self,
        query: &[f32],
        fetch: usize,
        needed: usize,
        ef_search: usize,
    ) -> Vec<ScoredResult> {
        let inner = self.inner.read();
        let mapped = self.search_live(&inner, query, fetch, needed, ef_search);
        drop(inner);
        mapped
    }

    /// `search_auto` at `fetch` and `ef`, mapped to ids, walked again only
    /// when nodes a delete or an upsert left behind leave fewer than `needed`
    /// ([`upsert::search_past_unmapped`](crate::index::hnsw::upsert::search_past_unmapped)).
    fn search_live(
        &self,
        inner: &crate::index::hnsw::native_inner::NativeHnswInner,
        query: &[f32],
        fetch: usize,
        needed: usize,
        ef_search: usize,
    ) -> Vec<ScoredResult> {
        crate::index::hnsw::upsert::search_past_unmapped(
            fetch,
            needed,
            ef_search,
            |k, ef| inner.search_auto(query, k, ef),
            |nodes, k| self.map_graph_results(inner, nodes, k),
        )
    }

    /// Maps raw graph results `(node_id, raw_dist)`, nearest first, to the
    /// first `k` user-facing [`ScoredResult`]s: internal index -> external ID
    /// via the mappings, raw distance -> metric score via `transform_score`.
    /// A node no id maps to — left behind by a delete or an upsert — is
    /// skipped, and the next node takes its place.
    fn map_graph_results(
        &self,
        inner: &crate::index::hnsw::native_inner::NativeHnswInner,
        neighbours: &[(usize, f32)],
        k: usize,
    ) -> Vec<ScoredResult> {
        let mut results: Vec<ScoredResult> = Vec::new();
        for &(node_id, raw_dist) in neighbours {
            if results.len() == k {
                break;
            }
            if let Some(id) = self.mappings.get_id(node_id) {
                let score = inner.transform_score(raw_dist);
                results.push(ScoredResult::new(id, score));
            }
        }
        results
    }

    /// Raw HNSW graph search with a literal `ef_search` budget.
    ///
    /// Bypasses both [`SearchQuality`] ef scaling (`ef_search_for_scale`) and
    /// two-stage reranking. The `ef_search` value is passed verbatim to the
    /// graph traversal — useful for reproducible ANN benchmarks (e.g. SIFT1M)
    /// that need to compare plain-HNSW numbers across implementations
    /// (HNSWlib, Faiss, etc.) without VelesDB's production quality-adapter
    /// layering the ef budget or over-fetching candidates.
    ///
    /// This method is intentionally feature-gated (`bench-sift1m`) and is
    /// **not** part of the stable public API — it is a benchmark-only seam.
    /// Application code should use [`Self::search_with_quality`] or
    /// [`Self::search_with_rerank_quality`] which honour the configured
    /// quality/latency trade-offs.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if `query.len()`
    /// does not equal the index dimension.
    #[cfg(feature = "bench-sift1m")]
    pub fn search_raw(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;
        Ok(self.search_hnsw_only(query, k, ef_search))
    }

    /// Quality-aware HNSW search with bitmap pre-filter.
    ///
    /// Adapts `ef_search` based on `SearchQuality`, then keeps the results
    /// whose id the bitmap holds or exceeds `u32::MAX`. `Perfect`, and an
    /// index small enough to be scanned, score every row of the bitmap.
    ///
    /// Each row returned carries the score of the vector the index stores
    /// for it, clamped to the metric's range, as the exact scan of a bitmap
    /// scores it: the walk finds the candidates, their stored vectors score
    /// them. An index built without exact distances
    /// ([`Self::new_fast_insert`]) returns the graph's score.
    ///
    /// Under Cosine and Jaccard the graph can tie rows their stored vectors
    /// tell apart. When the walk's cut falls inside such a tie it runs
    /// again, twice as deep, at most twice; the page then holds the best
    /// rows by stored score among those read — every row of the tie when
    /// the walk reached its end, an approximation otherwise.
    ///
    /// Over-fetches candidates (4× `k`) from the HNSW graph to compensate
    /// for bitmap filtering. If the initial search yields fewer than `k`
    /// bitmap-matching results, retries once with doubled `candidates_k`
    /// (capped at 10 000) to explore deeper into the HNSW graph.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if query dimension is wrong.
    pub fn search_with_quality_and_bitmap(
        &self,
        query: &[f32],
        k: usize,
        quality: SearchQuality,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.search_bitmap(query, k, quality, allowed_ids, NativeSearch::Bitmap)
    }

    /// The unrestricted search a `rerank` option asks for, at `quality`:
    /// the default search without one, the graph's scores under
    /// `Some(false)` — the walk alone, at the `ef_search` the quality gives
    /// `k` — and the stored vectors' scores of a wider candidate pool under
    /// `Some(true)`. A search that reads every row (`Perfect`, an index
    /// small enough to scan) reads every row under either option: the
    /// option chooses the score the rows carry, never the depth.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    #[cfg(feature = "persistence")]
    pub(crate) fn search_as(
        &self,
        query: &[f32],
        k: usize,
        quality: SearchQuality,
        rerank: Option<bool>,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        match rerank {
            None => self.search_with_quality(query, k, quality),
            Some(true) => {
                let pool = k.saturating_mul(4).max(k.saturating_add(32));
                self.search_with_rerank_quality(query, k, pool, quality)
            }
            Some(false) => {
                self.validate_dimension(query)?;
                if self.scans_every_row(quality) {
                    return Ok(self.graph_scored_scan(query, k));
                }
                // Issue #699 follow-up: the scaled ef of the quality, so "no
                // rerank" suppresses the rescoring and not the walk's budget.
                let ef_search = quality.ef_search_for_scale(k, self.len()).max(k);
                Ok(self.search_hnsw_only(query, k, ef_search))
            }
        }
    }

    /// The candidate pool of a default search's oversampled rescoring: the
    /// walk reads `pool` candidates, their stored vectors score them and
    /// the best `k` are kept. `None` once the index is too small for a pool
    /// wider than `k` to find anything the `k` nearest would not, under a
    /// quality that widens its own walk (`Adaptive`, `AutoTune`), under
    /// `Perfect`, and with exact-distance features off: such a search
    /// rescores the `k` rows it read ([`Self::search_rescored`]).
    ///
    /// `Fast` oversamples to half its `ef_search`, `Balanced` to three
    /// times `k`, `Accurate` and `Custom` to four, each at least half the
    /// walk's `ef_search`, adapted to the rerank latency target.
    pub(super) fn oversampled_pool(
        &self,
        quality: SearchQuality,
        k: usize,
        ef_search: usize,
    ) -> Option<usize> {
        if !self.enable_vector_storage {
            return None;
        }
        let factor = match quality {
            SearchQuality::Fast => 1,
            SearchQuality::Balanced => 3,
            SearchQuality::Accurate | SearchQuality::Custom(_) => 4,
            SearchQuality::Perfect | SearchQuality::Adaptive { .. } | SearchQuality::AutoTune => {
                return None;
            }
        };
        let pool = k.saturating_mul(factor).max(ef_search / 2);
        (pool > k && self.len() > k.saturating_mul(2))
            .then(|| self.adapt_rerank_k_to_latency(pool, k))
    }

    /// Adapts `rerank_k` based on observed latency vs target.
    fn adapt_rerank_k_to_latency(&self, rerank_k: usize, k: usize) -> usize {
        let target = self.rerank_latency_target_us.load(Ordering::Relaxed);
        if target == 0 {
            return rerank_k; // Adaptation disabled
        }

        let ema = self.rerank_latency_ema_us.load(Ordering::Relaxed);
        if ema == 0 {
            return rerank_k; // No data yet
        }

        // If we're over budget, reduce rerank_k proportionally
        if ema > target {
            let scaled = (rerank_k as u128).saturating_mul(u128::from(target)) / u128::from(ema);
            let adapted = usize::try_from(scaled).unwrap_or(usize::MAX);
            adapted.max(k) // Never go below k
        } else {
            rerank_k
        }
    }

    /// Updates the exponential moving average of reranking latency.
    ///
    /// The load-compute-store sequence is intentionally non-atomic (no CAS loop).
    /// Two concurrent searches may each read the same `current` value and both
    /// store their own blended result, causing one sample to be silently dropped.
    /// This is acceptable because the EMA is a best-effort heuristic for latency
    /// adaptation -- occasional lost samples do not affect search correctness and
    /// the overhead of a CAS retry loop is not justified for an advisory metric.
    pub(super) fn update_rerank_latency_ema(&self, sample_us: u64) {
        let current = self.rerank_latency_ema_us.load(Ordering::Relaxed);
        if current == 0 {
            self.rerank_latency_ema_us
                .store(sample_us, Ordering::Relaxed);
        } else {
            // EMA with alpha=0.3 for responsiveness
            // Compute in u128 to avoid overflow in weighted sum.
            let weighted_sum = u128::from(current) * 7 + u128::from(sample_us) * 3;
            let new_ema = u64::try_from(weighted_sum / 10).unwrap_or(u64::MAX);
            self.rerank_latency_ema_us.store(new_ema, Ordering::Relaxed);
        }
    }

    /// Searches at a quality profile.
    ///
    /// The `SearchQuality` sets how the graph is walked. Each row returned
    /// carries the score of the vector the index stores for it, at any `k`:
    /// the walk finds the candidates, their stored vectors score them. An
    /// index built without exact distances ([`Self::new_fast_insert`])
    /// returns the graph's score, except under `Perfect`, which scans every
    /// stored vector on every index.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    pub fn search_with_quality(
        &self,
        query: &[f32],
        k: usize,
        quality: SearchQuality,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.search_with_quality_needing(query, k, k, quality)
    }

    /// [`Self::search_with_quality`] for `fetch` results of which the caller
    /// cannot do without `needed`: a caller that over-fetches candidates to
    /// rescore or rerank them keeps fewer than it asks for, and nodes a
    /// delete or an upsert left behind should make the walk run again only
    /// when they leave fewer than it keeps.
    ///
    /// Which scorer gives the rows their score is
    /// [`Self::row_scores`]'s to say, for this search as for every reader of
    /// its rows.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    pub(crate) fn search_with_quality_needing(
        &self,
        query: &[f32],
        fetch: usize,
        needed: usize,
        quality: SearchQuality,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;
        match self.row_scores(NativeSearch::Automatic, quality, fetch) {
            IndexRowScores::Rerank { device } => {
                Ok(self.search_rescored(query, fetch, needed, quality, device))
            }
            IndexRowScores::Graph => {
                Ok(self.graph_candidates(query, quality, fetch, fetch, needed))
            }
            // `Perfect` and an index small enough to scan.
            IndexRowScores::Arena | IndexRowScores::Bitmap => Ok(self.scan_every_row(query, fetch)),
        }
    }

    /// The candidates of a search that scores its rows itself — a
    /// product-quantized collection scores a row on its code — and whether
    /// the rows it does not score are still owed the score of their stored
    /// vector.
    ///
    /// Where a default search would score on their stored vectors the very
    /// rows its walk read, the rows come with the graph's score and the
    /// stored score is owed to those the caller does not score itself: the
    /// caller's score would otherwise replace one just computed. Where the
    /// stored scores choose the rows — an oversampled pool, an exhaustive
    /// scan — or the index returns the graph's score anyway, the rows come
    /// as the default search returns them and nothing is owed.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::DimensionMismatch`] if the query dimension does not
    /// match the index dimension.
    #[cfg(feature = "persistence")]
    pub(crate) fn search_candidates_needing(
        &self,
        query: &[f32],
        fetch: usize,
        needed: usize,
        quality: SearchQuality,
    ) -> crate::error::Result<(Vec<ScoredResult>, bool)> {
        self.validate_dimension(query)?;
        if self.rescores_the_rows_it_read(quality, fetch) {
            let rows = self.graph_candidates(query, quality, fetch, fetch, needed);
            return Ok((rows, true));
        }
        let rows = self.search_with_quality_needing(query, fetch, needed, quality)?;
        Ok((rows, false))
    }

    /// Whether a default search for `fetch` rows scores on their stored
    /// vectors the rows its walk read, with no oversampled pool to choose
    /// them from.
    #[cfg(feature = "persistence")]
    fn rescores_the_rows_it_read(&self, quality: SearchQuality, fetch: usize) -> bool {
        let ef_search = quality.ef_search_for_scale(fetch, self.len());
        let rescored = matches!(
            self.row_scores(NativeSearch::Automatic, quality, fetch),
            IndexRowScores::Rerank { .. }
        );
        rescored && self.oversampled_pool(quality, fetch, ef_search).is_none()
    }

    /// The `fetch` nearest rows a graph walk at `quality` finds, each scored
    /// on its stored vector: the best `fetch` of an oversampled pool while
    /// the index is large enough for one ([`Self::oversampled_pool`]), the
    /// `fetch` rows the walk read past that — read past a cut that splits a
    /// tie of the graph ([`Self::rows_read_past_tied_cut`]).
    ///
    /// The rescoring runs on `device`, the one [`Self::row_scores`] gave
    /// the search for that pool. Only an oversampled rescoring feeds the
    /// rerank latency average: it is the one whose pool the average adapts.
    pub(super) fn search_rescored(
        &self,
        query: &[f32],
        fetch: usize,
        needed: usize,
        quality: SearchQuality,
        device: bool,
    ) -> Vec<ScoredResult> {
        let ef_search = quality.ef_search_for_scale(fetch, self.len());
        if let Some(pool) = self.oversampled_pool(quality, fetch, ef_search) {
            let walked = self.graph_candidates(query, quality, fetch, pool, needed);
            return self.rerank_sort_and_truncate(query, &walked, fetch, device);
        }
        self.rows_read_past_tied_cut(query, fetch, needed, quality, device)
    }

    /// The `pool` nearest rows the graph walk of `quality` for `k` results
    /// finds, graph-scored, best first: `Adaptive` and `AutoTune` by their
    /// two-phase walk, every other quality at the `ef_search` it gives `k`
    /// — a pool wider than `k` does not raise the walk's budget.
    pub(super) fn graph_candidates(
        &self,
        query: &[f32],
        quality: SearchQuality,
        k: usize,
        pool: usize,
        needed: usize,
    ) -> Vec<ScoredResult> {
        match quality {
            SearchQuality::Adaptive { min_ef, max_ef } => {
                self.search_adaptive(query, pool, needed, min_ef.max(pool), max_ef)
            }
            SearchQuality::AutoTune => {
                let (min_ef, max_ef) =
                    crate::index::hnsw::auto_ef::auto_ef_range(self.len(), self.dimension, pool);
                self.search_adaptive(query, pool, needed, min_ef, max_ef)
            }
            _ => {
                let ef_search = quality.ef_search_for_scale(k, self.len());
                self.search_hnsw_only_needing(query, pool, needed, ef_search)
            }
        }
    }

    /// Two-phase adaptive search that starts with a low ef and escalates if needed.
    ///
    /// Phase 1: search with `min_ef`. If the result spread ([`should_escalate`])
    /// marks a hard query (scattered results), widen ef to `2 * min_ef`, capped
    /// at `max_ef` (no second phase when that is no wider), and **resume** the
    /// phase-1 traversal (visited set and frontier carried over) rather than
    /// re-searching from scratch — restart remains only for the GPU, RaBitQ and
    /// SQ8 paths, which keep no resumable state.
    /// Easy queries stop after phase 1; on escalated ones, resuming saves
    /// distance evaluations over a restart (`tests/adaptive_resume_evals.rs`
    /// asserts at least a tenth).
    // One read guard spans both phases on purpose, as the comment below
    // records: re-locking through search_hnsw_only would be a recursive
    // read() on a parking_lot RwLock, which can deadlock behind a queued
    // writer.
    #[expect(clippy::significant_drop_tightening)]
    fn search_adaptive(
        &self,
        query: &[f32],
        k: usize,
        needed: usize,
        min_ef: usize,
        max_ef: usize,
    ) -> Vec<ScoredResult> {
        // Phase 1: fast search with min_ef, keeping the traversal state so an
        // escalation resumes the search instead of restarting it (#2077).
        // One read guard spans both phases: re-locking through
        // `search_hnsw_only` would be a recursive `read()` on a parking_lot
        // `RwLock`, which can deadlock behind a queued writer.
        let inner = self.inner.read();
        let (neighbours, resume) = inner.search_resumable(query, k, min_ef);
        let (results, rewalked) =
            self.live_or_rewalk(&inner, query, (k, needed), min_ef, &neighbours);
        // A re-walk restarted the traversal: there is no state to resume.
        let resume = if rewalked { None } else { resume };
        if results.len() < 2 {
            return results;
        }

        // Check result spread to determine if this is a hard query.
        // Use first/last scores -- ordering differs by metric (similarity=desc,
        // distance=asc) so the spread is taken as an absolute gap.
        let score_a = results.first().map_or(0.0, |r| r.score);
        let score_b = results.last().map_or(0.0, |r| r.score);

        if !should_escalate(self.metric, score_a, score_b) {
            return results;
        }

        // Phase 2: widen ef (capped at max_ef)
        let escalated_ef = (min_ef * 2).min(max_ef);
        if escalated_ef <= min_ef {
            return results;
        }

        // Resume the phase-1 traversal when it kept state (Standard backend,
        // CPU path): the visited set and frontier carry over, so the widened
        // pass pays only the marginal exploration instead of ef1 + ef2 from
        // scratch. GPU, RaBitQ and SQ8 phase-1 searches return no state
        // and restart, exactly as before. See `ResumableSearch` for what a
        // resumed pass does not reconsider: `adaptive_resume_evals` holds its
        // recall within 2% of a from-scratch pass at ef2, on one 3,000 x 256
        // corpus.
        let escalated = match resume {
            Some(r) => inner.resume_search(r, query, k, escalated_ef),
            None => return self.search_live(&inner, query, k, needed, escalated_ef),
        };
        self.live_or_rewalk(&inner, query, (k, needed), escalated_ef, &escalated)
            .0
    }

    /// `walked` (a walk at `fetch` and `ef` already run) mapped to its first
    /// `fetch` results, or — when nodes no id maps leave fewer than `needed`
    /// of them — walked past them from there without running it again
    /// ([`upsert::search_past_unmapped_from`](crate::index::hnsw::upsert::search_past_unmapped_from)),
    /// flagged `true`.
    fn live_or_rewalk(
        &self,
        inner: &crate::index::hnsw::native_inner::NativeHnswInner,
        query: &[f32],
        (fetch, needed): (usize, usize),
        ef: usize,
        walked: &[(usize, f32)],
    ) -> (Vec<ScoredResult>, bool) {
        let mapped = self.map_graph_results(inner, walked, fetch);
        if mapped.len() >= needed.min(fetch) || walked.len() <= mapped.len() {
            return (mapped, false);
        }
        let results = crate::index::hnsw::upsert::search_past_unmapped_from(
            walked,
            fetch,
            needed,
            ef,
            |k, ef| inner.search_auto(query, k, ef),
            |nodes, k| self.map_graph_results(inner, nodes, k),
        );
        (results, true)
    }

    /// Sets the index to searching mode after bulk insertions.
    ///
    /// This is required by `hnsw_rs` after parallel insertions to ensure
    /// correct search results. Call this after finishing all insertions
    /// and before performing searches.
    pub fn set_searching_mode(&self) {
        let mut inner = self.inner.write();
        inner.set_searching_mode(true);
    }
}

/// Spread at or above which `search_adaptive` widens `ef` and runs a second
/// pass. No recorded run measures the spreads queries produce (#2266).
const ESCALATION_SPREAD_THRESHOLD: f32 = 2.0;

/// Whether the phase-1 result spread marks this as a hard query.
///
/// The spread is the first/last score gap relative to a baseline. On a bounded
/// similarity (Cosine, Jaccard) the baseline is the lower score's distance from
/// **the metric's floor**, not from zero: zero sits in the middle of such a
/// range, so `|score|` collapses toward zero for a merely mediocre tail and the
/// ratio explodes on a query that is not hard at all — a cosine tail of
/// `-0.01` against a `0.9` top would read as a spread of 91. On an unbounded
/// metric (Euclidean, Hamming, DotProduct) the baseline is the smaller
/// absolute score.
///
/// Cosine never reached that trap before, for the wrong reason: the graph
/// path clamped every non-positive score to exactly `0.0`, so `baseline` was
/// zero, the guard below failed, and phase 2 never escalated on this metric at
/// all. Restoring cosine's sign is what makes the baseline matter, and taking
/// the floor from [`DistanceMetric::score_range`] keeps easy queries cheap
/// while letting a genuinely heterogeneous neighbourhood escalate.
pub(super) fn should_escalate(metric: DistanceMetric, first: f32, last: f32) -> bool {
    let diff = (first - last).abs();
    let baseline = match metric.score_range() {
        Some((low, _)) => first.min(last) - low,
        None => first.abs().min(last.abs()),
    };
    let spread = if baseline > f32::EPSILON {
        diff / baseline
    } else {
        diff
    };
    spread >= ESCALATION_SPREAD_THRESHOLD
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
