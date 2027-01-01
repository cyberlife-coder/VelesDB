//! HNSW search methods by quality profile, among all rows or those of a bitmap.
//!
//! Brute-force and GPU search methods are in `brute_force.rs`.

use super::tied_cut::Walked;
use super::{BitmapSearch, HnswIndex, IndexRowScores, NativeSearch};
use crate::distance::DistanceMetric;
use crate::index::hnsw::native::admitted::{Admitted, Cut, Sure};
use crate::index::hnsw::native_inner::NativeHnswInner;
use crate::index::hnsw::params::SearchQuality;
use crate::index::hnsw::upsert::{walked_past_unmapped, width_past_unmapped};
use crate::scored_result::ScoredResult;
use crate::validation::validate_dimension_match;

impl HnswIndex {
    pub(super) fn exact_small_index(&self) -> bool {
        self.len() <= 100 && self.enable_vector_storage && self.graph_vector_count() > 0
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
    /// declared range: [`DistanceMetric::calculate`], the one metric-to-kernel
    /// table, which a `similarity()` scores with too. The one scorer of a
    /// stored vector on the host — every rescoring, every exhaustive scan and
    /// [`Self::score_as_stored`] call it, so a row carries the same bits
    /// whichever of them read it (a Jaccard kernel can leave `[0, 1]` on
    /// vectors with negative components).
    ///
    /// # Invariant
    ///
    /// This method intentionally uses the metric's exact kernels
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
        self.metric.calculate(query, vector)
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
        let walked = self.search_live(&inner, query, Cut::At(fetch), needed, ef_search);
        drop(inner);
        walked.rows
    }

    /// What `cut` keeps of the rows a walk `ef_search` wide finds, walked again only when nodes a
    /// delete or an upsert left behind leave fewer than `needed`
    /// ([`walked_past_unmapped`]).
    fn search_live(
        &self,
        inner: &NativeHnswInner,
        query: &[f32],
        cut: Cut,
        needed: usize,
        ef_search: usize,
    ) -> Walked {
        let sure = Sure::of(cut.k());
        let walk = |ef| inner.search_admitted(query, cut, sure, ef, |node| self.is_live(node));
        self.walked(&walked_past_unmapped(
            walk(ef_search),
            needed,
            ef_search,
            walk,
        ))
    }

    /// Whether `node` holds the vector of an id: a delete or an upsert leaves the old
    /// node in the graph, and only the graph.
    fn is_live(&self, node: usize) -> bool {
        self.mappings.get_id(node).is_some()
    }

    /// The rows of the nodes `found`. A node that lost its id since the walk is dropped.
    pub(super) fn walked(&self, found: &Admitted) -> Walked {
        let row = |&(node, score): &(usize, f32)| {
            let id = self.mappings.get_id(node)?;
            Some(ScoredResult::new(id, score))
        };
        Walked {
            rows: found.nodes.iter().filter_map(row).collect(),
            cut: found.reached,
        }
    }

