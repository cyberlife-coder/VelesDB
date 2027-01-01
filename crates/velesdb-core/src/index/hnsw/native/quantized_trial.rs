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
/// width. A search in doubt is done twice, and one by the codes takes about two thirds of
/// the time of one by the vectors.
const DOUBTFUL: usize = 3;

/// The least width of a search by codes, for each of [`PAGES`]: `usize::MAX` when the
/// trials found none.
pub(super) struct LeastWidths([AtomicUsize; PAGES.len()]);

impl LeastWidths {
    /// Those of codes not tried yet: any will do.
    pub(super) const fn untried() -> Self {
        Self([AtomicUsize::new(0), AtomicUsize::new(0)])
    }

    /// Keeps, for each page, the width that settles enough of the `trials`.
    fn settle(&self, trials: &[[usize; PAGES.len()]]) {
        for (at, least) in self.0.iter().enumerate() {
            let mut widths: Vec<usize> = trials.iter().map(|widths| widths[at]).collect();
            widths.sort_unstable_by(|a, b| b.cmp(a));
            let enough = widths.get(widths.len() / DOUBTFUL).copied();
            least.store(enough.unwrap_or(0), Ordering::Relaxed);
        }
    }

    /// The least width for a page of `k`: between those of two pages in proportion, and
    /// past the longest as many times `k` as there.
    pub(super) fn of(&self, k: usize) -> usize {
        let [short, long] = PAGES;
        let [for_short, for_long] = [&self.0[0], &self.0[1]].map(|w| w.load(Ordering::Relaxed));
        if k > long {
            return for_long.saturating_mul(k) / long;
        }
        let more = for_long.saturating_sub(for_short);
        let past_short = k.saturating_sub(short);
        for_short.saturating_add(more.saturating_mul(past_short) / (long - short))
    }

    /// As if the trials had given `width` for every page.
    #[cfg(test)]
    pub(super) fn set(&self, width: usize) {
        self.settle(&[[width; PAGES.len()]]);
    }
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// Measures how wide the searches by codes must be.
    pub(super) fn try_codes(&self) {
        let asked = self.sample(TRIALS);
        let widths = asked.iter().map(|row| self.widths_beside(row));
        self.least_widths.settle(&widths.collect::<Vec<_>>());
    }

    /// The least width at which a search by codes beside `row` settles each of [`PAGES`].
    fn widths_beside(&self, row: &[f32]) -> [usize; PAGES.len()] {
        let widths = self.with_codes(row, |query, codes| {
            let found = self.search_layer_quantized(query, codes, TRIAL_WIDTH);
            let mut scores = Vec::with_capacity(found.len());
            self.score_into(&mut scores, query, &found);
            self.inner.distance.metric().sort_results(&mut scores);
            Some(PAGES.map(|page| {
                let may_miss = |end: &DistNode<C::Dist>| {
                    self.may_miss(codes.query, end.dist, &scores, Sure::of(page))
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
