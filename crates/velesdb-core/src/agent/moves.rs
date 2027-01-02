//! What keeps the memories whole for whoever reads or replaces them.
//!
//! An event that becomes a fact is two writes, of two collections: the fact,
//! then the removal of the event. A restore is many: the entries of each
//! memory, then the removal of the others. Seen in the middle, an event is
//! there twice or not at all; and of two restores at once, each would remove
//! the entries of the other.

use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::error::AgentMemoryError;

/// One per database, as its views share its rows.
///
/// LOCK ORDER: taken with no other lock held, before every lock of a write.
/// Nothing of a caller runs under it: the observer is told after
/// (`Collection::run_untold`), and the read gate asked before.
#[derive(Default)]
pub(crate) struct EventMoves {
    /// Whether a restore is under way.
    restoring: RwLock<bool>,
}

/// A restore under way, until it is dropped.
pub(crate) struct Restoring<'a>(&'a EventMoves);

impl EventMoves {
    /// Held while one event moves; `None` while a restore is under way, and
    /// the event must not move then.
    pub(super) fn moving(&self) -> Option<RwLockReadGuard<'_, bool>> {
        let restoring = self.restoring.read();
        (!*restoring).then_some(restoring)
    }

    /// Waits for the events that are moving, then keeps every other still,
    /// and has no restore begin. They wait for it in turn: held for the read
    /// of the memories, and nothing else.
    ///
    /// # Errors
    ///
    /// [`AgentMemoryError::RestoreUnderWay`]. It is not waited for: a restore
    /// needs the thread pools, and the thread that asks may be one of theirs,
    /// or the observer that the restore is telling.
    pub(super) fn still(&self) -> Result<RwLockWriteGuard<'_, bool>, AgentMemoryError> {
        let restoring = self.restoring.write();
        if *restoring {
            return Err(AgentMemoryError::RestoreUnderWay);
        }
        Ok(restoring)
    }

    /// Waits for the events that are moving, then has no event move, no
    /// memory read whole and no other restore begin until the guard is
    /// dropped. No lock is held meanwhile, for the reason [`Self::still`]
    /// gives.
    ///
    /// # Errors
    ///
    /// As [`Self::still`].
    pub(super) fn restoring(&self) -> Result<Restoring<'_>, AgentMemoryError> {
        *self.still()? = true;
        Ok(Restoring(self))
    }

    /// Whether an event is moving now.
    #[cfg(test)]
    pub(super) fn is_moving(&self) -> bool {
        self.restoring.try_write().is_none()
    }
}

impl Drop for Restoring<'_> {
    fn drop(&mut self) {
        *self.0.restoring.write() = false;
    }
}
