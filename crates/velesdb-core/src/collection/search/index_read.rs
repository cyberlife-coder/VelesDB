//! The index read every dense stream runs with a query's search options.
//!
//! A `NEAR` reaches the HNSW index through several streams: alone, beside
//! a metadata filter, as the dense branch of a `NEAR` + text `MATCH`
//! hybrid, and within a graph anchor set. Each used to call the index its
//! own way, and the hybrid and anchored ones read the collection's
//! configured quality whatever the statement's `WITH (mode, quality,
//! ef_search, rerank)` said. [`IndexRead`] is the one answer to "how does
//! this stream ask the index": every stream builds it from the query's
//! options ([`Collection::index_read`]) and reads through
//! [`IndexRead::nearest`], so an option a statement is allowed to carry is
//! applied wherever its `NEAR` runs.

use crate::collection::search::query::QuerySearchOptions;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::index::hnsw::index::{HnswIndex, IndexRowScores};
use crate::scored_result::ScoredResult;

#[cfg(test)]
thread_local! {
    /// How many times a query's options were read into an [`IndexRead`] on
    /// this thread: a test compares it with what the `WITH` reader accepts.
    pub(crate) static OPTION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How one dense stream asks the index for its nearest candidates: at a
/// quality, reranked or not.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IndexRead {
    quality: crate::SearchQuality,
    /// `Some(true)` reranks every read, `Some(false)` none, `None` lets
    /// the quality decide (`WITH (rerank = ...)`).
    rerank: Option<bool>,
}

impl IndexRead {
    /// The quality the read walks the index at.
    #[cfg(test)]
    pub(crate) const fn quality(self) -> crate::SearchQuality {
        self.quality
    }

    /// How many candidates a forced rerank re-scores for `n` results.
    fn rerank_pool(n: usize) -> usize {
        n.saturating_mul(4).max(n.saturating_add(32))
    }

    /// The `n` nearest candidates `index` holds for `query`, among the
    /// members of `bitmap` when one restricts the read.
    ///
    /// # Errors
    ///
    /// Returns an error if the query dimension does not match the index.
    pub(crate) fn nearest(
        self,
        index: &HnswIndex,
        query: &[f32],
        n: usize,
        bitmap: Option<&roaring::RoaringBitmap>,
    ) -> Result<Vec<ScoredResult>> {
        match (self.rerank, bitmap) {
            (Some(true), None) => {
                index.search_with_rerank_quality(query, n, Self::rerank_pool(n), self.quality)
            }
            (Some(false), None) => {
                let ef_search = self.quality.ef_search_for_scale(n, index.len());
                Ok(index.search_hnsw_only(query, n, ef_search.max(n)))
            }
            (None, None) => index.search_with_quality(query, n, self.quality),
            (Some(true), Some(bitmap)) => {
                let pool = Self::rerank_pool(n);
                let candidates =
                    index.search_with_quality_and_bitmap(query, pool, self.quality, bitmap)?;
                Ok(index.rerank_top_k(query, &candidates, n))
            }
            // A bitmap read reranks nothing on its own: `None` and
            // `Some(false)` read alike.
            (_, Some(bitmap)) => {
                index.search_with_quality_and_bitmap(query, n, self.quality, bitmap)
            }
        }
    }

    /// The score each row of a full-depth [`Self::nearest`] carries, for
    /// a read restricted to a bitmap or not: what the ordered scan gives a
    /// row it stands in for this read on. The arms are `nearest`'s own, so a
    /// row scores alike whether it is searched or scanned in an order.
    pub(crate) fn row_scores(self, index: &HnswIndex, restricted: bool) -> IndexRowScores {
        match (self.rerank, restricted) {
            (Some(true), true) => index.full_depth_row_scores(self.quality, Some(true)),
            (_, true) => index.bitmap_row_scores(self.quality),
            (rerank, false) => index.full_depth_row_scores(self.quality, rerank),
        }
    }

    /// Whether this read walks `index`'s whole arena, scoring every row
    /// exactly: a native prefix is then the read's own answer.
    pub(crate) fn searches_arena_exhaustively(self, index: &HnswIndex) -> bool {
        index.searches_arena_exhaustively(self.quality, self.rerank)
    }

    /// Whether a device reduction can rank this read's native prefix, as
    /// the read's own scores would.
    #[cfg(feature = "gpu")]
    pub(crate) fn device_scoring_eligible(self, index: &HnswIndex) -> bool {
        index.device_scoring_eligible(self.quality, self.rerank)
    }

    /// The read `opts` ask for, at `default` quality when they name none.
    fn of(opts: &QuerySearchOptions, default: crate::SearchQuality) -> Self {
        Self {
            quality: opts.resolved_quality(default),
            rerank: opts.force_rerank,
        }
    }
}

impl Collection {
    /// How a dense stream reads the index for `opts`: at the quality they
    /// resolve to — the collection's configured one when they name none —
    /// reranked as they say. A `perfect` read is refused over the
    /// collection's cap, whether the options or the configuration ask for it.
    ///
    /// # Errors
    ///
    /// [`Error::GuardRail`](crate::error::Error::GuardRail) when the read
    /// would run `perfect` over a collection above its cap.
    pub(crate) fn index_read(&self, opts: &QuerySearchOptions) -> Result<IndexRead> {
        #[cfg(test)]
        OPTION_READS.with(|reads| reads.set(reads.get() + 1));
        let read = self.planned_index_read(opts);
        self.enforce_perfect_mode_limit(read.quality)?;
        Ok(read)
    }

    /// The read [`Self::index_read`] runs for `opts`, for a planner that
    /// predicts its scores: the perfect cap is the read's to enforce.
    pub(crate) fn planned_index_read(&self, opts: &QuerySearchOptions) -> IndexRead {
        IndexRead::of(opts, self.runtime_search_quality())
    }
}
