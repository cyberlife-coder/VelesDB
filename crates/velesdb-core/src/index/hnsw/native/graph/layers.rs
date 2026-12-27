//! The layers of a graph behind the only two accessors that lock them.
//!
//! [`Layers`] owns the lock in a private field, so no code outside this file
//! can take it without recording [`LockRank::Layers`] for the lock-order
//! checker (`locking`): the compiler enforces what a convention cannot.

use super::super::layer::Layer;
use super::locking::{record_lock_acquire, record_lock_release, LockRank};
use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::ops::{Deref, DerefMut};

/// Hierarchical layers (layer 0 = bottom, dense connections) and their lock.
pub(in crate::index::hnsw::native) struct Layers(RwLock<Vec<Layer>>);

impl Layers {
    pub(in crate::index::hnsw::native) fn new(layers: Vec<Layer>) -> Self {
        Self(RwLock::new(layers))
    }

    /// Takes the layers read lock, its rank recorded while the guard lives.
    #[inline]
    pub(in crate::index::hnsw::native) fn read(
        &self,
    ) -> LayersGuard<RwLockReadGuard<'_, Vec<Layer>>> {
        let rank = LayersRank::record();
        LayersGuard {
            layers: self.0.read(),
            _rank: rank,
        }
    }

    /// Takes the layers write lock, its rank recorded while the guard lives.
    #[inline]
    pub(in crate::index::hnsw::native) fn write(
        &self,
    ) -> LayersGuard<RwLockWriteGuard<'_, Vec<Layer>>> {
        let rank = LayersRank::record();
        LayersGuard {
            layers: self.0.write(),
            _rank: rank,
        }
    }
}

/// A held layers lock and its recorded rank. Fields drop in declaration
/// order: the lock is released first, then its rank.
#[must_use = "the layers lock is released as soon as its guard is dropped"]
pub(in crate::index::hnsw::native) struct LayersGuard<G> {
    layers: G,
    _rank: LayersRank,
}

impl<G: Deref<Target = Vec<Layer>>> Deref for LayersGuard<G> {
    type Target = Vec<Layer>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.layers
    }
}

impl<G: DerefMut<Target = Vec<Layer>>> DerefMut for LayersGuard<G> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.layers
    }
}

/// [`LockRank::Layers`] recorded as held until dropped, on unwind included.
/// Zero-sized, and a no-op in release builds like the records it makes.
struct LayersRank;

impl LayersRank {
    #[inline]
    fn record() -> Self {
        record_lock_acquire(LockRank::Layers);
        Self
    }
}

impl Drop for LayersRank {
    #[inline]
    fn drop(&mut self) {
        record_lock_release(LockRank::Layers);
    }
}

#[cfg(all(test, debug_assertions))]
#[path = "layers_tests.rs"]
mod tests;
