//! Filter selectivity estimation and filtered search dispatch.
//!
//! Extracted from `vector.rs` to reduce NLOC.

// Reason: Numeric casts in selectivity estimation are intentional:
// - usize->f64 for selectivity ratios: values are small counts
// - f64->usize for oversampled k: saturating, then clamped to [k+10, max(k+10, 10_000)]
#![allow(clippy::cast_precision_loss)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_sign_loss)]

use crate::collection::search::live::{LiveHit, Nearest, MAX_ASK};
use crate::collection::search::pending::PendingRestriction;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::SearchResult;
use crate::scored_result::ScoredResult;
use crate::velesql::FilterStrategy;

/// An ordered query already looked for this filter's bitmap while planning.
pub(super) enum SearchBitmap<'a> {
    Lookup,
    Prepared(Option<&'a roaring::RoaringBitmap>),
}

impl<'a> SearchBitmap<'a> {
    pub(super) fn resolve(
        self,
        col: &Collection,
        filter: &crate::filter::Filter,
    ) -> Option<std::borrow::Cow<'a, roaring::RoaringBitmap>> {
        match self {
            Self::Lookup => col
                .build_prefilter_bitmap(filter)
                .map(std::borrow::Cow::Owned),
            Self::Prepared(bitmap) => bitmap.map(std::borrow::Cow::Borrowed),
        }
    }
}

/// How a filtered search asks the index for its candidates, chosen once from
/// the filter's prefilter bitmap and the statement's options.
#[derive(Clone, Copy)]
enum FilteredIndexSearch<'b> {
    /// No bitmap, or one too unselective to restrict by: the unrestricted
    /// search, every candidate post-filtered.
    PostFilter,
    /// An exact scan of the bitmap's points.
    BitmapScan(&'b roaring::RoaringBitmap),
    /// The HNSW search restricted to the bitmap's points.
    BitmapHnsw(&'b roaring::RoaringBitmap),
}

impl<'b> FilteredIndexSearch<'b> {
    /// `want`, its index search restricted as this one is: a bitmap path
    /// reaches the bitmap's members alone, the post-filter path every stored
    /// vector.
    fn restrict<'q>(self, want: Nearest<'q>) -> Nearest<'q>
    where
        'b: 'q,
    {
        match self {
            Self::PostFilter => want,
            Self::BitmapScan(bitmap) | Self::BitmapHnsw(bitmap) => want.within(bitmap),
        }
    }

    /// The index search this one runs under a `rerank` option.
    fn native(self, rerank: Option<bool>) -> crate::index::hnsw::index::NativeSearch {
        use crate::index::hnsw::index::NativeSearch;
        match self {
            Self::PostFilter => NativeSearch::of(rerank),
            Self::BitmapScan(_) => NativeSearch::within_bitmap(rerank, true),
            Self::BitmapHnsw(_) => NativeSearch::within_bitmap(rerank, false),
        }
    }

    /// What `EXPLAIN ANALYZE` reports of it.
    fn strategy(self) -> FilterStrategy {
        match self {
            Self::PostFilter => FilterStrategy::PostFilter,
            Self::BitmapScan(_) => FilterStrategy::PreFilterExact,
            Self::BitmapHnsw(_) => FilterStrategy::PreFilter,
        }
    }
}

/// How many rows its filter matches a filtered search asks for: the page's
/// `limit` rows times the planner's `over_fetch` for the filter.
///
/// Not a [`crate::fusion::candidate_depth`]: the search asks the index for
/// these rows divided by the filter's selectivity
/// ([`compute_oversampled_k`]), so a floor of 100 rows here would be
/// multiplied twice, and a ten-row page under an ordinary equality filter
/// would read the oversampling's whole cap. Every row carries its own
/// vector's score, and a read short of its page asks for more
/// (`collection/search/live.rs`), so the depth sets the first ask alone.
fn filtered_search_depth(limit: usize, over_fetch: usize) -> usize {
    limit.saturating_mul(over_fetch).min(MAX_ASK)
}

