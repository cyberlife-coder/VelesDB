//! Vector similarity search methods for Collection.

use super::resolve;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::{Error, Result};
use crate::point::SearchResult;
use crate::quantization::{pq_adc_batch_rescore, PQVector, ProductQuantizer};
use crate::scored_result::ScoredResult;

use super::live::{LiveHit, Nearest};
use super::pending::PendingRestriction;

/// The default NEAR scorer, or the original vectors required by a bounded
/// f32 ORDER BY. A live quantizer reconfiguration cannot switch that order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum VectorScoreSource {
    #[default]
    Configured,
    Original,
}

/// Estimates the real selectivity from a pre-filter bitmap.
///
/// Returns the ratio `bitmap.len() / collection_len` as an `f64` in
/// `[0.0, 1.0]`. Returns `0.0` when `collection_len` is zero.
#[allow(clippy::cast_precision_loss)]
#[inline]
pub(crate) fn estimate_real_selectivity(
    bitmap: &roaring::RoaringBitmap,
    collection_len: usize,
) -> f64 {
    if collection_len == 0 {
        return 0.0;
    }
    bitmap.len() as f64 / collection_len as f64
}

/// Tags each `SearchResult` with a `vector_score` component equal to its score.
///
/// For pure vector search, the HNSW/PQ score IS the vector component. Every
/// path whose row score is a vector similarity calls this — the HNSW search
/// epilogues, the filtered and anchored exact rescans, the `similarity()`
/// scan, the `ORDER BY similarity(field, $v)` write-back and MATCH rows a
/// `similarity()` scored — so a surface reading `vector_score` from the
/// components never has to guess it from the final score.
pub(crate) fn tag_vector_component_scores(results: &mut [SearchResult]) {
    for result in results {
        result.component_scores = Some(smallvec::smallvec![("vector_score", result.score),]);
    }
}

impl Collection {
    fn search_ids_with_adc_if_pq(
        &self,
        query: &[f32],
        k: usize,
        quality: crate::SearchQuality,
        restriction: PendingRestriction<'_>,
        source: VectorScoreSource,
    ) -> Result<Vec<ScoredResult>> {
        let config = self.storage.config.read();
        let metric = config.metric;
        let oversampling = config.pq_search_oversampling();
        drop(config);

        // `search_with_quality` rather than `search`: the latter hard-codes
        // `SearchQuality::Balanced`, which is exactly the built-in default this
        // path now takes from the config instead. Its errors are returned: an
        // error read as an empty answer is the one failure a caller cannot tell
        // from a correct result, and every caller here returns a `Result`.
        if source == VectorScoreSource::Original || oversampling == 0 {
            return self.search_merging_pending(query, k, metric, restriction, |n| {
                self.storage.index.search_with_quality(query, n, quality)
            });
        }

        self.search_merging_pending(query, k, metric, restriction, |n| {
            let candidates_k = n.saturating_mul(oversampling).max(n.saturating_add(32));
            // The rescore keeps `n` of the `candidates_k`: nodes a delete or
            // an upsert left behind make the walk run again only when they
            // leave fewer than `n`.
            let (candidates, owed) =
                self.storage
                    .index
                    .search_candidates_needing(query, candidates_k, n, quality)?;
            Ok(self.rescore_pq_candidates(query, n, metric, candidates, owed))
        })
    }

    /// The best `k` of a product-quantized search's candidates. The codes
    /// choose them: a candidate with a code is ranked by its code's score
    /// (for the Euclidean metric the SIMD batch ADC of
    /// [`pq_adc_batch_rescore`], per item for the others), one without a
    /// code by its stored vector's. The rows kept carry the score of their
    /// full-precision vector ([`Self::full_precision_scores`]): a code's
    /// score ranks, it is not returned while the vector it stands for is
    /// kept.
    ///
    /// With `stored_scores_owed` the candidates arrive with the graph's
    /// score, and each row is scored on its stored vector once: a row
    /// without a code before the ranking, a kept row with a code after it.
    /// A row the index no longer maps is dropped.
    fn rescore_pq_candidates(
        &self,
        query: &[f32],
        k: usize,
        metric: DistanceMetric,
        candidates: Vec<ScoredResult>,
        stored_scores_owed: bool,
    ) -> Vec<ScoredResult> {
        let candidates = if stored_scores_owed {
            self.with_stored_scores(query, candidates, false)
        } else {
            candidates
        };
        let mut rows = self
            .pq_scores(query, metric, &candidates)
            .unwrap_or_else(|| candidates.clone());
        resolve::sort_scored_by_metric(&mut rows, metric.higher_is_better());
        rows.truncate(k);
        let mut rows = self.full_precision_scores(query, rows, &candidates, stored_scores_owed);
        resolve::sort_scored_by_metric(&mut rows, metric.higher_is_better());
        rows
    }

