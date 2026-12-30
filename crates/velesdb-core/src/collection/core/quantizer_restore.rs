//! Quantizer restore at collection open (PQ codebook / `RaBitQ` index).
//!
//! `TRAIN QUANTIZER` persists trained artifacts in the collection directory
//! (`codebook.pq`, `rabitq.idx`); this module reloads them on
//! [`Collection::open`] so quantized search survives a restart. Without this
//! step the PQ ADC rescore path and the `RaBitQ` binary-traversal backend
//! would silently fall back to full-precision f32 search after reopen.

use crate::collection::types::Collection;
use crate::error::Result;
use crate::quantization::{PQVector, ProductQuantizer, RaBitQIndex, StorageMode};
use crate::storage::VectorStorage;
use std::collections::HashMap;
use std::sync::Arc;

impl Collection {
    /// Restores persisted quantizers matching the collection storage mode.
    ///
    /// Called once from [`Collection::open`], after crash recovery, so every
    /// recovered vector is re-encoded. Cost is O(n) over stored vectors when
    /// a quantizer artifact is present — the same class as gap recovery.
    ///
    /// # Errors
    ///
    /// Returns an error if reading a persisted artifact fails (corrupt
    /// codebook/index). Encode failures on individual vectors degrade
    /// gracefully (logged, vector keeps full-precision scoring).
    pub(crate) fn restore_persisted_quantizers(&self) -> Result<()> {
        let mode = self.storage.config.read().storage_mode;
        match mode {
            StorageMode::ProductQuantization => self.restore_persisted_pq(),
            StorageMode::RaBitQ => self.restore_persisted_rabitq(),
            StorageMode::SQ8 => self.restore_persisted_sq8(),
            StorageMode::Full | StorageMode::Binary => Ok(()),
        }
    }

    /// Restores the persisted PQ codebook (OPQ rotation included) and rebuilds the
    /// PQ cache by re-encoding every stored vector.
    ///
    /// Lock order: `vector_storage` (2) → `pq_cache` (4) → `pq_quantizer` (5),
    /// acquired sequentially and never inverted.
    fn restore_persisted_pq(&self) -> Result<()> {
        if self.storage.pq_quantizer.read().is_some() {
            return Ok(());
        }
        let Some(pq) = ProductQuantizer::load_codebook(&self.storage.path)? else {
            return Ok(());
        };
        // Warn-and-degrade like the RaBitQ restore below: a stale or foreign
        // codebook would fail to encode every vector (empty cache + silent
        // f32 fallback), so reject it once here instead.
        let (dimension, metric) = {
            let config = self.storage.config.read();
            (config.dimension, config.metric)
        };
        if pq.codebook.dimension != dimension {
            tracing::warn!(
                codebook_dim = pq.codebook.dimension,
                collection_dim = dimension,
                "codebook.pq dimension does not match the collection; quantizer not installed"
            );
            return Ok(());
        }
        // codebook.pq serializes the whole quantizer, rotation field included,
        // so it alone decides whether the codes live in a rotated basis. A
        // rotation.opq an earlier version left beside it is not consulted
        // (attaching it to a plain codebook rotated every vector away from
        // the centroids); `save_codebook` removes it at its next write.
        // An OPQ rotation puts the codes in a different basis, which Hamming
        // and Jaccard do not survive — the rescore path rotates the query to
        // match, and a rotated "binary" vector is not binary. `train_opq`
        // refuses that combination now, but a codebook trained before the
        // guard is still on disk somewhere. Dropping the rotation is not a
        // repair (the codes themselves live in the rotated basis), so degrade
        // the whole quantizer and let the collection score exact f32.
        if pq.rotation.is_some() && !metric.is_rotation_invariant() {
            tracing::warn!(
                ?metric,
                "codebook.pq carries an OPQ rotation, which does not preserve this metric; \
                 quantizer not installed"
            );
            return Ok(());
        }

        let cache = self.encode_pq_cache(&pq);
        tracing::debug!(
            entries = cache.len(),
            "restored PQ quantizer from codebook.pq; cache rebuilt on open"
        );
        *self.storage.pq_cache.write() = cache;
        *self.storage.pq_quantizer.write() = Some(pq);
        Ok(())
    }

