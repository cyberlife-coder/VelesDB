//! GraphFirst anchor-id prefiltering for SELECT graph predicates.
//!
//! A `MATCH (...)` predicate that is AND-required by the WHERE clause admits
//! only rows whose id is in the predicate's anchor set. Evaluating those
//! predicates FIRST turns hybrid retrieval exhaustive:
//!
//! - **NEAR + MATCH**: selective anchor sets are scored exactly against the
//!   query vector (provably exhaustive); large ones become a `RoaringBitmap`
//!   pushed into filtered HNSW — either way the top-k is found *within* the
//!   graph matches instead of hoping they appear inside a bounded over-fetch
//!   window.
//! - **Unranked + MATCH**: the anchor set IS the candidate set — hydrate it
//!   directly instead of scanning a `MAX_LIMIT` window.
//! - **Sparse + MATCH**: the anchor set feeds the sparse index's per-id
//!   filter, so the fetch is exact at `limit` (see `hybrid_sparse.rs`).
//!
//! Predicates under `OR`/`NOT` are not required and contribute no prefilter:
//! a `NEAR` judges its rows by them as it finds them (`graph_judge.rs`), the
//! other shapes keep the post-filter execution. The exact WHERE post-filter
//! always runs afterwards (with the warmed predicate cache, so anchor sets are
//! never evaluated twice).

use super::graph_judge::{judged_depth, GraphJudge};
use super::where_eval::GraphMatchEvalCache;
use crate::collection::search::index_read::IndexRead;
use crate::collection::search::live::Nearest;
use crate::collection::search::query::QuerySearchOptions;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::index::hnsw::index::IndexRowScores;
use crate::point::SearchResult;
use crate::velesql::{Condition, FilterStrategy, GraphMatchPredicate};
use std::collections::HashSet;

/// How many anchor ids are hydrated per `get` batch on the unranked path.
const ANCHOR_HYDRATION_CHUNK: usize = 1024;

/// Anchor sets up to this size are scored exactly against the query vector
/// (exhaustive); larger sets fall back to the bitmap-filtered HNSW path.
/// Matches the order of magnitude of the GraphFirst scan cap.
const ANCHORED_EXACT_SCORE_MAX: usize = 10_000;

/// The fetch selects its scorer by the number of MATCH anchors, including
/// graph nodes without embeddings. The ordered scan already holds these ids.
fn anchors_use_bitmap(count: usize) -> bool {
    count > ANCHORED_EXACT_SCORE_MAX
}

/// Every scan candidate already belongs to MATCH. Only its u32 representation
/// and an optional indexed metadata restriction can remove it from the native bitmap.
pub(super) struct OrderedAnchors {
    indexed: Option<roaring::RoaringBitmap>,
    #[cfg(any(feature = "gpu", test))]
    filter: Option<crate::filter::Filter>,
}

impl OrderedAnchors {
    pub(super) fn in_native_bitmap(&self, id: u64) -> bool {
        u32::try_from(id).is_ok_and(|id| {
            self.indexed
                .as_ref()
                .is_none_or(|bitmap| bitmap.contains(id))
        })
    }
}

/// Whether a row, its id and payload given, is one a search may return.
type RowJudge<'a> = dyn Fn(u64, Option<&serde_json::Value>) -> bool + 'a;

/// What an anchored search admits its anchors by, beside being anchors.
#[derive(Clone, Copy)]
struct AnchorFilter<'a> {
    /// The metadata conditions of the WHERE.
    metadata: Option<&'a crate::filter::Filter>,
    /// The whole WHERE, when a graph predicate of it is not required.
    judge: Option<&'a RowJudge<'a>>,
}

impl<'a> AnchorFilter<'a> {
    /// The anchors `metadata` matches.
    fn by_metadata(metadata: Option<&'a crate::filter::Filter>) -> Self {
        Self {
            metadata,
            judge: None,
        }
    }

    fn admits(&self, id: u64, payload: Option<&serde_json::Value>) -> bool {
        self.metadata.is_none_or(|f| f.matches_point(id, payload))
            && self.judge.is_none_or(|judge| judge(id, payload))
    }
}

/// Whether `cond` holds a graph predicate under `OR` or `NOT` beside the
/// required ones: a row within the anchors may still fail it, so a fetch
/// within them keeps the over-fetch window until the `WHERE` is evaluated.
pub(super) fn has_residual_graph_predicate(cond: &Condition) -> bool {
    let mut all = Vec::new();
    Collection::collect_graph_match_predicates(cond, &mut all);
    collect_required_graph_predicates(cond).len() < all.len()
}

