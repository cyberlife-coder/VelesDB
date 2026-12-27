//! The rows a running write has stored, or is about to, and the vector index
//! may still hold as they were.
//!
//! A write stores a vector, then indexes it. In between the index finds the
//! row by its old vector while storage returns the new one, so a search must
//! know which rows are in that state: it scores them on what storage holds
//! (`collection/search/rewritten.rs`).
//!
//! Two writes of one row store it one after the other, and may index it in
//! the other order, or index it after a delete took it out: the index would
//! then hold for good a vector storage does not. So a write ends by indexing
//! again, from storage, those of its rows another write changed since it
//! stored them ([`Collection::settle_index`]).

use std::sync::Arc;

use crate::collection::types::Collection;
use crate::lock_audit::Mutex;

/// The ids of each write between its stores and its index, one sorted list
/// per write.
///
/// Its lock is a leaf: nothing is taken while it is held.
#[derive(Default)]
pub(crate) struct StoringRows(Mutex<Vec<Arc<[u64]>>>);

/// One write's ids, named for as long as this lives.
#[must_use = "the ids are named only while this lives"]
pub(crate) struct Storing<'s> {
    rows: &'s StoringRows,
    ids: Arc<[u64]>,
}

impl StoringRows {
    /// Names `ids` until what this returns is dropped: from before the write
    /// stores them until the index holds them, or a queue every search reads
    /// (`collection/search/pending.rs`) does.
    pub(crate) fn begin(&self, ids: impl Iterator<Item = u64>) -> Storing<'_> {
        let mut ids: Vec<u64> = ids.collect();
        ids.sort_unstable();
        let ids: Arc<[u64]> = ids.into();
        self.0.lock().push(Arc::clone(&ids));
        Storing { rows: self, ids }
    }

    /// The ids of every write named now.
    pub(crate) fn now(&self) -> Vec<Arc<[u64]>> {
        self.0.lock().clone()
    }
}

impl Collection {
    /// Ends a write that stored the rows `storing` names at the revision
    /// `stored_at` of the vector store, then indexed them: those stored or
    /// deleted since are brought in the index to what storage holds. Whichever
    /// of two writes indexes last, storage decides.
    ///
    /// LOCK ORDER: vector_storage(2), read, released; then as
    /// [`Collection::index_current`].
    pub(super) fn settle_index(&self, storing: Storing<'_>, stored_at: u64) {
        let changed = {
            let vectors = self.storage.vector_storage.read();
            vectors.changes().changed_since(stored_at)
        };
        let mut again = match changed {
            Some(mut changed) => {
                changed.retain(|id| storing.ids.binary_search(id).is_ok());
                changed
            }
            None => storing.ids.to_vec(),
        };
        if !again.is_empty() {
            again.sort_unstable();
            again.dedup();
            self.index_current(&again);
        }
        drop(storing);
    }
}

impl Drop for Storing<'_> {
    fn drop(&mut self) {
        let mut writes = self.rows.0.lock();
        if let Some(at) = writes.iter().position(|ids| Arc::ptr_eq(ids, &self.ids)) {
            writes.swap_remove(at);
        }
    }
}
