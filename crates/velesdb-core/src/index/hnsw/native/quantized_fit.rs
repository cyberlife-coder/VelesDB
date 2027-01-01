//! What the codes of a quantized graph are fitted to: the rows it holds.
//!
//! A quantizer is trained on a sample of the graph's own rows, then codes them
//! all, in the order of the nodes. A graph loaded without a quantizer is
//! therefore coded whole. As it grows, the quantizer is held against a new sample,
//! and one that no longer suits the rows is replaced.

use super::distance::DistanceEngine;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use crate::perf_optimizations::ContiguousVectors;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// How many rows a quantizer is trained on, and the first size that trains one.
pub(super) const SAMPLE: usize = 1_000;

/// The quantizer is held against the rows each time the graph has grown by this part
/// of its size. A row is then coded five times on average, if each time calls for a
/// new quantizer.
const GROWTH: usize = 4;

/// The size at which a graph of `rows` is looked at next: after a part of growth, and
/// once at `least`, from which its codes serve.
fn look_after(rows: usize, least: usize) -> usize {
    let next = (rows + rows / GROWTH).max(SAMPLE);
    if rows < least {
        next.min(least.max(SAMPLE))
    } else {
        next
    }
}

/// A quantizer and the code of every row by it, node `n` at place `n`. Under one
/// lock, so that nothing reads the codes of one quantizer by another.
pub(super) struct Encoded<C: TraversalCodec> {
    pub(super) quantizer: Arc<C::Quantizer>,
    pub(super) store: C::Store,
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// Holds the quantizer against the rows once the graph has grown enough, or trains
    /// the first.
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
        self.len() >= self.next_look.load(Ordering::Relaxed)
    }

    /// Codes the rows by a new quantizer if there is none or if it no longer suits
    /// them. A failure leaves the search as it was, and is tried again at twice the
    /// size. The caller holds the install gate for writing.
    fn follow_rows(&self) {
        let rows = self.len();
        let fitted = self.quantizer_to_use().and_then(|new| {
            if let Some(new) = new {
                return self.code_rows_by(Arc::new(new));
            }
            self.try_codes_once_they_serve();
            Ok(())
        });
        let next = match fitted {
            Ok(()) => look_after(rows, C::DEFAULT_MIN_INDEX_SIZE),
            Err(error) => {
                tracing::warn!(%error, "the codes of the graph could not be fitted to its rows");
                2 * rows
            }
        };
        self.next_look.store(next, Ordering::Relaxed);
    }

    /// A quantizer trained on the rows of the graph, when the one in use, if any, does
    /// not suit them.
    fn quantizer_to_use(&self) -> crate::error::Result<Option<C::Quantizer>> {
        if !C::can_train() || self.is_empty() {
            return Ok(None);
        }
        let sample = self.sample(SAMPLE);
        match self.trained_quantizer() {
            Some(quantizer) => C::retrained(&quantizer, &sample),
            None => C::train(&sample).map(Some),
        }
    }

    /// Codes every row by `quantizer`, then puts it in use. Searches go on by the codes
    /// there were until the new ones are ready. The caller holds the install gate for
    /// writing: a row inserted meanwhile would have no code.
    ///
    /// # Errors
    ///
    /// Returns an error if the coding of a row fails.
    pub(super) fn code_rows_by(&self, quantizer: Arc<C::Quantizer>) -> crate::error::Result<()> {
        let encoded = self.encoded_by(quantizer)?;
        *self.codes.write() = Some(encoded);
        self.try_codes_once_they_serve();
        Ok(())
    }

    fn try_codes_once_they_serve(&self) {
        if self.len() >= C::DEFAULT_MIN_INDEX_SIZE {
            self.try_codes();
        } else {
            self.least_widths.set(0, 0);
        }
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

    /// `count` rows, or all when the graph holds fewer: one drawn from each of as many
    /// equal parts of it. Rows at a regular distance could be all alike in a
    /// graph that several sources fill in turn.
    pub(super) fn sample(&self, count: usize) -> Vec<Vec<f32>> {
        let rows = self.len();
        let drawn = rows.min(count);
        let mut draw = StdRng::seed_from_u64(rows as u64);
        let vectors = self.inner.vectors.read();
        (0..drawn)
            .map(|i| draw.random_range(i * rows / drawn..(i + 1) * rows / drawn))
            .filter_map(|node| vectors.as_ref()?.get(node))
            .map(<[f32]>::to_vec)
            .collect()
    }
}

#[cfg(test)]
#[path = "quantized_fit_tests.rs"]
pub(super) mod tests;