/// Collects graph predicates that are AND-required by `cond`: every result
/// row must satisfy them. Predicates under `Or`/`Not` are skipped (a row may
/// match without them).
pub(super) fn collect_required_graph_predicates(cond: &Condition) -> Vec<&GraphMatchPredicate> {
    let mut out = Vec::new();
    collect_required(cond, &mut out);
    out
}

fn collect_required<'a>(cond: &'a Condition, out: &mut Vec<&'a GraphMatchPredicate>) {
    match cond {
        Condition::GraphMatch(predicate) => out.push(predicate),
        Condition::And(left, right) => {
            collect_required(left, out);
            collect_required(right, out);
        }
        Condition::Group(inner) => collect_required(inner, out),
        _ => {}
    }
}

impl Collection {
    /// Evaluates the AND-required graph predicates of `cond` and returns the
    /// intersection of their anchor sets, warming `cache` so the exact WHERE
    /// post-filter reuses the same sets without re-running the traversals.
    ///
    /// Returns `Ok(None)` when no predicate is AND-required (nothing to
    /// prefilter with). An empty set is meaningful: the query provably has
    /// no results.
    pub(super) fn compute_required_anchor_ids(
        &self,
        cond: &Condition,
        params: &std::collections::HashMap<String, serde_json::Value>,
        cache: &mut GraphMatchEvalCache,
    ) -> Result<Option<HashSet<u64>>> {
        let predicates = collect_required_graph_predicates(cond);
        let Some((first, rest)) = predicates.split_first() else {
            return Ok(None);
        };
        // No storage guard is held at this dispatch level — the nested MATCH
        // traversal acquires its own guards (`guards: None`).
        let mut anchors = cache.get_or_compute(self, first, params, None)?.clone();
        for predicate in rest {
            if anchors.is_empty() {
                break;
            }
            let ids = cache.get_or_compute(self, predicate, params, None)?;
            anchors.retain(|id| ids.contains(id));
        }
        Ok(Some(anchors))
    }

    /// Anchored NEAR: returns the top-`limit` vector neighbors *within* the
    /// anchor set.
    ///
    /// Selective anchor sets (≤ [`ANCHORED_EXACT_SCORE_MAX`]) are scored
    /// exactly — every anchor's vector is hydrated and ranked, so retrieval
    /// is provably exhaustive (the HNSW bitmap mechanism only post-filters a
    /// bounded candidate pool and can miss anchors ranked far from the
    /// query). Larger anchor sets use the bitmap path with adaptive retry:
    /// at that density the window bias is negligible and exact scoring
    /// would cost more than it saves. The bitmap path reads the index as
    /// the query's search options say ([`Collection::index_read`]); the
    /// exact path scores every anchor, which no quality can improve on.
    pub(crate) fn search_near_with_anchor_ids(
        &self,
        vector: &[f32],
        anchor_ids: &HashSet<u64>,
        filter_condition: Option<&Condition>,
        limit: usize,
        opts: &QuerySearchOptions,
    ) -> Result<Vec<SearchResult>> {
        let metadata_filter = Self::postfilter_metadata(filter_condition, false);
        self.search_near_within_anchors(vector, anchor_ids, metadata_filter.as_ref(), limit, opts)
    }

    /// [`Self::search_near_with_anchor_ids`] admitting the anchors by the
    /// whole WHERE, `judge`, whose metadata conditions `filter_condition`
    /// holds.
    ///
    /// # Errors
    ///
    /// As [`Self::search_near_within_anchors`].
    pub(super) fn search_judged_anchors(
        &self,
        vector: &[f32],
        anchor_ids: &HashSet<u64>,
        filter_condition: Option<&Condition>,
        judge: &GraphJudge<'_>,
        limit: usize,
        opts: &QuerySearchOptions,
    ) -> Result<Vec<SearchResult>> {
        let metadata = Self::postfilter_metadata(filter_condition, false);
        let judge = |id: u64, payload: Option<&serde_json::Value>| judge.admits(id, payload);
        let filter = AnchorFilter {
            metadata: metadata.as_ref(),
            judge: Some(&judge),
        };
        self.search_filtered_anchors(vector, anchor_ids, filter, limit, opts)
    }

    /// [`Self::search_near_with_anchor_ids`] admitting the anchors by a
    /// payload `filter` already lowered: the top-`limit` vector neighbors
    /// among the anchors it matches.
    ///
    /// # Errors
    ///
    /// Returns an error if the query vector dimension doesn't match.
    pub(crate) fn search_near_within_anchors(
        &self,
        vector: &[f32],
        anchor_ids: &HashSet<u64>,
        filter: Option<&crate::filter::Filter>,
        limit: usize,
        opts: &QuerySearchOptions,
    ) -> Result<Vec<SearchResult>> {
        let filter = AnchorFilter::by_metadata(filter);
        self.search_filtered_anchors(vector, anchor_ids, filter, limit, opts)
    }

