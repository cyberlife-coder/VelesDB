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
use crate::index::hnsw::index::{BitmapSearch, HnswIndex, IndexRowScores, Sure};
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
    /// How many of the candidates the query returns. It asks again when there are
    /// fewer: `None` when it does not, and returns all it asks for.
    page: Option<usize>,
}

impl IndexRead {
    /// The quality the read walks the index at.
    #[cfg(test)]
    pub(crate) const fn quality(self) -> crate::SearchQuality {
        self.quality
    }

    /// The same read, for a query that returns the best `page` of its candidates and
    /// asks again when there are fewer.
    pub(crate) const fn for_page(self, page: usize) -> Self {
        Self {
            page: Some(page),
            ..self
        }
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
        match bitmap {
            None => index.search_as(query, n, self.quality, self.rerank),
            Some(bitmap) => {
                let search = self.within_bitmap(false);
                index.search_bitmap(query, n, self.sure(n), self.quality, bitmap, search)
            }
        }
    }

    /// Which of `n` candidates must be the nearest.
    fn sure(self, n: usize) -> Sure {
        let of_page = |page| Sure::of(page).or_asked_again_below(page);
        self.page.map_or(Sure::of(n), of_page)
    }

    /// The index's search this read runs among the members of a bitmap:
    /// their exact `scan`, or the walk restricted to them.
    fn within_bitmap(self, scan: bool) -> BitmapSearch {
        BitmapSearch::of(self.rerank, scan)
    }

    /// The score each row of a full-depth [`Self::nearest`] carries, for
    /// a read restricted to a bitmap or not: what an exact scan gives a row
    /// it reads in this read's place. The index search asked is `nearest`'s
    /// own, so a row scores alike whether it is searched or scanned.
    pub(crate) fn row_scores(self, index: &HnswIndex, restricted: bool) -> IndexRowScores {
        if restricted {
            return index.bitmap_row_scores(self.within_bitmap(false), self.quality);
        }
        index.full_depth_row_scores(self.quality, self.rerank)
    }

    /// The score each row carries when the members of a bitmap are all
    /// scored exactly: their stored vectors', or the graph's when the
    /// options ask for it.
    pub(crate) fn scan_row_scores(self, index: &HnswIndex) -> IndexRowScores {
        index.bitmap_row_scores(self.within_bitmap(true), self.quality)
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
            page: None,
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