impl Collection {
    /// Searches with metadata filtering AND quality options from a WITH clause.
    ///
    /// The `k` nearest live rows the filter matches, or every one of them
    /// when fewer than `k` do ([`Self::search_projected_with_filter`]).
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the collection.
    pub(crate) fn search_with_filter_and_opts(
        &self,
        query: &[f32],
        k: usize,
        filter: &crate::filter::Filter,
        opts: &crate::collection::search::query::QuerySearchOptions,
    ) -> Result<Vec<SearchResult>> {
        self.search_projected_with_filter(query, k, 1, filter, opts, SearchBitmap::Lookup)
    }

    /// The one filtered vector search: the `k` nearest live rows `filter`
    /// matches, or every one of them when fewer than `k` do.
    ///
    /// Rows an index names, few enough by the planner's exact-scan rule
    /// ([`Self::bitmap_strategy`]), are all scored exactly, with no graph
    /// walk: the read is one ranking whatever its `k`. Any other filter
    /// walks the graph — within its bitmap when it has one — asked first for
    /// as many candidates as the filter's selectivity calls for `k` times
    /// the planner's `over_fetch`, then for more until the page is full or
    /// every reachable vector read (`collection/search/live.rs`). An explicit
    /// `ef_search` sets the walk's quality, never how many rows come back.
    ///
    /// The filter re-matches every candidate even on the bitmap paths: the
    /// prefilter bitmap can be a SUPERSET of the true matches (non-indexed
    /// conditions, mirror false positives), and the post-filter path merges
    /// every pending point unfiltered (see `pending.rs`) — skipping it would
    /// return false positives.
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the
    /// collection, or the options ask for a `Perfect` search the collection
    /// is too large for.
    pub(super) fn search_projected_with_filter<T: LiveHit>(
        &self,
        query: &[f32],
        k: usize,
        over_fetch: usize,
        filter: &crate::filter::Filter,
        opts: &crate::collection::search::query::QuerySearchOptions,
        prepared: SearchBitmap<'_>,
    ) -> Result<Vec<T>> {
        let metric = self.validate_query_and_read_metric(query)?;
        let quality = opts.resolved_quality(self.runtime_search_quality());
        // Parity item E: gate Perfect-mode over-cap before any index dispatch
        // so a filtered `WITH (mode='perfect')` query cannot trigger an
        // unbounded brute-force scan, matching the unfiltered entry points.
        if opts.has_quality_overrides() {
            self.enforce_perfect_mode_limit(quality)?;
        }

        let bitmap = prepared.resolve(self, filter);
        let search = self.filtered_index_search(bitmap.as_deref(), opts);
        opts.record_executed_strategy(search.strategy());
        let depth = filtered_search_depth(k, over_fetch);
        let budget = self.first_ask(search, depth, filter, opts);
        let index = &self.storage.index;
        let scorer = index.row_scores(search.native(opts.force_rerank), quality, index.len());
        let want = search.restrict(Nearest::judging(query, metric, k, budget).scored_by(scorer));
        self.nearest_live_where(
            &want,
            |id, payload| filter.matches_point(id, payload),
            |n| self.run_filtered_index_search(search, query, n, quality, metric, opts),
        )
    }

    /// How many candidates a filtered search first asks the index for, to
    /// find `depth` rows the filter matches: every member of a bitmap it
    /// scans, else the filter's oversampling. A search without quality
    /// options reads no statistics, which may cost a full `analyze()` on a
    /// cold cache, and estimates by the filter's structure alone.
    fn first_ask(
        &self,
        search: FilteredIndexSearch<'_>,
        depth: usize,
        filter: &crate::filter::Filter,
        opts: &crate::collection::search::query::QuerySearchOptions,
    ) -> usize {
        if let FilteredIndexSearch::BitmapScan(bitmap) = search {
            return usize::try_from(bitmap.len()).unwrap_or(usize::MAX);
        }
        let stats = opts.has_quality_overrides().then(|| self.get_stats());
        compute_oversampled_k(depth, filter, stats.as_deref())
    }

