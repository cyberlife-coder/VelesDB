//! When a filter's rows are a known, small set, a `NEAR` scores every one of
//! them exactly and walks no graph: the read is then one ranking, whatever
//! its page. The planner's own exact-scan rule says what is small
//! ([`decide_filter_strategy`]); a secondary index says which rows they are.

use super::pending::PendingSnapshot;
use super::vector_filter::SearchBitmap;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::filter::Filter;
use crate::index::hnsw::index::IndexRowScores;
use crate::point::SearchResult;
use crate::scored_result::ScoredResult;
use crate::velesql::{decide_filter_strategy, FilterDecisionMode, FilterStrategy};
use rustc_hash::FxHashMap;

impl Collection {
    /// The planner's strategy for the measured selectivity of `bitmap`.
    pub(super) fn bitmap_strategy(&self, bitmap: &roaring::RoaringBitmap) -> FilterStrategy {
        let selectivity =
            super::vector::estimate_real_selectivity(bitmap, self.storage.index.len());
        decide_filter_strategy(selectivity, FilterDecisionMode::Exact, None)
    }

    /// The bitmap of `filter`'s rows when an index names them and they are
    /// few enough to score exactly rather than walk the graph for.
    fn exactly_scored_bitmap(&self, filter: &Filter) -> Option<roaring::RoaringBitmap> {
        self.build_prefilter_bitmap(filter)
            .filter(|bitmap| self.bitmap_strategy(bitmap) == FilterStrategy::PreFilterExact)
    }

    /// The `k` nearest live rows `filter` matches when an index names its
    /// rows and they are few enough to score exactly; `None` otherwise.
    pub(super) fn exactly_scored(
        &self,
        query: &[f32],
        k: usize,
        filter: Option<&Filter>,
    ) -> Result<Option<Vec<SearchResult>>> {
        let Some((filter, bitmap)) =
            filter.and_then(|filter| Some((filter, self.exactly_scored_bitmap(filter)?)))
        else {
            return Ok(None);
        };
        let opts = crate::collection::search::query::QuerySearchOptions::default();
        let bitmap = SearchBitmap::Prepared(Some(&bitmap));
        self.search_projected_with_filter(query, k, 1, filter, &opts, bitmap)
            .map(Some)
    }

    /// `rows`, each with the score the graph gives it; one written and not
    /// indexed yet, or written since `snapshot`, keeps its stored vector's, as
    /// a merge gives it. `snapshot` was taken before `rows` were read.
    pub(super) fn scored_by_graph(
        &self,
        query: &[f32],
        rows: Vec<ScoredResult>,
        snapshot: &PendingSnapshot,
    ) -> Vec<ScoredResult> {
        let index = &self.storage.index;
        let mut by_graph = rows.clone();
        index.score_admitted_rows(query, &mut by_graph, IndexRowScores::Graph);
        let unsettled = self.unsettled_since(snapshot);
        rows.into_iter()
            .zip(by_graph)
            .map(|(stored, graph)| if unsettled(stored.id) { stored } else { graph })
            .collect()
    }

    /// [`Self::scored_by_graph`] on hydrated rows, their order kept.
    pub(super) fn score_rows_by_graph(
        &self,
        query: &[f32],
        rows: &mut [SearchResult],
        snapshot: &PendingSnapshot,
    ) {
        let hits = rows
            .iter()
            .map(|row| ScoredResult::new(row.point.id, row.score))
            .collect();
        let by_graph: FxHashMap<u64, f32> = self
            .scored_by_graph(query, hits, snapshot)
            .into_iter()
            .map(Into::into)
            .collect();
        for row in rows {
            if let Some(&score) = by_graph.get(&row.point.id) {
                row.score = score;
            }
        }
    }
}