    fn search_filtered_anchors(
        &self,
        vector: &[f32],
        anchor_ids: &HashSet<u64>,
        filter: AnchorFilter<'_>,
        limit: usize,
        opts: &QuerySearchOptions,
    ) -> Result<Vec<SearchResult>> {
        // The anchors are the read's prefilter bitmap
        // (`executed_filter_strategy`): scored exactly while few — none
        // answers the read with no row — else the index search restricted
        // to them, which records its own fallback to the filter-first scan.
        let exact = !anchors_use_bitmap(anchor_ids.len());
        opts.record_executed_strategy(if exact {
            FilterStrategy::PreFilterExact
        } else {
            FilterStrategy::PreFilter
        });
        if anchor_ids.is_empty() {
            return Ok(Vec::new());
        }
        let metric = self.validate_query_and_read_metric(vector)?;
        // Both branches read the options: the exact one scores every anchor,
        // which meets any quality, and still refuses a `perfect` over the cap.
        let read = self.index_read(opts)?;
        if exact {
            return Ok(self.score_anchors_exact(
                vector,
                anchor_ids,
                filter,
                limit,
                read.scan_row_scores(&self.storage.index),
            ));
        }
        let want =
            Nearest::rows(vector, metric, limit).recording(opts.executed_strategy_probe.as_deref());
        let bitmap = self.anchor_bitmap(anchor_ids, filter.metadata);
        self.read_anchor_bitmap(want, &bitmap, filter, read)
    }

    /// The anchors as a bitmap, narrowed by what `metadata_filter`'s
    /// secondary indexes match.
    fn anchor_bitmap(
        &self,
        anchor_ids: &HashSet<u64>,
        metadata_filter: Option<&crate::filter::Filter>,
    ) -> roaring::RoaringBitmap {
        let indexed = metadata_filter.and_then(|filter| self.build_prefilter_bitmap(filter));
        Self::bitmap_for_anchors(anchor_ids.iter().copied(), indexed.as_ref())
    }

    pub(super) fn ordered_anchors(
        &self,
        count: usize,
        condition: Option<&Condition>,
    ) -> Option<OrderedAnchors> {
        if !anchors_use_bitmap(count) {
            return None;
        }
        let filter = Self::postfilter_metadata(condition, false);
        let indexed = filter.as_ref().and_then(|f| self.build_prefilter_bitmap(f));
        Some(OrderedAnchors {
            indexed,
            #[cfg(any(feature = "gpu", test))]
            filter,
        })
    }

    fn bitmap_for_anchors(
        ids: impl Iterator<Item = u64>,
        indexed: Option<&roaring::RoaringBitmap>,
    ) -> roaring::RoaringBitmap {
        let mut bitmap: roaring::RoaringBitmap =
            ids.filter_map(|id| u32::try_from(id).ok()).collect();
        if let Some(metadata) = indexed {
            bitmap &= metadata;
        }
        bitmap
    }

    /// Project the native anchored read, sharing the ordered scan's resolved
    /// MATCH candidates and metadata lookup. Only this index read needs the
    /// full u32 bitmap; CPU row scoring can test membership on its current id.
    #[cfg(any(feature = "gpu", test))]
    pub(super) fn ordered_anchor_hits(
        &self,
        ids: &[u64],
        anchors: &OrderedAnchors,
        vector: &[f32],
        limit: usize,
        metric: crate::DistanceMetric,
        read: IndexRead,
    ) -> Result<Vec<crate::scored_result::ScoredResult>> {
        let bitmap = Self::bitmap_for_anchors(ids.iter().copied(), anchors.indexed.as_ref());
        let want = Nearest::rows(vector, metric, limit);
        let filter = AnchorFilter::by_metadata(anchors.filter.as_ref());
        self.read_anchor_bitmap(want, &bitmap, filter, read)
    }