    /// [`Self::search_with_filter_and_opts`] for callers that carry a bare
    /// [`SearchQuality`](crate::SearchQuality) rather than a parsed `WITH`
    /// clause — the read gate's filtered leaf (`run_dense`), which maps an
    /// `ef` override to `Custom` before calling. Building the options here
    /// keeps `QuerySearchOptions` construction inside this module; the
    /// recorded-strategy probe stays `None` outside the query pipeline.
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match the
    /// collection, or the [`SearchQuality::Perfect`](crate::SearchQuality)
    /// guard rail fires.
    pub(crate) fn search_with_quality_and_filter(
        &self,
        query: &[f32],
        k: usize,
        quality: crate::SearchQuality,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        let opts = crate::collection::search::query::QuerySearchOptions {
            quality: Some(quality),
            ..Default::default()
        };
        self.search_with_filter_and_opts(query, k, filter, &opts)
    }

    /// The scorer of a full-depth restricted search on this bitmap.
    pub(super) fn filtered_row_scores(
        &self,
        bitmap: &roaring::RoaringBitmap,
        opts: &crate::collection::search::query::QuerySearchOptions,
        quality: crate::SearchQuality,
    ) -> crate::index::hnsw::index::IndexRowScores {
        let search = self.filtered_index_search(Some(bitmap), opts);
        let index = &self.storage.index;
        index.row_scores(search.native(opts.force_rerank), quality, index.len())
    }

    /// The index search a filtered query runs given its prefilter bitmap, by
    /// the planner's rule on the bitmap's measured selectivity
    /// ([`Self::bitmap_strategy`]). A bitmap too unselective to restrict by
    /// is skipped only under quality options: the default search walks it.
    fn filtered_index_search<'b>(
        &self,
        bitmap: Option<&'b roaring::RoaringBitmap>,
        opts: &crate::collection::search::query::QuerySearchOptions,
    ) -> FilteredIndexSearch<'b> {
        let Some(bitmap) = bitmap else {
            return FilteredIndexSearch::PostFilter;
        };
        match self.bitmap_strategy(bitmap) {
            FilterStrategy::PreFilterExact => FilteredIndexSearch::BitmapScan(bitmap),
            FilterStrategy::PostFilter if opts.has_quality_overrides() => {
                FilteredIndexSearch::PostFilter
            }
            // Exact mode never emits `None`; if it ever did, the bitmap
            // path below is the shape that ran. Spelled out (no wildcard)
            // so a future `FilterStrategy` variant fails compilation here
            // and forces an explicit dispatch choice.
            FilterStrategy::PostFilter | FilterStrategy::PreFilter | FilterStrategy::None => {
                FilteredIndexSearch::BitmapHnsw(bitmap)
            }
        }
    }

    /// Asks the index for its `n` nearest candidates by `search` as the
    /// options of the statement make it ([`FilteredIndexSearch::native`]),
    /// the pending points merged under the matching restriction. Without
    /// quality options an unrestricted search is the default one
    /// ([`Self::search_ids_with_adc_if_pq`]).
    fn run_filtered_index_search(
        &self,
        search: FilteredIndexSearch<'_>,
        query: &[f32],
        n: usize,
        quality: crate::SearchQuality,
        metric: crate::DistanceMetric,
        opts: &crate::collection::search::query::QuerySearchOptions,
    ) -> Result<Vec<ScoredResult>> {
        let index = &self.storage.index;
        let rerank = opts.force_rerank;
        let native = search.native(rerank);
        match search {
            FilteredIndexSearch::PostFilter if !opts.has_quality_overrides() => self
                .search_ids_with_adc_if_pq(
                    query,
                    n,
                    quality,
                    PendingRestriction::post_filtered(),
                    opts.vector_score_source,
                ),
            FilteredIndexSearch::PostFilter => self.search_merging_pending(
                query,
                n,
                metric,
                PendingRestriction::post_filtered(),
                |m| index.search_as(query, m, quality, rerank),
            ),
            FilteredIndexSearch::BitmapScan(bitmap) => self.search_merging_pending(
                query,
                n,
                metric,
                PendingRestriction::within(bitmap).and_post_filtered(),
                |m| {
                    let scorer = index.row_scores(native, quality, index.len());
                    index.scan_bitmap(query, m, bitmap, scorer)
                },
            ),
            FilteredIndexSearch::BitmapHnsw(bitmap) => self.search_merging_pending(
                query,
                n,
                metric,
                PendingRestriction::within(bitmap).and_post_filtered(),
                |m| index.search_bitmap(query, m, quality, bitmap, native),
            ),
        }
    }
}