    /// Raw HNSW graph search with a literal `ef_search` budget.
    ///
    /// Bypasses both [`SearchQuality`] ef scaling (`ef_search_for_scale`) and
    /// the scoring on stored vectors. The `ef_search` value is passed verbatim to the
    /// graph traversal — useful for reproducible ANN benchmarks (e.g. SIFT1M)
    /// that need to compare plain-HNSW numbers across implementations
    /// (HNSWlib, Faiss, etc.) without VelesDB's production quality-adapter
    /// layering the ef budget.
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
    /// A walk that finds fewer than `k` rows of the bitmap runs once more, twice as
    /// wide (10,000 at most).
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
        let sure = Sure::of(k);
        self.search_bitmap(query, k, sure, quality, allowed_ids, BitmapSearch::Walk)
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
                let pool = crate::fusion::candidate_depth(k, crate::fusion::RERANK_OVERSAMPLING);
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
    /// its rows. A rescoring runs on the device it names.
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
                Ok(self.rows_read_past_tied_cut(query, fetch, needed, quality, device))
            }
            IndexRowScores::Graph => Ok(self.graph_candidates(query, quality, fetch, needed)),
            // `Perfect` and an index small enough to scan.
            IndexRowScores::Arena | IndexRowScores::Bitmap => Ok(self.scan_every_row(query, fetch)),
        }
    }

    /// The candidates of a search that scores its rows itself — a
    /// product-quantized collection scores a row on its code — and whether
    /// the rows it does not score are still owed the score of their stored
    /// vector.
    ///
    /// Where a default search would score on their stored vectors the rows
    /// its walk read, the rows come with the graph's score and the stored
    /// score is owed to those the caller does not score itself: the caller's
    /// score would otherwise replace one just computed. Under an exhaustive
    /// scan, or where the index returns the graph's score anyway, the rows
    /// come as the default search returns them and nothing is owed.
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
        let scorer = self.row_scores(NativeSearch::Automatic, quality, fetch);
        if matches!(scorer, IndexRowScores::Rerank { .. }) {
            return Ok((self.graph_candidates(query, quality, fetch, needed), true));
        }
        let rows = self.search_with_quality_needing(query, fetch, needed, quality)?;
        Ok((rows, false))
    }

    /// The `fetch` nearest rows the graph walk of `quality` finds, graph-scored,
    /// best first.
    pub(super) fn graph_candidates(
        &self,
        query: &[f32],
        quality: SearchQuality,
        fetch: usize,
        needed: usize,
    ) -> Vec<ScoredResult> {
        self.graph_walk(query, quality, Cut::At(fetch), needed, fetch)
            .rows
    }

    /// What `cut` keeps of the rows the graph walk of `quality` finds, graph-scored:
    /// `Adaptive` and `AutoTune` by their two-phase walk, every other quality at the
    /// `ef_search` it gives the page. The walk is `least` wide at least.
    pub(super) fn graph_walk(
        &self,
        query: &[f32],
        quality: SearchQuality,
        cut: Cut,
        needed: usize,
        least: usize,
    ) -> Walked {
        let (ef_search, max_ef) = self.widths(quality, cut.k());
        let ef_search = ef_search.max(least);
        match max_ef {
            Some(max_ef) => self.search_adaptive(query, cut, needed, (ef_search, max_ef)),
            None => self.search_live(&self.inner.read(), query, cut, needed, ef_search),
        }
    }

    /// How wide the first walk of `quality` for a page of `fetch` rows is, and how wide
    /// the second gets where there is one.
    pub(super) fn widths(&self, quality: SearchQuality, fetch: usize) -> (usize, Option<usize>) {
        match quality {
            SearchQuality::Adaptive { min_ef, max_ef } => (min_ef.max(fetch), Some(max_ef)),
            SearchQuality::AutoTune => {
                let (min_ef, max_ef) =
                    crate::index::hnsw::auto_ef::auto_ef_range(self.len(), self.dimension, fetch);
                (min_ef, Some(max_ef))
            }
            _ => (quality.ef_search_for_scale(fetch, self.len()), None),
        }
    }

    /// Two-phase adaptive search: a walk `min_ef` wide, then one twice as wide when
    /// the first is not enough.
    ///
    /// The rows of a hard query are scattered ([`should_escalate`]): the walk widens,
    /// to `max_ef` at most. So it does when nodes a delete or an upsert left behind
    /// leave fewer than `needed` rows, whatever `max_ef`.
    ///
    /// The wider walk resumes the first (visited set and frontier carried over)
    /// rather than restart, except on the device and for a search by codes, which
    /// keep no state to resume. `tests/adaptive_resume_evals.rs` asserts that it
    /// saves at least a tenth of the distances.
    // One read guard spans both phases: locking again through `search_hnsw_only`
    // would be a recursive `read()` on a parking_lot `RwLock`, which can deadlock
    // behind a queued writer.
    #[expect(clippy::significant_drop_tightening)]
    fn search_adaptive(
        &self,
        query: &[f32],
        cut: Cut,
        needed: usize,
        (min_ef, max_ef): (usize, usize),
    ) -> Walked {
        let inner = self.inner.read();
        let is_live = |node| self.is_live(node);
        let sure = Sure::of(cut.k());
        let first_sure = sure.or_asked_again_below(needed);
        let (first, resume) = inner.search_resumable(query, cut, first_sure, min_ef, is_live);
        let walked = self.walked(&first);
        let ef = if first.lacks(needed) {
            width_past_unmapped(min_ef)
        } else if self.are_scattered(&walked.rows) {
            min_ef.saturating_mul(2).min(max_ef)
        } else {
            min_ef
        };
        if ef <= min_ef {
            return walked;
        }
        let walk = |ef| inner.search_admitted(query, cut, sure, ef, is_live);
        let wider = match resume {
            Some(state) => inner.resume_search(state, query, cut, ef, is_live),
            None => walk(ef),
        };
        self.walked(&walked_past_unmapped(wider, needed, ef, walk))
    }

    /// Whether the scores of `rows`, the best first, mark a hard query.
    pub(super) fn are_scattered(&self, rows: &[ScoredResult]) -> bool {
        match rows {
            [first, .., last] => should_escalate(self.metric, first.score, last.score),
            _ => false,
        }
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
fn should_escalate(metric: DistanceMetric, first: f32, last: f32) -> bool {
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