    /// The score each `kept` row of a product-quantized search carries: the
    /// score of the full-precision vector the index keeps for it — the
    /// search's own score for the row (`searched`), or, where that was the
    /// graph's (`stored_scores_owed`), its stored vector's, computed now for
    /// a row with a code. Only an index that keeps no vectors leaves a row
    /// the score of its code.
    fn full_precision_scores(
        &self,
        query: &[f32],
        kept: Vec<ScoredResult>,
        searched: &[ScoredResult],
        stored_scores_owed: bool,
    ) -> Vec<ScoredResult> {
        if !self.storage.index.has_vector_storage() {
            return kept;
        }
        if stored_scores_owed {
            return self.with_stored_scores(query, kept, true);
        }
        let searched: std::collections::HashMap<u64, f32> =
            searched.iter().map(|row| (row.id, row.score)).collect();
        kept.into_iter()
            .map(|row| {
                let score = searched.get(&row.id).copied().unwrap_or(row.score);
                ScoredResult::new(row.id, score)
            })
            .collect()
    }

    /// `rows`, those with a product-quantizer code (`coded`) or those
    /// without one (`!coded`) scored on their stored vectors; the others
    /// as they came. A row to score that the index no longer maps is
    /// dropped.
    fn with_stored_scores(
        &self,
        query: &[f32],
        rows: Vec<ScoredResult>,
        coded: bool,
    ) -> Vec<ScoredResult> {
        let cache = self.storage.pq_cache.read();
        let (to_score, mut kept): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|row| cache.contains_key(&row.id) == coded);
        drop(cache);
        kept.extend(self.storage.index.rerank_candidates_simd(query, &to_score));
        kept
    }

    /// Returns the native PQ search scores in input order. A row without a
    /// cached code keeps its input score; a collection without a trained
    /// quantizer leaves the entire batch as received.
    fn pq_scores(
        &self,
        query: &[f32],
        metric: DistanceMetric,
        candidates: &[ScoredResult],
    ) -> Option<Vec<ScoredResult>> {
        let cache = self.storage.pq_cache.read();
        let guard = self.storage.pq_quantizer.read();
        let quantizer = guard.as_ref()?;
        let scores = if metric == DistanceMetric::Euclidean {
            rescore_euclidean_batch(query, quantizer, &cache, candidates)
        } else {
            rescore_per_item(query, quantizer, metric, &cache, candidates)
        };
        drop(guard);
        drop(cache);
        Some(scores)
    }
}

/// Batch SIMD-accelerated ADC rescoring for Euclidean metric.
///
/// Collects PQ vectors from the cache, computes distances in one SIMD batch
/// via [`pq_adc_batch_rescore`], and maps scores back to candidates.
/// Candidates without a cached PQ vector keep their original HNSW score.
fn rescore_euclidean_batch(
    query: &[f32],
    quantizer: &ProductQuantizer,
    pq_cache: &std::collections::HashMap<u64, PQVector>,
    index_results: &[ScoredResult],
) -> Vec<ScoredResult> {
    // Collect candidates that have cached PQ codes; the rest keep their HNSW score.
    let mut with_pq: Vec<(usize, &PQVector)> = Vec::with_capacity(index_results.len());

    for (i, sr) in index_results.iter().enumerate() {
        if let Some(pq_vec) = pq_cache.get(&sr.id) {
            with_pq.push((i, pq_vec));
        }
    }

    // Start with original scores; overwrite those we can rescore.
    let mut scores: Vec<ScoredResult> = index_results
        .iter()
        .map(|sr| ScoredResult::new(sr.id, sr.score))
        .collect();

    if with_pq.is_empty() {
        return scores;
    }

    let pq_refs: Vec<&PQVector> = with_pq.iter().map(|&(_, pq)| pq).collect();

    match pq_adc_batch_rescore(quantizer, query, &pq_refs) {
        Ok(batch_distances) => {
            for (batch_idx, &(orig_idx, _)) in with_pq.iter().enumerate() {
                scores[orig_idx] =
                    ScoredResult::new(index_results[orig_idx].id, batch_distances[batch_idx]);
            }
        }
        Err(err) => {
            // ADC batch rejected the candidates (e.g. an out-of-range PQ code on a
            // tampered/corrupt persisted vector). The same codes would also drive the
            // scalar `distance_pq_l2` path out of bounds (LUT indexing panic), so we
            // do NOT re-invoke it here. The affected candidates keep their original
            // HNSW score (already seeded into `scores`) — a clean skip, matching the
            // graceful degradation used for cache misses above.
            tracing::warn!(%err, "batch ADC rescore rejected candidates; keeping HNSW scores");
        }
    }

    scores
}

