//! The gate of one collection directory: [`DirLife`], what a write holds
//! while it is in ([`Alive`]) and what a delete holds while it ends the
//! life ([`Ending`]).
//!
//! Its mutex, its condition variable and its thread identity come from the
//! `sync` module beside it, so that `gate_loom_tests.rs` runs this very
//! source under every interleaving loom finds: it mounts the file a second
//! time, next to a `sync` of loom's.

use std::marker::PhantomData;

use super::sync::{current, Condvar, Mutex, ThreadId};
use crate::error::{Error, Result};

/// Whether a collection directory is still the collection's, and the
/// writes in it. See [`dir_life`](crate::index::dir_life).
#[derive(Debug)]
pub(crate) struct DirLife {
    /// The collection's name, for the refusal.
    name: String,
    state: Mutex<LifeState>,
    /// Notified when the last write leaves, and when an end is confirmed
    /// or given up.
    changed: Condvar,
}

#[derive(Debug)]
struct LifeState {
    alive: bool,
    /// A delete waits for the writes in, or holds the life while it
    /// removes the directory: a thread not in yet waits.
    ending: bool,
    /// The threads in, each with how many times it entered.
    writers: Vec<(ThreadId, usize)>,
}

impl DirLife {
    /// A life, alive, of the collection `name`.
    #[must_use]
    pub(crate) fn new(name: String) -> Self {
        Self {
            name,
            state: Mutex::new(LifeState {
                alive: true,
                ending: false,
                writers: Vec::new(),
            }),
            changed: Condvar::new(),
        }
    }

    /// Enters the directory for a write: the write goes on while the
    /// returned [`Alive`] is held, and no delete removes the directory
    /// until it is dropped. A thread already in enters again at once; one
    /// that is not waits while a delete is ending the life.
    ///
    /// # Errors
    ///
    /// [`Error::CollectionDropped`] once the life ended: the collection
    /// was deleted since the handle was opened.
    pub(crate) fn enter(&self) -> Result<Alive<'_>> {
        let me = current().id();
        let mut state = self.state.lock();
        loop {
            if let Some(entry) = state.writers.iter_mut().find(|(id, _)| *id == me) {
                entry.1 += 1;
                break;
            }
            if !state.alive {
                drop(state);
                return Err(Error::CollectionDropped(self.name.clone()));
            }
            if !state.ending {
                state.writers.push((me, 1));
                break;
            }
            self.changed.wait(&mut state);
        }
        drop(state);
        Ok(Alive::of(self))
    }

    /// Whether the life has not ended.
    #[cfg(test)]
    pub(crate) fn is_alive(&self) -> bool {
        self.state.lock().alive
    }

    /// How many threads are in.
    #[cfg(test)]
    pub(crate) fn writers(&self) -> usize {
        self.state.lock().writers.len()
    }

    /// Whether a delete is ending the life.
    #[cfg(test)]
    pub(crate) fn is_ending(&self) -> bool {
        self.state.lock().ending
    }

    /// Starts ending the life: keeps new writes out, and waits until the
    /// writes in have left. The life stays alive until the returned
    /// [`Ending`] is confirmed; dropped unconfirmed, it is given back and
    /// the writes that waited go on.
    pub(crate) fn end(&self) -> Ending<'_> {
        let mut state = self.state.lock();
        while state.ending {
            self.changed.wait(&mut state);
        }
        state.ending = true;
        while !state.writers.is_empty() {
            self.changed.wait(&mut state);
        }
        drop(state);
        Ending {
            life: self,
            confirmed: false,
        }
    }

    /// One write of this thread left.
    fn leave(&self) {
        let me = current().id();
        let mut state = self.state.lock();
        if let Some(at) = state.writers.iter().position(|(id, _)| *id == me) {
            state.writers[at].1 -= 1;
            if state.writers[at].1 == 0 {
                state.writers.swap_remove(at);
            }
        }
        let last = state.writers.is_empty();
        drop(state);
        if last {
            self.changed.notify_all();
        }
    }

    /// Ends or gives back the life a delete held.
    fn settle(&self, ended: bool) {
        let mut state = self.state.lock();
        state.ending = false;
        state.alive &= !ended;
        drop(state);
        self.changed.notify_all();
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread is in a directory.
    static ENTERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times this thread is in a directory, whichever: zero where
/// foreign code runs (`collection/write_telemetry.rs`).
#[cfg(test)]
pub(crate) fn gates_entered() -> usize {
    ENTERED.with(std::cell::Cell::get)
}

/// A write in a collection directory, entered ([`DirLife::enter`]): the
/// directory is the collection's until this is dropped. Held by the thread
/// that entered.
#[must_use = "the write is in the directory only while this is held"]
#[derive(Debug)]
pub(crate) struct Alive<'a> {
    life: &'a DirLife,
    /// Left on the thread that entered: the life counts its writers by
    /// thread.
    _thread_bound: PhantomData<*const ()>,
}

impl<'a> Alive<'a> {
    fn of(life: &'a DirLife) -> Self {
        #[cfg(test)]
        ENTERED.with(|entered| entered.set(entered.get() + 1));
        Self {
            life,
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for Alive<'_> {
    fn drop(&mut self) {
        #[cfg(test)]
        ENTERED.with(|entered| entered.set(entered.get() - 1));
        self.life.leave();
    }
}

/// A life a delete holds: no write is in, and none enters, until this is
/// confirmed — the life ends — or dropped — the life goes on.
#[must_use = "the life is given back, alive, when this is dropped unconfirmed"]
#[derive(Debug)]
pub(crate) struct Ending<'a> {
    life: &'a DirLife,
    confirmed: bool,
}

impl Ending<'_> {
    /// Ends the life: every write through it is refused from now on.
    pub(crate) fn confirm(mut self) {
        self.confirmed = true;
    }
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        self.life.settle(self.confirmed);
    }
}