    /// Re-encodes every stored vector with `pq`, returning the rebuilt cache.
    ///
    /// Streams id-by-id from mmap storage (no full-dataset materialization).
    /// Vectors that fail to encode are skipped with a warning — they keep
    /// their HNSW score in the ADC rescore path (cache-miss semantics).
    fn encode_pq_cache(&self, pq: &ProductQuantizer) -> HashMap<u64, PQVector> {
        let storage = self.storage.vector_storage.read();
        let ids = storage.ids();
        let mut cache = HashMap::with_capacity(ids.len());
        for id in ids {
            let Ok(Some(vector)) = storage.retrieve(id) else {
                continue;
            };
            match pq.quantize(&vector) {
                Ok(code) => {
                    cache.insert(id, code);
                }
                Err(err) => {
                    tracing::warn!(id, %err, "PQ re-encode failed on open; keeping HNSW-only scoring");
                }
            }
        }
        drop(storage);
        cache
    }

    /// Installs the persisted `RaBitQ` index into the live HNSW backend.
    ///
    /// No-op when a quantizer is already installed (e.g. by the index load
    /// path), when `rabitq.idx` is absent, or — with a warning — when the
    /// artifact does not match the collection (wrong dimension or non-RaBitQ
    /// backend). Search then stays on exact f32 distances, which is correct
    /// but unaccelerated.
    fn restore_persisted_rabitq(&self) -> Result<()> {
        preinstall_persisted_rabitq(
            &self.storage.path,
            self.storage.config.read().dimension,
            &self.storage.index,
        )
    }

    /// Installs the persisted SQ8 quantizer into the live HNSW backend —
    /// mirror of [`Self::restore_persisted_rabitq`] for `sq8.idx`.
    fn restore_persisted_sq8(&self) -> Result<()> {
        preinstall_persisted_sq8(
            &self.storage.path,
            self.storage.config.read().dimension,
            &self.storage.index,
        )
    }

    /// Installs a freshly trained SQ8 quantizer into the live index.
    ///
    /// Returns `Ok(true)` when the index backend is SQ8 and the quantizer is
    /// now active, `Ok(false)` otherwise (training is persisted; the wiring
    /// takes effect at the next open).
    ///
    /// # Errors
    ///
    /// Returns an error if re-encoding a stored vector fails.
    pub(crate) fn install_sq8_quantizer(
        &self,
        quantizer: Arc<crate::index::hnsw::native::ScalarQuantizer>,
    ) -> Result<bool> {
        self.storage.index.install_trained_sq8(quantizer)
    }

    /// Returns true when the HNSW backend is SQ8 with a trained quantizer
    /// (test introspection).
    #[cfg(test)]
    pub(crate) fn is_sq8_quantizer_trained(&self) -> bool {
        self.storage.index.is_sq8_quantizer_trained()
    }

    /// Installs a freshly trained `RaBitQ` quantizer into the live index.
    ///
    /// Returns `Ok(true)` when the index backend is `RaBitQ` and the
    /// quantizer is now active, `Ok(false)` when the backend is Standard
    /// (training is persisted; the wiring takes effect at the next open).
    ///
    /// # Errors
    ///
    /// Returns an error if re-encoding a stored vector fails.
    pub(crate) fn install_rabitq_quantizer(&self, rabitq: Arc<RaBitQIndex>) -> Result<bool> {
        self.storage.index.install_trained_rabitq(rabitq)
    }

    /// Returns true when the HNSW backend is `RaBitQ` with a trained
    /// quantizer (test introspection).
    #[cfg(test)]
    pub(crate) fn is_rabitq_quantizer_trained(&self) -> bool {
        self.storage.index.is_rabitq_quantizer_trained()
    }

