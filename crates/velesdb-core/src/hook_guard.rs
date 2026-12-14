//! The guard every test hook of this crate is armed through.
//!
//! A hook — a closure a test has an operation run at a point inside it, or
//! a fault it has an operation fail with — is set on the calling thread and
//! consumed by the operation that reaches it. Left to itself it has two
//! failure modes: an operation that never reaches the point leaves the test
//! waiting for what the hook was to do, and leaves the hook on the thread
//! for whatever test runs there next. So an arming function returns an
//! [`Armed`], and the hook lives as long as it does:
//!
//! - dropped, it disarms the hook, reached or not;
//! - a hook that had to be reached ([`Armed::required`]) and was not fails
//!   the test there, with the name of the hook.
//!
//! A hook module keeps each of its hooks in a thread-local [`Slot`], which
//! arms it through the guard. A slot holds one hook at a time, under an id:
//!
//! - arming a slot that is armed fails the test there — the second hook
//!   would replace the first, whose guard would then find "its" slot
//!   emptied by the operation and pass for reached;
//! - a guard disarms only the hook it armed. One whose hook was reached,
//!   and that is dropped after the slot was armed again, leaves the newer
//!   hook alone.
//!
//! A module that queues several hooks for one point keeps a list with ids
//! of its own and hands the guard the closure that removes one
//! ([`Armed::required`], [`Armed::optional`]).

use std::cell::{Cell, RefCell};
use std::thread::LocalKey;

/// A hook armed on this thread. See the module documentation.
#[must_use = "the hook is disarmed when this guard is dropped: bind it for as long as the hook may be reached"]
pub(crate) struct Armed {
    what: &'static str,
    required: bool,
    disarm: Option<Box<dyn FnOnce() -> bool>>,
}

impl Armed {
    /// A hook the test relies on being reached: dropping the guard with the
    /// hook still armed fails the test. `disarm` empties the hook's slot
    /// and says whether the hook was still in it.
    pub(crate) fn required(what: &'static str, disarm: impl FnOnce() -> bool + 'static) -> Self {
        Self {
            what,
            required: true,
            disarm: Some(Box::new(disarm)),
        }
    }

    /// A hook that may or may not be reached — one that reports an event
    /// which need not happen, or one that stays armed however often it is
    /// reached. Dropping the guard only disarms it.
    pub(crate) fn optional(what: &'static str, disarm: impl FnOnce() -> bool + 'static) -> Self {
        Self {
            what,
            required: false,
            disarm: Some(Box::new(disarm)),
        }
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        let unreached = self.disarm.take().is_some_and(|disarm| disarm());
        // A test already failing keeps its own message.
        assert!(
            !(unreached && self.required) || std::thread::panicking(),
            "test hook never reached: {}",
            self.what
        );
    }
}

/// One hook or fault of a hook module, kept per thread and armed through a
/// guard. See the module documentation.
pub(crate) struct Slot<T> {
    armed: RefCell<Option<(u64, T)>>,
    armings: Cell<u64>,
}

impl<T: 'static> Slot<T> {
    /// An empty slot: the initial value of a `thread_local!`.
    pub(crate) const fn new() -> Self {
        Self {
            armed: RefCell::new(None),
            armings: Cell::new(0),
        }
    }

    /// Arms `slot` with a hook the test relies on being reached
    /// ([`Armed::required`]).
    ///
    /// # Panics
    ///
    /// If the slot is armed already.
    pub(crate) fn required(slot: &'static LocalKey<Self>, what: &'static str, hook: T) -> Armed {
        let id = slot.with(|slot| slot.arm(what, hook));
        Armed::required(what, move || slot.with(|slot| slot.disarm(id)))
    }

    /// Arms `slot` with a hook that may not be reached, or that stays armed
    /// however often it is ([`Armed::optional`]).
    ///
    /// # Panics
    ///
    /// If the slot is armed already.
    pub(crate) fn optional(slot: &'static LocalKey<Self>, what: &'static str, hook: T) -> Armed {
        let id = slot.with(|slot| slot.arm(what, hook));
        Armed::optional(what, move || slot.with(|slot| slot.disarm(id)))
    }

    fn arm(&self, what: &'static str, hook: T) -> u64 {
        let mut armed = self.armed.borrow_mut();
        assert!(armed.is_none(), "test hook armed twice: {what}");
        let id = self.armings.get();
        self.armings.set(id + 1);
        *armed = Some((id, hook));
        id
    }

    /// Empties the slot if it still holds the hook armed as `id`; whether
    /// it did.
    fn disarm(&self, id: u64) -> bool {
        let mut armed = self.armed.borrow_mut();
        let own = armed.as_ref().is_some_and(|(held, _)| *held == id);
        if own {
            *armed = None;
        }
        own
    }

    /// The hook, taken out of the slot: the operation reached it.
    pub(crate) fn take(&self) -> Option<T> {
        self.take_if(|_| true)
    }

    /// The hook, taken out of the slot if it is one `wanted` selects.
    pub(crate) fn take_if(&self, wanted: impl FnOnce(&T) -> bool) -> Option<T> {
        let mut armed = self.armed.borrow_mut();
        if armed.as_ref().is_some_and(|(_, hook)| wanted(hook)) {
            return armed.take().map(|(_, hook)| hook);
        }
        None
    }

    /// Whether a hook is armed: a fault that lasts as long as its guard
    /// and has nothing to say but that it is there.
    pub(crate) fn is_armed(&self) -> bool {
        self.armed.borrow().is_some()
    }

    /// What `read` makes of the hook, which stays armed: a fault that
    /// lasts as long as its guard.
    pub(crate) fn read<R>(&self, read: impl FnOnce(&T) -> R) -> Option<R> {
        self.armed.borrow().as_ref().map(|(_, hook)| read(hook))
    }

    /// Replaces the hook by what `step` makes of it, under the same id —
    /// `None` empties the slot: a fault that counts down to the operation
    /// it fails.
    pub(crate) fn step(&self, step: impl FnOnce(T) -> Option<T>) {
        let mut armed = self.armed.borrow_mut();
        if let Some((id, hook)) = armed.take() {
            *armed = step(hook).map(|next| (id, next));
        }
    }

    /// Runs `run` on the hook, which stays armed, with the slot free
    /// meanwhile: the hook may reach the operation that reaches it.
    pub(crate) fn lend(&self, run: impl FnOnce(&mut T)) {
        let Some((id, mut hook)) = self.armed.borrow_mut().take() else {
            return;
        };
        run(&mut hook);
        let mut armed = self.armed.borrow_mut();
        if armed.is_none() {
            *armed = Some((id, hook));
        }
    }
}

#[cfg(test)]
#[path = "hook_guard_tests.rs"]
mod tests;
