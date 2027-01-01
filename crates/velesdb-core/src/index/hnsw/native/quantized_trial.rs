//! How wide a search by codes must be to settle its page.
//!
//! When such a search ends among nodes the codes cannot tell from the last of its page,
//! it starts again by the vectors, and takes twice the time. How many nodes these are
//! depends on the rows, and on how long the page is. The codes are therefore tried on
//! rows of the graph, and a search too narrow for its page goes by the vectors from the
//! start.

use super::admitted::Sure;
use super::distance::DistanceEngine;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use super::quantized_traversal::DistNode;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How many rows the codes are tried on, each as the query of a search this wide.
const TRIALS: usize = 32;
const TRIAL_WIDTH: usize = 512;

/// The pages the trials are for.
const PAGES: [usize; 2] = [10, 50];

/// A search is wide enough when one trial in so many, at most, would end in doubt at its
/// width. A search in doubt is done twice, and one by the codes takes about three quarters
/// of the time of one by the vectors.
const DOUBTFUL: usize = 4;

/// How wide the searches by codes must be.
pub(super) struct LeastWidths {
    /// The least width for each of [`PAGES`]: `usize::MAX` when the trials found none.
    widths: [AtomicUsize; PAGES.len()],
    /// How many rows the graph had then.
    rows: AtomicUsize,
}

impl LeastWidths {
    /// Those of a graph without codes: none will do.
    pub(super) const fn without_codes() -> Self {
        Self {
            widths: [AtomicUsize::new(usize::MAX), AtomicUsize::new(usize::MAX)],
            rows: AtomicUsize::new(0),
        }
    }

    /// The same width for every page, on a graph of `rows` rows: 0 for codes not tried yet.
    pub(super) fn set(&self, width: usize, rows: usize) {
        self.settle(&[[width; PAGES.len()]], rows);
    }

    /// Keeps, for each page, the width that settles enough of the `trials`, done on a
    /// graph of `rows` rows.
    fn settle(&self, trials: &[[usize; PAGES.len()]], rows: usize) {
        self.rows.store(rows, Ordering::Relaxed);
        for (at, least) in self.widths.iter().enumerate() {
            let mut widths: Vec<usize> = trials.iter().map(|widths| widths[at]).collect();
            widths.sort_unstable_by(|a, b| b.cmp(a));
            let enough = widths.get(widths.len() / DOUBTFUL).copied();
            least.store(enough.unwrap_or(0), Ordering::Relaxed);
        }
    }

    /// The least width for a page of `k` in a graph of `rows` rows now. Those the codes
    /// confuse with the page grow in number as the graph does, until the next trials.
    pub(super) fn of(&self, k: usize, rows: usize) -> usize {
        let least = self.when_tried(k);
        let tried = self.rows.load(Ordering::Relaxed);
        if rows <= tried || tried == 0 {
            return least;
        }
        let grown = least as u128 * rows as u128 / tried as u128;
        usize::try_from(grown).unwrap_or(usize::MAX)
    }

    /// The least width for a page of `k` at the trials: between those of two pages in
    /// proportion, and past the longest as many times `k` as there.
    fn when_tried(&self, k: usize) -> usize {
        let [short, long] = PAGES;
        let [for_short, for_long] = [0, 1].map(|at: usize| self.widths[at].load(Ordering::Relaxed));
        if k > long {
            return for_long.saturating_mul(k) / long;
        }
        let more = for_long.saturating_sub(for_short);
        let past_short = k.saturating_sub(short);
        for_short.saturating_add(more.saturating_mul(past_short) / (long - short))
    }
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// Measures how wide the searches by codes must be.
    pub(super) fn try_codes(&self) {
        let asked = self.sample(TRIALS);
        let widths = asked.iter().map(|row| self.widths_beside(row));
        self.least_widths
            .settle(&widths.collect::<Vec<_>>(), self.inner.len());
    }

    /// The least width at which a search by codes beside `row` settles each of [`PAGES`],
    /// not counting `row`, which it finds too.
    fn widths_beside(&self, row: &[f32]) -> [usize; PAGES.len()] {
        let widths = self.with_codes(row, |query, codes| {
            let found = self.search_layer_quantized(query, codes, TRIAL_WIDTH);
            let mut scores = Vec::with_capacity(found.len());
            self.score_into(&mut scores, query, &found);
            self.inner.distance.metric().sort_results(&mut scores);
            Some(PAGES.map(|page| {
                let may_miss = |end: &DistNode<C::Dist>| {
                    self.may_miss(codes.query, end.dist, &scores, Sure::of(page + 1))
                };
                let settled = found.partition_point(may_miss);
                if settled < TRIAL_WIDTH {
                    settled + 1
                } else {
                    usize::MAX
                }
            }))
        });
        widths.unwrap_or([usize::MAX; PAGES.len()])
    }
}

#[cfg(test)]
#[path = "quantized_trial_tests.rs"]
mod tests;