    /// Number of entries in the PQ cache (test introspection).
    #[cfg(test)]
    pub(crate) fn pq_cache_len(&self) -> usize {
        self.storage.pq_cache.read().len()
    }
}

/// Installs the persisted quantizers of the collection at `path` into
/// `index`: that of its backend, or none.
///
/// # Errors
///
/// As [`preinstall_persisted_rabitq`] and [`preinstall_persisted_sq8`].
#[cfg(feature = "persistence")]
pub(super) fn preinstall_persisted(
    path: &std::path::Path,
    dimension: usize,
    index: &crate::index::HnswIndex,
) -> Result<()> {
    preinstall_persisted_rabitq(path, dimension, index)?;
    preinstall_persisted_sq8(path, dimension, index)
}

/// Installs a persisted `rabitq.idx` into `index` when its backend is
/// `RaBitQ` and no quantizer is active yet.
///
/// Called BEFORE gap recovery in `Collection::open` so recovered vectors
/// re-insert through the persisted quantizer — otherwise the lazy training
/// threshold (1000 inserts) would preempt the trained artifact with a
/// throwaway quantizer on every reopen of a realistically sized collection.
/// Also called as a post-open safety net (idempotent: an already-trained
/// quantizer short-circuits).
///
/// # Errors
///
/// Returns an error when reading `rabitq.idx` or re-encoding fails;
/// dimension mismatches degrade to f32 with a warning instead.
#[cfg(feature = "persistence")]
fn preinstall_persisted_rabitq(
    path: &std::path::Path,
    dimension: usize,
    index: &crate::index::HnswIndex,
) -> Result<()> {
    if index.is_rabitq_quantizer_trained() {
        return Ok(());
    }
    let Some(rabitq) = RaBitQIndex::load(path)? else {
        return Ok(());
    };
    if rabitq.dimension != dimension {
        tracing::warn!(
            rabitq_dim = rabitq.dimension,
            "rabitq.idx dimension does not match the collection; quantizer not installed"
        );
        return Ok(());
    }
    let installed = index.install_trained_rabitq(Arc::new(rabitq))?;
    if installed {
        tracing::debug!("restored RaBitQ quantizer from rabitq.idx; vectors re-encoded");
    } else {
        tracing::warn!(
            "rabitq.idx present but the HNSW backend is not RaBitQ; quantizer not installed"
        );
    }
    Ok(())
}

/// Installs a persisted `sq8.idx` into `index` when its backend is SQ8 and
/// no quantizer is active yet — mirror of [`preinstall_persisted_rabitq`],
/// with the same before-gap-recovery call site rationale.
///
/// # Errors
///
/// Returns an error when reading `sq8.idx` or re-encoding fails; dimension
/// mismatches degrade to f32 with a warning instead.
#[cfg(feature = "persistence")]
fn preinstall_persisted_sq8(
    path: &std::path::Path,
    dimension: usize,
    index: &crate::index::HnswIndex,
) -> Result<()> {
    if index.is_sq8_quantizer_trained() {
        return Ok(());
    }
    let Some(quantizer) = crate::index::hnsw::native::ScalarQuantizer::load(path)? else {
        return Ok(());
    };
    if quantizer.dimension != dimension {
        tracing::warn!(
            sq8_dim = quantizer.dimension,
            "sq8.idx dimension does not match the collection; quantizer not installed"
        );
        return Ok(());
    }
    let installed = index.install_trained_sq8(Arc::new(quantizer))?;
    if installed {
        tracing::debug!("restored SQ8 quantizer from sq8.idx; vectors re-encoded");
    } else {
        tracing::warn!(
            "sq8.idx not used: the backend is not SQ8, its metric is not supported, or a \
             version before 9.0.0 trained it and the graph has no row to train another on"
        );
    }
    Ok(())
}