/// Per-item rescoring for non-Euclidean metrics (cosine, dot product).
///
/// Reconstructs the full vector from PQ codes and computes the metric
/// in the (optionally OPQ-rotated) space.
fn rescore_per_item(
    query: &[f32],
    quantizer: &ProductQuantizer,
    metric: DistanceMetric,
    pq_cache: &std::collections::HashMap<u64, PQVector>,
    index_results: &[ScoredResult],
) -> Vec<ScoredResult> {
    let mut rotated = None;
    index_results
        .iter()
        .map(|sr| {
            let score = pq_cache.get(&sr.id).map_or(sr.score, |pq_vec| {
                let q = rotated.get_or_insert_with(|| quantizer.apply_rotation(query));
                quantizer.reconstruct(pq_vec).map_or_else(
                    |err| {
                        tracing::warn!(sr.id, %err, "PQ rescore failed; using HNSW score");
                        sr.score
                    },
                    |vector| metric.calculate(q, &vector),
                )
            });
            ScoredResult::new(sr.id, score)
        })
        .collect()
}

impl Collection {
    /// Shared search-pipeline prologue: checks the query vector against the
    /// vectors this collection stores
    /// ([`crate::velesql::QueryVectorTarget::check_len`] — a collection that
    /// stores none, metadata or a graph without embeddings, refuses with
    /// `Error::SearchNotSupported`, then the dimension) and reads the
    /// configured distance metric in a single lock scope.
    ///
    /// Factored from `search_with_ef` / `search_with_quality` /
    /// `search_at_quality` for #452.
    /// `#[inline]` preserves pre-refactor inlining (Phase 3.2 learning).
    #[inline]
    pub(super) fn validate_query_and_read_metric(&self, query: &[f32]) -> Result<DistanceMetric> {
        self.validate_queries_and_read_metric(&[query])
    }

    /// [`Self::validate_query_and_read_metric`] for every query of a batch
    /// or a fused search, under one lock scope.
    pub(super) fn validate_queries_and_read_metric(
        &self,
        queries: &[&[f32]],
    ) -> Result<DistanceMetric> {
        let config = self.storage.config.read();
        let target = config.query_vector_target();
        for query in queries {
            target.check_len(query.len())?;
        }
        Ok(config.metric)
    }

    /// Searches for the k nearest neighbors of the query vector.
    ///
    /// Uses HNSW index for fast approximate nearest neighbor search.
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the collection,
    /// or if this is a metadata-only collection (use `query()` instead).
    pub fn search(&self, query: &[f32], k: usize) -> Result<Vec<SearchResult>> {
        self.search_default(query, k, VectorScoreSource::Configured)
    }

    fn search_default<T: LiveHit>(
        &self,
        query: &[f32],
        k: usize,
        source: VectorScoreSource,
    ) -> Result<Vec<T>> {
        let metric = self.validate_query_and_read_metric(query)?;

        // Every typed wrapper — VectorCollection, MetadataCollection,
        // GraphCollection — delegates its `search` here, so this one call
        // closes the read side against the same non-finite input the ingest
        // path refuses. One O(dim) pass per query, against a search that is
        // O(dim x candidates); the hot loops stay branch-free.
        crate::validation::validate_vector_is_finite(query)?;

        // Use HNSW index for fast ANN search
        let quality = self.runtime_search_quality();
        self.nearest_live(&Nearest::rows(query, metric, k), |n| {
            self.search_ids_with_adc_if_pq(query, n, quality, PendingRestriction::NONE, source)
        })
    }

    /// Performs vector similarity search with custom `ef_search` parameter.
    ///
    /// Higher `ef_search` = better recall, slower search.
    /// Default `ef_search` is 128 (Balanced mode).
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the collection.
    pub fn search_with_ef(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
    ) -> Result<Vec<SearchResult>> {
        let metric = self.validate_query_and_read_metric(query)?;

        // Convert ef_search to a value-preserving SearchQuality.
        let quality = super::vector_filter::ef_to_quality(ef_search);

        self.nearest_live(&Nearest::rows(query, metric, k), |asked| {
            self.search_merging_pending(query, asked, metric, PendingRestriction::NONE, |n| {
                self.storage.index.search_with_quality(query, n, quality)
            })
        })
    }

