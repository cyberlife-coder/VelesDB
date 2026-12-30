//! What the codes of a quantized graph are fitted to: the rows it holds.
//!
//! A quantizer is trained on a sample of the graph's own rows, then codes them
//! all, in the order of the nodes. A graph loaded without a quantizer is
//! therefore coded whole, and one whose rows have left the range of its codes is
//! fitted again as it grows.

use super::distance::DistanceEngine;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use crate::perf_optimizations::ContiguousVectors;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// How many rows a quantizer is trained on, and the first size that trains one.
pub(super) const SAMPLE: usize = 1_000;

/// After a look at `n` rows, the next one waits for `n / GROWTH` more. That bounds
/// how many times a row is coded again, whatever the size.
const GROWTH: usize = 64;

/// A quantizer and the code of every row by it, node `n` at place `n`. Under one
/// lock, so that nothing reads the codes of one quantizer by another.
pub(super) struct Encoded<C: TraversalCodec> {
    pub(super) quantizer: Arc<C::Quantizer>,
    pub(super) store: C::Store,
}

/// How far the codes have been held against the rows of the graph.
pub(super) struct Watch {
    /// The rows from this one on were never looked at.
    seen: AtomicUsize,
    /// The size of the graph at which to look at them.
    due: AtomicUsize,
}

impl Watch {
    pub(super) fn first_look_at(rows: usize) -> Self {
        Self {
            seen: AtomicUsize::new(0),
            due: AtomicUsize::new(rows),
        }
    }

    /// The rows before `seen` are looked at, in a graph of `rows`.
    fn seen(&self, seen: usize, rows: usize) {
        self.seen.store(seen, Ordering::Relaxed);
        self.next_at((rows + rows / GROWTH).max(SAMPLE));
    }

    fn next_at(&self, rows: usize) {
        self.due.store(rows, Ordering::Relaxed);
    }
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// Looks at the last rows once they are enough, and fits the codes again if
    /// they left the range.
    pub(super) fn fit_when_due(&self) {
        if self.look_is_due() {
            let _gate = self.install_gate.write();
            // Another insertion may have looked while this one waited.
            if self.look_is_due() {
                self.follow_rows();
            }
        }
    }

    fn look_is_due(&self) -> bool {
        self.len() >= self.watch.due.load(Ordering::Relaxed)
    }

    /// Fits the codes to the rows if there are none, or if the rows not looked at
    /// yet have left their range. A failure leaves the search as it was, and is
    /// tried again at twice the size. The caller holds the install gate for writing.
    pub(super) fn follow_rows(&self) {
        let rows = self.len();
        if !self.needs_a_fit() {
            self.watch.seen(rows, rows);
        } else if let Err(error) = self.fit() {
            tracing::warn!(%error, "the codes of the graph could not be fitted to its rows");
            self.watch.next_at(2 * rows);
        }
    }

    fn needs_a_fit(&self) -> bool {
        if !C::can_train() {
            return false;
        }
        let Some(quantizer) = self.trained_quantizer() else {
            return !self.is_empty();
        };
        let vectors = self.inner.vectors.read();
        let unseen = self.watch.seen.load(Ordering::Relaxed)..self.len();
        C::outgrown(
            &quantizer,
            unseen.filter_map(|node| vectors.as_ref()?.get(node)),
        )
    }

    /// Trains a quantizer on the rows of the graph and codes them all by it.
    /// Searches go on by the codes there were until the new ones are ready. The
    /// caller holds the install gate for writing: a row inserted meanwhile would
    /// have no code.
    ///
    /// # Errors
    ///
    /// Returns an error if the training or the coding of a row fails.
    pub(super) fn fit(&self) -> crate::error::Result<()> {
        let quantizer = C::train(&self.sample())?;
        self.code_rows_by(Arc::new(quantizer))?;
        let rows = self.len();
        self.watch.seen(rows, rows);
        Ok(())
    }

    /// Codes every row by `quantizer`, then puts it in use. The rows are still to
    /// be looked at. The caller holds the install gate for writing.
    ///
    /// # Errors
    ///
    /// Returns an error if the coding of a row fails.
    pub(super) fn code_rows_by(&self, quantizer: Arc<C::Quantizer>) -> crate::error::Result<()> {
        let encoded = self.encoded_by(quantizer)?;
        *self.codes.write() = Some(encoded);
        self.watch.seen(0, self.len());
        Ok(())
    }

    /// The code of every row by `quantizer`.
    ///
    /// # Errors
    ///
    /// Returns an error if the coding of a row fails.
    pub(super) fn encoded_by(
        &self,
        quantizer: Arc<C::Quantizer>,
    ) -> crate::error::Result<Encoded<C>> {
        let vectors = self.inner.vectors.read();
        let rows = vectors.as_ref().map_or(0, ContiguousVectors::len);
        let metric = self.inner.distance.metric();
        let mut store = C::new_store_for(metric, &quantizer, self.dimension, rows + SAMPLE);
        for row in (0..rows).filter_map(|node| vectors.as_ref()?.get(node)) {
            C::encode_push(&quantizer, row, &mut store)?;
        }
        drop(vectors);
        Ok(Encoded { quantizer, store })
    }

    /// [`SAMPLE`] rows spread over the graph, or all when it holds fewer.
    fn sample(&self) -> Vec<Vec<f32>> {
        let rows = self.len();
        let drawn = rows.min(SAMPLE);
        let vectors = self.inner.vectors.read();
        (0..drawn)
            .filter_map(|i| vectors.as_ref()?.get(i * rows / drawn))
            .map(<[f32]>::to_vec)
            .collect()
    }
}

#[cfg(test)]
#[path = "quantized_fit_tests.rs"]
mod tests;
