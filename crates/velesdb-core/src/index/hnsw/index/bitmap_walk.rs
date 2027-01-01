//! The graph walk restricted to a bitmap of admitted ids.

use super::tied_cut::{Walked, MAX_DEEPER_WALK};
use super::{BitmapSearch, HnswIndex, IndexRowScores};
use crate::index::hnsw::native::admitted::Cut;
use crate::index::hnsw::params::SearchQuality;
use crate::scored_result::ScoredResult;

impl HnswIndex {
    /// What `cut` keeps of the rows of `allowed_ids` a walk `ef_search` wide finds.
    ///
    /// The walk goes through every node, and only those of the bitmap come out: a
    /// search does not stop at a row the filter refuses. An id past `u32::MAX` fits no
    /// bitmap: it is let through, for the filter on the payload to judge.
    ///
    /// Where the graph can tie rows, the walk is one node wider: when the last row kept
    /// is the last but one of it, the next says whether the cut falls inside a tie.
    pub(in crate::index::hnsw) fn search_hnsw_only_filtered(
        &self,
        query: &[f32],
        cut: Cut,
        ef_search: usize,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> Walked {
        let admits = |id: u64| u32::try_from(id).map_or(true, |id| allowed_ids.contains(id));
        let is_admitted = |node| self.mappings.get_id(node).is_some_and(admits);
        let width = match cut {
            Cut::At(_) => ef_search,
            Cut::PastTie(_) => ef_search.saturating_add(1),
        };
        let inner = self.inner.read();
        let found = inner.search_admitted(query, cut, width, is_admitted);
        drop(inner);
        self.walked(&found)
    }

    /// The `k` nearest rows of `allowed_ids` by `search` — the bitmap walk,
    /// or what a `rerank` option makes of it
    /// ([`BitmapSearch::of`]): an exact scan of the bitmap when
    /// the search reads every row, else the bitmap walk, its rows scored as
    /// [`Self::bitmap_row_scores`] says `search` scores them: the rows with a claim
    /// on the page — the walk read past a cut that splits a tie of the
    /// graph, the same cut rule as the unrestricted walk
    /// ([`Self::read_past_tied_cut`]) — on their stored vectors, on the host
    /// whatever their number.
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
        search: BitmapSearch,
    ) -> crate::error::Result<Vec<ScoredResult>> {
        self.validate_dimension(query)?;
        let scorer = self.bitmap_row_scores(search, quality);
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
        let read = self.read_past_tied_cut(k, walk(1), |scale| Some(walk(scale)));
        let mut rows = self.rerank_candidates(query, &read, false);
        self.metric.sort_scored_results(&mut rows);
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

    /// The `k` best rows the bitmap walk finds at `scale` times its `ef_search`, and
    /// those the graph ties with the last of them.
    pub(super) fn bitmap_walk(
        &self,
        query: &[f32],
        k: usize,
        scale: usize,
        quality: SearchQuality,
        allowed_ids: &roaring::RoaringBitmap,
    ) -> Walked {
        let (ef_search, max_ef) = self.widths(quality, k);
        let mut ef_search = ef_search.saturating_mul(scale).min(MAX_DEEPER_WALK);
        let walk = |ef| self.search_hnsw_only_filtered(query, self.cut(k), ef, allowed_ids);
        let mut walked = walk(ef_search);

        // The second phase of `Adaptive` and `AutoTune`, among the rows of the bitmap.
        let wider = max_ef.map_or(0, |max_ef| ef_search.saturating_mul(2).min(max_ef));
        if wider > ef_search && self.are_scattered(&walked.rows) {
            ef_search = wider;
            walked = walk(ef_search);
        }

        // Too few rows passed the filter: walk once more, twice as wide.
        if walked.rows.len() < k && ef_search < MAX_DEEPER_WALK {
            let retry = walk(ef_search.saturating_mul(2).min(MAX_DEEPER_WALK));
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
}