    /// Rejects a Perfect (brute-force) search on a collection larger than the
    /// configured `max_perfect_mode_vectors` cap (parity item E).
    ///
    /// Indexed searches and ordered scans for `NEAR` or an index-bounded
    /// similarity threshold check the effective quality before reading rows.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GuardRail`] when `quality` is
    /// [`SearchQuality::Perfect`](crate::SearchQuality::Perfect) and the
    /// indexed vector count exceeds the cap.
    pub(super) fn enforce_perfect_mode_limit(&self, quality: crate::SearchQuality) -> Result<()> {
        if !matches!(quality, crate::SearchQuality::Perfect) {
            return Ok(());
        }
        let cap = self.runtime_limits().max_perfect_mode_vectors;
        let size = self.storage.index.len();
        if size > cap {
            return Err(Error::GuardRail {
                kind: crate::error::GuardRailKind::Capacity,
                message: format!(
                    "Perfect (brute-force) search rejected: collection has {size} vectors, \
                 exceeding max_perfect_mode_vectors cap of {cap}; raise \
                 `limits.max_perfect_mode_vectors` in VelesConfig or use a lower quality mode"
                ),
            });
        }
        Ok(())
    }

    /// Performs vector similarity search with a specific [`SearchQuality`] profile.
    ///
    /// Use this instead of [`Self::search_with_ef`] for named quality modes like
    /// [`SearchQuality::AutoTune`] that compute ef dynamically.
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the collection.
    ///
    /// [`SearchQuality`]: crate::SearchQuality
    /// [`SearchQuality::AutoTune`]: crate::SearchQuality::AutoTune
    pub fn search_with_quality(
        &self,
        query: &[f32],
        k: usize,
        quality: crate::SearchQuality,
    ) -> Result<Vec<SearchResult>> {
        self.search_at_quality(query, k, quality, None)
    }

    /// The search at `quality` a `rerank` option asks the index for
    /// (`HnswIndex::search_as`): the graph's scores under `Some(false)`, a
    /// wider candidate pool scored on its stored vectors under `Some(true)`.
    fn search_at_quality<T: LiveHit>(
        &self,
        query: &[f32],
        k: usize,
        quality: crate::SearchQuality,
        rerank: Option<bool>,
    ) -> Result<Vec<T>> {
        let metric = self.validate_query_and_read_metric(query)?;
        self.enforce_perfect_mode_limit(quality)?;

        self.nearest_live(&Nearest::rows(query, metric, k), |asked| {
            self.search_merging_pending(query, asked, metric, PendingRestriction::NONE, |n| {
                self.storage.index.search_as(query, n, quality, rerank)
            })
        })
    }

    /// Routes vector search through `QuerySearchOptions` from a WITH clause.
    ///
    /// Priority: an explicit `ef_search` > `quality` (from `mode`) > default
    /// `search()`, through `QuerySearchOptions::resolved_quality`, whose
    /// fallback is the collection's runtime quality.
    /// `force_rerank` chooses the scores (`HnswIndex::search_as`):
    /// `Some(true)` scores a wider candidate pool on its stored vectors
    /// whatever the quality, `Some(false)` returns the graph's own scores,
    /// `None` leaves the choice to the index (stored scores).
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the collection.
    pub(crate) fn search_with_opts(
        &self,
        query: &[f32],
        k: usize,
        opts: &crate::collection::search::query::QuerySearchOptions,
    ) -> Result<Vec<SearchResult>> {
        self.search_projected_with_opts(query, k, opts)
    }

    pub(super) fn search_projected_with_opts<T: LiveHit>(
        &self,
        query: &[f32],
        k: usize,
        opts: &crate::collection::search::query::QuerySearchOptions,
    ) -> Result<Vec<T>> {
        // When no options are set, fall back to default search.
        if !opts.has_quality_overrides() {
            return self.search_default(query, k, opts.vector_score_source);
        }

        let quality = opts.resolved_quality(self.runtime_search_quality());

        // Parity item E: gate Perfect-mode over-cap once here, covering the
        // forced-rerank / no-rerank branches that bypass `search_with_quality`.
        self.enforce_perfect_mode_limit(quality)?;

        self.search_at_quality(query, k, quality, opts.force_rerank)
    }

