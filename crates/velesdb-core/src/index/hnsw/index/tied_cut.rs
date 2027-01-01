//! Which rows a graph walk's cut keeps when the graph ties rows across it.
//!
//! A walk ranks its candidates by the graph's distance and the search then
//! scores the rows it keeps on their stored vectors. Under Cosine and
//! Jaccard the graph's score is rounded (`1 - distance`): it can tie rows
//! their stored vectors tell apart. A cut that falls inside such a tie keeps
//! whichever of the tied rows the walk met first, and the stored scores
//! then rank a set of rows that is not the best one.
//!
//! This module is the one place that settles it, because the graph's score
//! is gone once the rows are rescored. Every walk whose rows are rescored
//! reads through it, restricted to a bitmap or not: every row the walk read
//! that ties the last one kept is kept too, at no cost but its scoring. Only
//! when the walk ended inside the tie, and was not wide for its page already,
//! does it run again.
//!
//! The escalation is bounded: [`DEEPER_WALKS`] deeper walks, then the best
//! rows by stored score among those read. A tie the graph extends past that
//! depth is cut where the last walk stopped — an approximation, as the walk
//! itself is: an approximate index does not turn a corpus of duplicates into
//! a scan of every row. A tie between *stored* scores at the cut is the
//! reader's to settle
//! (`collection/search/query/fetch_window.rs`).

use super::HnswIndex;
use crate::distance::{rank_scores, DistanceMetric};
use crate::index::hnsw::native::admitted::Cut;
use crate::scored_result::ScoredResult;
use crate::SearchQuality;

/// How many times a walk whose cut splits a tie of the graph runs again:
/// for twice its page, then four times.
pub(super) const DEEPER_WALKS: usize = 2;

/// The widest a walk widened past a tie gets, and a bitmap walk however it
/// widens: its escalation and its retry alike.
pub(super) const MAX_DEEPER_WALK: usize = 10_000;

/// What a walk read: the rows it admits, and the graph's score at its cut.
pub(in crate::index::hnsw) struct Walked {
    /// The admitted rows, graph-scored, best first.
    pub(in crate::index::hnsw) rows: Vec<ScoredResult>,
    /// The graph's score of the last row the walk reached past the page;
    /// `None` when it ran out of rows.
    pub(in crate::index::hnsw) cut: Option<f32>,
}

impl HnswIndex {
    /// Whether the graph's score can tie rows their stored vectors tell
    /// apart: the metrics whose graph score is `1 - distance`. Under the
    /// others the graph's score is the stored vector's, bit for bit.
    pub(crate) const fn stored_score_splits_graph_ties(&self) -> bool {
        matches!(
            self.metric,
            DistanceMetric::Cosine | DistanceMetric::Jaccard
        )
    }

    /// Where a walk for a page of `k` rows that are then rescored is cut: past the rows
    /// the graph ties with the last, where the rescoring may tell them apart.
    pub(super) const fn cut(&self, k: usize) -> Cut {
        if self.stored_score_splits_graph_ties() {
            Cut::PastTie(k)
        } else {
            Cut::At(k)
        }
    }

    /// The rows with a claim on a page of `k`: of what a walk read, `walked`, or —
    /// while its cut splits a tie of the graph at the `k`-th row — of the walk
    /// run again for twice, then four times the page (`deeper(2)`, `deeper(4)`,
    /// `None` when it would be no wider than the first),
    /// the first `k` and the rows after them the graph ties with the `k`-th
    /// ([`keep_through_the_cut_tie`]). The caller keeps the best `k` of them
    /// by stored score. The one cut rule of every walk whose rows are
    /// rescored, restricted to a bitmap or not.
    pub(super) fn read_past_tied_cut(
        &self,
        k: usize,
        mut walked: Walked,
        mut deeper: impl FnMut(usize) -> Option<Walked>,
    ) -> Vec<ScoredResult> {
        for step in 1..=DEEPER_WALKS {
            if !self.cut_splits_a_tie(&walked, k) {
                break;
            }
            walked = deeper(1 << step).unwrap_or(walked);
        }
        let mut rows = walked.rows;
        keep_through_the_cut_tie(&mut rows, k);
        rows
    }

    /// Whether the row read past the cut ties, for the graph, the last row
    /// kept: the `k`-th admitted row, or the last admitted one when the walk
    /// admitted fewer.
    fn cut_splits_a_tie(&self, walked: &Walked, k: usize) -> bool {
        let last_kept = k
            .checked_sub(1)
            .and_then(|last| walked.rows.get(last).or(walked.rows.last()));
        let (Some(cut), Some(kept)) = (walked.cut, last_kept) else {
            return false;
        };
        self.stored_score_splits_graph_ties() && rank_scores(kept.score, cut, true).is_eq()
    }

    /// The `fetch` nearest rows the walk of `quality` finds, each scored on
    /// its stored vector. The rows the graph ties with the `fetch`-th compete for
    /// its place by their stored scores ([`Self::read_past_tied_cut`]).
    pub(super) fn rows_read_past_tied_cut(
        &self,
        query: &[f32],
        fetch: usize,
        needed: usize,
        quality: SearchQuality,
        device: bool,
    ) -> Vec<ScoredResult> {
        let cut = self.cut(fetch);
        let (first, _) = self.widths(quality, fetch);
        let walk = |least| self.graph_walk(query, quality, cut, needed, least);
        let rows = self.read_past_tied_cut(fetch, walk(fetch), |scale| {
            let least = fetch.saturating_mul(scale).min(MAX_DEEPER_WALK);
            (least > first).then(|| walk(least))
        });
        self.rerank_sort_and_truncate(query, &rows, fetch, device)
    }
}

/// Keeps the first `k` of `rows` (graph-scored, best first) and the rows
/// after them the graph ties with the `k`-th: a row the graph ranks strictly
/// after the `k`-th has no claim on the page, however deep the walk read.
fn keep_through_the_cut_tie(rows: &mut Vec<ScoredResult>, k: usize) {
    let Some(kept) = k.checked_sub(1).and_then(|last| rows.get(last)) else {
        return;
    };
    let kept = kept.score;
    let tied = rows[k..]
        .iter()
        .take_while(|row| rank_scores(row.score, kept, true).is_eq())
        .count();
    rows.truncate(k + tied);
}

#[cfg(test)]
#[path = "tied_cut_tests.rs"]
mod tests;
