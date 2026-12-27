//! The write buffer behind the deferred indexer.
//!
//! A [`DeltaBuffer`] names the points written but not yet inserted into the
//! HNSW graph, one entry per id (a second write of an id replaces the first).
//! The deferred indexer (`deferred.rs`) owns one: every search reads its ids
//! before the index search and scores those points on what storage holds for
//! them (`collection/search/pending.rs`), so they are found before a merge
//! indexes them, and a merge retires an entry only once it has indexed it.
//! It keeps no vector: storage holds the one a search and a merge read.
//!
//! # Lock ordering
//!
//! A `DeltaBuffer`'s lock ranks with its owner's: the deferred indexer's, at
//! position **11**. Code must never hold it while acquiring a lower-numbered
//! lock.

use crate::lock_audit::RwLock;
use rustc_hash::{FxHashMap, FxHashSet};

/// The points written but not yet in the HNSW index, one entry per id.
#[derive(Default)]
pub struct DeltaBuffer {
    entries: RwLock<Entries>,
}

#[derive(Default)]
struct Entries {
    /// Each id, with the number of the write that buffered it.
    ids: Vec<Entry>,
    /// The number of the last write.
    writes: u64,
}

/// A buffered id and the number of its write: two writes of one id are told
/// apart whatever vectors they stored.
pub(crate) type Entry = (u64, u64);

impl DeltaBuffer {
    /// Creates an empty buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Buffers `id`, replacing an entry it already has. The vector is not
    /// kept: storage holds it.
    pub fn push(&self, id: u64, _vector: Vec<f32>) {
        self.note(std::iter::once(id));
    }

    /// Buffers every id, each replacing an entry it already has. The vectors
    /// are not kept: storage holds them.
    pub fn extend(&self, entries: impl IntoIterator<Item = (u64, Vec<f32>)>) {
        self.note(entries.into_iter().map(|(id, _)| id));
    }

    /// Buffers `ids`, each replacing an entry it already has.
    ///
    /// Replacing costs a pass over the buffer, bounded by `merge_threshold`
    /// (typically 1024-4096 entries).
    pub(crate) fn note(&self, ids: impl IntoIterator<Item = u64>) {
        // Read before the lock is taken: `ids` runs the caller's code. Kept in
        // the order written, which is the order a merge indexes them in.
        let mut noted = FxHashSet::default();
        let ids: Vec<u64> = ids.into_iter().filter(|&id| noted.insert(id)).collect();
        if ids.is_empty() {
            return;
        }
        let mut entries = self.entries.write();
        entries.writes += 1;
        let write = entries.writes;
        entries.ids.retain(|(id, _)| !noted.contains(id));
        entries.ids.extend(ids.into_iter().map(|id| (id, write)));
    }

    /// Removes the entry of `id`: the point was deleted.
    pub fn remove(&self, id: u64) {
        self.entries.write().ids.retain(|&(held, _)| held != id);
    }

    /// The number of buffered entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.read().ids.len()
    }

    /// Whether the buffer holds no entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The ids it holds, each once, sorted.
    #[must_use]
    pub(crate) fn ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.entries().into_iter().map(|(id, _)| id).collect();
        ids.sort_unstable();
        ids
    }

    /// A copy of the entries it holds.
    #[must_use]
    pub(crate) fn entries(&self) -> Vec<Entry> {
        self.entries.read().ids.clone()
    }

    /// Removes the `indexed` entries: what a merge has indexed. An id written
    /// again since is another entry, and stays for the next merge.
    pub(crate) fn retire(&self, indexed: &[Entry]) {
        if indexed.is_empty() {
            return;
        }
        let done: FxHashMap<u64, u64> = indexed.iter().copied().collect();
        self.entries
            .write()
            .ids
            .retain(|(id, write)| done.get(id) != Some(write));
    }
}

#[cfg(test)]
#[path = "delta_unit_tests.rs"]
mod tests;