/// Maps an explicit `ef_search` value to a value-preserving `SearchQuality`.
///
/// Uses `Custom(ef)` so the exact budget is honored (the documented contract
/// for `WITH (ef_search = N)`), instead of snapping to a coarse named profile.
#[must_use]
pub(crate) fn ef_to_quality(ef_search: usize) -> crate::SearchQuality {
    crate::SearchQuality::Custom(ef_search)
}

/// The most candidates a filter's oversampling asks HNSW for beyond the
/// points wanted.
const OVERSAMPLE_CAP: usize = 10_000;

/// Computes the oversampled candidate count for filtered search.
///
/// `k / selectivity` candidates, so the filter leaves `k` of them, bounded to
/// `[k + 10, max(k + 10, 10_000)]`: the ceiling bounds the oversampling, never
/// the `k` points asked for — a search for more than 10 000 points whose
/// filter passes them all still finds `k`. The bounds stay ordered for any
/// `k`, so the clamp cannot panic.
pub(super) fn compute_oversampled_k(
    k: usize,
    filter: &crate::filter::Filter,
    stats: Option<&crate::collection::stats::CollectionStats>,
) -> usize {
    // Clamp to a tiny positive value so that a zero-selectivity filter (e.g. empty
    // IN clause) never produces NaN (0.0/0.0 when k=0) or Inf (k>0/0.0); the
    // float-to-int cast below saturates an infinite quotient to `usize::MAX`.
    let selectivity = stats
        .map_or_else(
            || estimate_filter_selectivity(filter),
            |s| s.estimate_runtime_filter_selectivity(filter),
        )
        .max(1e-9);
    let floor = k.saturating_add(10);
    let ceiling = OVERSAMPLE_CAP.max(floor);
    let wanted = (k as f64 / selectivity).ceil() as usize;
    wanted.clamp(floor, ceiling)
}

/// Heuristic selectivity estimate based on filter structure.
fn estimate_filter_selectivity(filter: &crate::filter::Filter) -> f64 {
    estimate_condition_selectivity(&filter.condition)
}

/// Structure-only fallback used when no [`CollectionStats`] is available
/// (raw search paths). Constants come from the shared
/// [`selectivity_defaults`](crate::collection::stats::selectivity_defaults)
/// table so this path cannot drift from the stats-backed one.
///
/// [`CollectionStats`]: crate::collection::stats::CollectionStats
fn estimate_condition_selectivity(cond: &crate::filter::Condition) -> f64 {
    use crate::collection::stats::selectivity_defaults as d;
    use crate::filter::Condition;
    match cond {
        Condition::Eq { .. } | Condition::IsNull { .. } => d::EQ,
        Condition::Gt { .. }
        | Condition::Gte { .. }
        | Condition::Lt { .. }
        | Condition::Lte { .. }
        | Condition::Contains { .. }
        | Condition::Like { .. }
        | Condition::ILike { .. }
        | Condition::ArrayContains { .. }
        | Condition::ArrayContainsAny { .. }
        | Condition::ArrayContainsAll { .. }
        | Condition::GeoDistance { .. }
        | Condition::GeoBbox { .. } => d::RANGE,
        Condition::In { values, .. } => {
            #[allow(clippy::cast_precision_loss)]
            let sel = values.len() as f64 * d::IN_PER_VALUE;
            sel.min(d::IN_CAP)
        }
        Condition::Neq { .. } | Condition::IsNotNull { .. } => d::NEGATION,
        Condition::And { conditions } => conditions
            .iter()
            .map(estimate_condition_selectivity)
            .product::<f64>()
            .max(d::FLOOR),
        Condition::Or { conditions } => conditions
            .iter()
            .map(estimate_condition_selectivity)
            .sum::<f64>()
            .min(1.0),
        Condition::Not { condition } => {
            (1.0 - estimate_condition_selectivity(condition)).max(d::FLOOR)
        }
    }
}
