//! The writes running now: the rows each stores or deletes, and which of them
//! another write touches meanwhile.
//!
//! A write stores a vector, then indexes it. In between the index finds the
//! row by its old vector while storage returns the new one, so a search must
//! know which rows are in that state: it scores them on what storage holds
//! (`collection/search/rewritten.rs`).
//!
//! Two writes of one row store it one after the other, and may index it in
//! the other order, or index it after a delete took it out: the index would
//! then hold for good a vector storage does not. So a write ends by indexing
//! again, from storage, those of its rows another write shared with it
//! ([`Collection::settle_index`]). Two writes share a row when both name it
//! and neither had ended when the other began: that is noted as the second
//! one begins, so nothing has to be looked up, or remembered, afterwards.

use std::sync::Arc;

use crate::collection::types::Collection;
use crate::lock_audit::Mutex;

/// The writes running now.
///
/// Its lock is a leaf: nothing is taken while it is held.
#[derive(Default)]
pub(crate) struct StoringRows(Mutex<Writes>);

#[derive(Default)]
struct Writes {
    running: Vec<Running>,
    /// How many began, ended or not.
    begun: u64,
    /// Whether one ended with a row the index may hold on another vector
    /// than the stored one: it could not be read, or the graph refused it.
    left_unindexed: bool,
}

/// A moment no write was running ([`StoringRows::idle`]): how many had begun.
#[derive(Clone, Copy)]
pub(crate) struct Idle(u64);

struct Running {
    /// The ids it writes, each once, sorted.
    ids: Arc<[u64]>,
    /// Those another running write names too, repeats included.
    shared: Vec<u64>,
}

/// One write's ids, named for as long as this lives.
#[must_use = "the ids are named only while this lives"]
pub(crate) struct Storing<'s> {
    rows: &'s StoringRows,
    ids: Arc<[u64]>,
}

impl StoringRows {
    /// Names `ids` until what this returns is dropped: from before the write
    /// stores or deletes them until the index follows, or a queue every
    /// search reads (`collection/search/pending.rs`) holds them.
    pub(crate) fn begin(&self, ids: impl Iterator<Item = u64>) -> Storing<'_> {
        let mut ids: Vec<u64> = ids.collect();
        ids.sort_unstable();
        ids.dedup();
        let ids: Arc<[u64]> = ids.into();
        let mut shared = Vec::new();
        let mut writes = self.0.lock();
        writes.begun += 1;
        for other in &mut writes.running {
            let both = common(&ids, &other.ids);
            other.shared.extend_from_slice(&both);
            shared.extend(both);
        }
        writes.running.push(Running {
            ids: Arc::clone(&ids),
            shared,
        });
        drop(writes);
        Storing { rows: self, ids }
    }

    /// The ids of every write named now, a sorted list each.
    pub(crate) fn now(&self) -> Vec<Arc<[u64]>> {
        let writes = self.0.lock();
        let ids = |write: &Running| Arc::clone(&write.ids);
        writes.running.iter().map(ids).collect()
    }

    /// This moment, if no write is running and each that ended left its rows
    /// indexed, or in a queue.
    pub(crate) fn idle(&self) -> Option<Idle> {
        let writes = self.0.lock();
        let idle = writes.running.is_empty() && !writes.left_unindexed;
        idle.then_some(Idle(writes.begun))
    }

    /// Whether no write began since `idle`.
    pub(crate) fn idle_since(&self, idle: Idle) -> bool {
        self.0.lock().begun == idle.0
    }

    /// Notes that a write ends with a row the index does not follow: no save
    /// of this index says it holds what is stored, until an open compares
    /// them.
    pub(super) fn note_unindexed(&self) {
        self.0.lock().left_unindexed = true;
    }
}

/// The ids two sorted lists both hold: each of the shorter one looked up in
/// what is left of the longer.
fn common(a: &[u64], b: &[u64]) -> Vec<u64> {
    let (short, mut long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut both = Vec::new();
    for &id in short {
        long = &long[long.partition_point(|&held| held < id)..];
        match long.first() {
            Some(&first) if first == id => both.push(id),
            Some(_) => {}
            None => break,
        }
    }
    both
}

impl Storing<'_> {
    /// The ids another write shared with this one so far, each once.
    fn shared(&self) -> Vec<u64> {
        let mut writes = self.rows.0.lock();
        let own = writes.running.iter_mut().find(|write| self.is(write));
        let mut shared = own.map_or_else(Vec::new, |own| std::mem::take(&mut own.shared));
        drop(writes);
        shared.sort_unstable();
        shared.dedup();
        shared
    }

    fn is(&self, write: &Running) -> bool {
        Arc::ptr_eq(&write.ids, &self.ids)
    }
}

impl Collection {
    /// Ends a write that stored the rows `storing` names, then indexed them:
    /// those another write shared are brought in the index to what storage
    /// holds. Whichever of two writes indexes last, it ends here after, and
    /// storage decides.
    ///
    /// LOCK ORDER: the leaf lock of the running writes, released; then as
    /// [`Collection::index_as_stored`].
    pub(super) fn settle_index(&self, storing: Storing<'_>) {
        let shared = storing.shared();
        self.index_as_stored(&shared);
        drop(storing);
    }

    /// Brings those of `ids` the index maps to another vector than the stored
    /// one, or to none, to what storage holds. A row whose node holds it and
    /// waits to be linked is left to its queue.
    ///
    /// LOCK ORDER: as [`Collection::index_current`].
    pub(super) fn index_as_stored(&self, ids: &[u64]) {
        let wrong = self.not_mapped_as_stored(ids);
        if self.index_current(&wrong).len() < wrong.len() {
            self.storage.storing.note_unindexed();
        }
    }
}

impl Drop for Storing<'_> {
    fn drop(&mut self) {
        let mut writes = self.rows.0.lock();
        // A write that panicked may have stored rows it did not index.
        writes.left_unindexed |= std::thread::panicking();
        if let Some(at) = writes.running.iter().position(|write| self.is(write)) {
            writes.running.swap_remove(at);
        }
    }
}