    /// Performs fast vector similarity search returning only IDs and scores.
    ///
    /// The nearest live rows, as [`Self::search`] finds them — a deleted or
    /// TTL-expired row takes no place among the `k` — without copying any
    /// vector. Use this when you only need IDs and scores, not full point
    /// data.
    ///
    /// # Arguments
    ///
    /// * `query` - Query vector
    /// * `k` - Maximum number of results to return
    ///
    /// # Returns
    ///
    /// Vector of [`ScoredResult`] sorted by similarity.
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the collection.
    pub fn search_ids(&self, query: &[f32], k: usize) -> Result<Vec<ScoredResult>> {
        // Rejects metadata-only + validates dimension in one lock scope, as
        // the other dispatch paths do (#452 Devin #616 feedback).
        let metric = self.validate_query_and_read_metric(query)?;
        let quality = self.runtime_search_quality();
        self.nearest_live_ids(&Nearest::rows(query, metric, k), |n| {
            self.search_ids_with_adc_if_pq(
                query,
                n,
                quality,
                PendingRestriction::NONE,
                VectorScoreSource::Configured,
            )
        })
    }

    /// Searches for the k nearest neighbors with metadata filtering.
    ///
    /// Performs post-filtering: retrieves more candidates from HNSW — as
    /// many live ones as the filter's selectivity calls for, a deleted or
    /// TTL-expired candidate taking no place among them — then filters by
    /// metadata conditions (`collection/search/live.rs`).
    ///
    /// # Arguments
    ///
    /// * `query` - Query vector
    /// * `k` - Maximum number of results to return
    /// * `filter` - Metadata filter to apply
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the collection.
    pub fn search_with_filter(
        &self,
        query: &[f32],
        k: usize,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        self.search_with_filter_impl(
            query,
            k,
            filter,
            None,
            super::vector_filter::SearchBitmap::Lookup,
        )
    }

    pub(super) fn search_with_filter_impl<T: LiveHit>(
        &self,
        query: &[f32],
        k: usize,
        filter: &crate::filter::Filter,
        opts: Option<&crate::collection::search::query::QuerySearchOptions>,
        prepared: super::vector_filter::SearchBitmap<'_>,
    ) -> Result<Vec<T>> {
        let metric = self.validate_query_and_read_metric(query)?;

        // Raw search path: no stats handle threaded here, and get_stats() may
        // trigger a full analyze() on a cold cache — keep the structure-only
        // estimate so this path's cost profile is unchanged.
        let candidates_k = super::vector_filter::compute_oversampled_k(k, filter, None);

        // Attempt bitmap pre-filter from secondary indexes, once per read:
        // the search it restricts reaches the bitmap's members alone. The
        // filter re-matches every candidate: the bitmap can be a superset of
        // its matches, and a post-filtered search merges pending points
        // unfiltered.
        let bitmap = prepared.resolve(self, filter);
        let want = Nearest::judging(query, metric, k, candidates_k);
        let want = bitmap
            .as_ref()
            .map_or(want, |bitmap| want.within(bitmap.len()));
        self.nearest_live_where(
            &want,
            |id, payload| filter.matches_point(id, payload),
            |n| self.search_with_optional_bitmap(query, n, bitmap.as_deref(), metric, opts),
        )
    }

    /// Searches HNSW with an optional bitmap pre-filter from secondary indexes.
    fn search_with_optional_bitmap(
        &self,
        query: &[f32],
        candidates_k: usize,
        bitmap: Option<&roaring::RoaringBitmap>,
        metric: DistanceMetric,
        opts: Option<&crate::collection::search::query::QuerySearchOptions>,
    ) -> Result<Vec<ScoredResult>> {
        if let Some(bitmap) = bitmap {
            if let Some(opts) = opts {
                opts.record_executed_strategy(crate::velesql::FilterStrategy::PreFilter);
            }
            let restriction = PendingRestriction::within(bitmap).and_post_filtered();
            // `search_with_quality_and_bitmap` at the configured quality —
            // the same call the `WITH (ef_search = N)` arm of
            // `run_filtered_index_search` runs. The ef it used to compute
            // itself (`candidates_k.max(k * 10)`) ignored `[search]` (#2430).
            return self.search_merging_pending(query, candidates_k, metric, restriction, |n| {
                self.storage.index.search_with_quality_and_bitmap(
                    query,
                    n,
                    self.runtime_search_quality(),
                    bitmap,
                )
            });
        }
        if let Some(opts) = opts {
            opts.record_executed_strategy(crate::velesql::FilterStrategy::PostFilter);
        }
        // The configured default, not `opts.quality`: this fallback has never
        // honoured a per-query quality and this change does not start — the
        // pre-filter branch above takes the same runtime quality. With a
        // default config it resolves to `Balanced`, exactly what the previous
        // `index.search` hard-coded.
        self.search_ids_with_adc_if_pq(
            query,
            candidates_k,
            self.runtime_search_quality(),
            PendingRestriction::post_filtered(),
            opts.map_or(VectorScoreSource::Configured, |o| o.vector_score_source),
        )
    }
}

#[cfg(test)]
#[path = "vector_unit_tests.rs"]
mod tests;