    /// `want`'s nearest anchors: the index search restricted to `bitmap`,
    /// each candidate judged by the anchors and `filter`.
    fn read_anchor_bitmap<T: super::super::live::LiveHit>(
        &self,
        want: Nearest<'_>,
        bitmap: &roaring::RoaringBitmap,
        filter: AnchorFilter<'_>,
        read: IndexRead,
    ) -> Result<Vec<T>> {
        let (vector, metric, limit) = (want.query, want.metric, want.k);
        // Residual (non-indexed) metadata conditions are applied after the
        // fetch — oversample for them; pure graph prefilters need no slack.
        let wanted = filter.judge.map_or(limit, |_| judged_depth(limit));
        let candidates_k = filter
            .metadata
            .map_or(wanted, |f| {
                super::super::vector_filter::compute_oversampled_k(
                    wanted,
                    f,
                    Some(&self.get_stats()),
                )
            })
            .min(super::MAX_LIMIT);
        // The pending points get the same restriction as the index: the
        // anchors (narrowed by the indexed metadata), and the residual
        // conditions the nearest live rows are judged by below.
        let restriction = crate::collection::search::pending::PendingRestriction::within(bitmap)
            .post_filtered_if(filter.metadata.is_some() || filter.judge.is_some());
        // The anchors judge every candidate too: an index search passes an id
        // no bitmap can hold unread. The search reaches the bitmap's members
        // alone: an answer holding every stored one settles the read, however
        // short, and an exact scan scores them alone.
        let accept = |id: u64, payload: Option<&serde_json::Value>| {
            u32::try_from(id).is_ok_and(|id| bitmap.contains(id)) && filter.admits(id, payload)
        };
        let want = want
            .asking(candidates_k)
            .within(bitmap)
            .scored_by(read.row_scores(&self.storage.index, true));
        self.nearest_live_where(&want, accept, |n| {
            self.search_merging_pending(vector, n, metric, restriction, |m| {
                read.nearest(&self.storage.index, vector, m, Some(bitmap))
            })
        })
    }

    /// Exact anchored scoring: hydrates every anchor, applies `filter`,
    /// scores against `query`, and returns the polarity-sorted top-`limit`,
    /// each row with the score `source` names. Exhaustive by construction.
    fn score_anchors_exact(
        &self,
        query: &[f32],
        anchor_ids: &HashSet<u64>,
        filter: AnchorFilter<'_>,
        limit: usize,
        source: IndexRowScores,
    ) -> Vec<SearchResult> {
        let mut ids: Vec<u64> = anchor_ids.iter().copied().collect();
        ids.sort_unstable();

        let mut rows = Vec::new();
        for chunk in ids.chunks(ANCHOR_HYDRATION_CHUNK) {
            for point in self.get(chunk).into_iter().flatten() {
                if !filter.admits(point.id, point.payload.as_ref()) {
                    continue;
                }
                // The score the bitmap walk of a larger anchor set gives the
                // row: its vector in the form the index stores it. A
                // length-mismatched vector can't be rows against `query`;
                // skip it rather than fabricate a score.
                let index = &self.storage.index;
                let Some(score) = index.near_score_as_stored(query, &point.vector) else {
                    continue;
                };
                rows.push(SearchResult::new(point, score));
            }
        }
        if source == IndexRowScores::Graph {
            self.score_rows_by_graph(query, &mut rows);
        }
        let higher_is_better = self.storage.config.read().metric.higher_is_better();
        rows.sort_unstable_by(|a, b| {
            crate::distance::rank_scores(a.score, b.score, higher_is_better)
                .then(a.point.id.cmp(&b.point.id))
        });
        rows.truncate(limit);
        crate::collection::search::tag_vector_component_scores(&mut rows);
        rows
    }

    /// Anchored unranked fetch: hydrates the anchor set in deterministic
    /// (ascending id) order, applies the full WHERE per candidate, and stops
    /// at `limit` — replacing the `MAX_LIMIT` scan window with an exact,
    /// exhaustive fetch (the anchors are the only possible matches).
    pub(super) fn fetch_anchor_candidates(
        &self,
        anchor_ids: &HashSet<u64>,
        cond: &Condition,
        params: &std::collections::HashMap<String, serde_json::Value>,
        cache: &mut GraphMatchEvalCache,
        limit: usize,
    ) -> Result<Vec<SearchResult>> {
        let mut ids: Vec<u64> = anchor_ids.iter().copied().collect();
        ids.sort_unstable();

        let mut results = Vec::new();
        for chunk in ids.chunks(ANCHOR_HYDRATION_CHUNK) {
            for point in self.get(chunk).into_iter().flatten() {
                if results.len() >= limit {
                    return Ok(results);
                }
                let passes = self.evaluate_where_condition_for_record(
                    cond,
                    point.id,
                    point.payload.as_ref(),
                    Some(&point.vector),
                    params,
                    cache,
                    None,
                )?;
                if passes {
                    results.push(SearchResult::new(
                        point,
                        crate::velesql::METADATA_MATCH_SCORE,
                    ));
                }
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
#[path = "graph_prefilter_tests.rs"]
mod tests;

#[cfg(all(test, feature = "persistence"))]
#[path = "graph_prefilter_strategy_tests.rs"]
mod strategy_tests;
