//! What keeps an event that becomes a fact in one of the two memories, and
//! only one, for whoever reads or replaces both of them.
//!
//! A consolidation writes the fact, then removes the event: two writes, of two
//! collections. A snapshot that read one collection before them and the other
//! after would hold the event twice, or not at all, and so would a memory
//! restored meanwhile.

use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};

/// One per database, as its views share its rows.
///
/// LOCK ORDER: taken with no other lock held, before every lock of a write.
/// Nothing of a caller runs under it: the observer is told after
/// (`Collection::run_untold`), and the read gate asked before.
#[derive(Default)]
pub(crate) struct EventMoves {
    /// How many restores are under way.
    restores: RwLock<usize>,
}

/// Keeps the consolidations out for as long as it lives.
pub(crate) struct Restoring<'a>(&'a EventMoves);

impl EventMoves {
    /// Held while one event moves; `None` while a restore is under way, and
    /// the event must not move then.
    pub(super) fn moving(&self) -> Option<RwLockReadGuard<'_, usize>> {
        let restores = self.restores.read();
        (*restores == 0).then_some(restores)
    }

    /// Waits for the events that are moving, then keeps every other still.
    /// The moves wait for it in turn: held for the read of the two memories,
    /// and nothing else.
    pub(super) fn still(&self) -> RwLockWriteGuard<'_, usize> {
        self.restores.write()
    }

    /// Waits for the events that are moving, then has no event move until the
    /// guard is dropped. No lock is held meanwhile: a restore waits for the
    /// thread pools.
    pub(super) fn restoring(&self) -> Restoring<'_> {
        *self.still() += 1;
        Restoring(self)
    }

    /// Whether an event is moving now.
    #[cfg(test)]
    pub(super) fn is_moving(&self) -> bool {
        self.restores.try_write().is_none()
    }
}

impl Drop for Restoring<'_> {
    fn drop(&mut self) {
        *self.0.still() -= 1;
    }
}
