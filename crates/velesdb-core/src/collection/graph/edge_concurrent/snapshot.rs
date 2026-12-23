//! Read snapshots of `ConcurrentEdgeStore`: when they are built. What makes
//! one current is `CsrState`'s rule (`csr_state.rs`).

use super::ConcurrentEdgeStore;

impl ConcurrentEdgeStore {
    /// Builds both read snapshots from the current shard state: the CSR one a
    /// traversal reads, and an index of outgoing neighbor **target node IDs**
    /// per source node, enabling [`with_neighbors()`](Self::with_neighbors)
    /// to provide zero-copy `&[u64]` access without shard locking.
    ///
    /// # Limitation — target IDs only
    ///
    /// The neighbor index does **not** store edge IDs, labels, or properties.
    /// It is optimized for BFS neighbor expansion where only connectivity
    /// matters. To retrieve full edge metadata (edge ID, label, properties),
    /// use [`get_outgoing()`](Self::get_outgoing) which reads from the
    /// authoritative shard data.
    ///
    /// Call this after bulk inserts, after `flush()`, or after loading
    /// from disk. A write that lands during the build or after it makes both
    /// snapshots outdated, and reads go back to the shards.
    ///
    /// Waits for a build already under way. The caller must hold no lock of
    /// this store.
    pub fn build_read_snapshot(&self) {
        self.csr.build_both(&self.shards, |_| {});
    }

    /// Returns `true` if a read snapshot is available and holds every write
    /// acknowledged so far.
    #[must_use]
    pub fn has_read_snapshot(&self) -> bool {
        self.csr.clustered().is_some()
    }

    /// [`Self::build_read_snapshot`], with `observe` called after each shard
    /// has been read and released.
    #[cfg(test)]
    pub(crate) fn build_read_snapshot_observed(&self, observe: impl FnMut(usize)) {
        self.csr.build_both(&self.shards, observe);
    }

    /// The build a [`Self::get_csr_snapshot`] runs, with `observe` called
    /// after each shard has been read and released.
    #[cfg(test)]
    pub(crate) fn rebuild_csr_observed(&self, observe: impl FnMut(usize)) {
        drop(self.csr.hold_current(&self.shards, observe));
    }
}
