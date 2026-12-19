//! Whether a collection directory is still the collection's: one gate per
//! directory, held by every write for as long as it writes.
//!
//! A collection handle — a `Collection` and every wrapper and binding
//! object that holds one — outlives a delete of its collection: the
//! caller keeps it. Its files are then not the collection's any more: the
//! directory is removed, and a create of the same name may make a new
//! collection there. A write through the kept handle must not reach it.
//!
//! The gate is the one owner of that question. Each canonical directory
//! has one [`DirLife`] for the process ([`life_for`]): every handle opened
//! on the collection, and every WAL appender of its directory
//! (`index::wal_appender`), holds the one of the directory as it was when
//! they were opened. A write enters it ([`DirLife::enter`]) before it
//! touches the directory — a file it opens or creates by path, a store it
//! writes through, a WAL it appends to — and holds what it gets,
//! [`Alive`], until it ends: the check and the write are one critical
//! section. A delete ends the life ([`DirLife::end`]): it waits until no
//! write is in, keeps new ones out while it removes the directory, and
//! then marks the life dead ([`Ending::confirm`]) and forgets it
//! ([`forget`]): every write through a handle that held it is refused
//! from then on with [`Error::CollectionDropped`], and the next open of
//! the directory gets a new life. A delete that fails gives the life back
//! alive ([`Ending`] dropped unconfirmed): the collection takes writes as
//! before.
//!
//! # Lock order
//!
//! The gate comes before every lock of the collection: a write enters it
//! first, and takes its locks inside. Entering is reentrant for a thread
//! that is already in — a write that calls another write method enters
//! again without waiting — so the gate cannot deadlock against itself.
//! While a delete waits for the writes in, or removes the directory, a
//! thread that is not in yet waits at the gate, holding no lock of the
//! collection: the writes that are in finish, and the delete goes on.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::ThreadId;

use crate::error::{Error, Result};

/// The life of every canonical directory in use. An entry goes once
/// nothing holds its life but this map ([`life_for`]), or its directory is
/// forgotten ([`forget`]).
static LIVES: parking_lot::Mutex<BTreeMap<PathBuf, Arc<DirLife>>> =
    parking_lot::Mutex::new(BTreeMap::new());

/// `dir`, canonicalized; as given when it cannot be (it is not there).
#[must_use]
pub(crate) fn canonical(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// The life of the collection directory `dir`: the one every handle and
/// WAL appender opened on it holds, made alive for the directory's first
/// writer, or its first after it was forgotten.
#[must_use]
pub(crate) fn life_for(dir: &Path) -> Arc<DirLife> {
    let dir = canonical(dir);
    let mut lives = LIVES.lock();
    lives.retain(|_, life| Arc::strong_count(life) > 1);
    let life = Arc::clone(
        lives
            .entry(dir)
            .or_insert_with_key(|dir| Arc::new(DirLife::new(name_of(dir)))),
    );
    drop(lives);
    life
}

/// The life registered for the canonical directory `dir`, if something
/// holds one.
#[must_use]
pub(crate) fn registered(dir: &Path) -> Option<Arc<DirLife>> {
    LIVES.lock().get(dir).cloned()
}

/// Forgets the life of the canonical directory `dir`: the next writer of
/// the directory gets a new one. The life itself is ended by the caller
/// ([`DirLife::end`]).
pub(crate) fn forget(dir: &Path) {
    LIVES.lock().remove(dir);
}

/// The name a refusal gives a collection: its directory's.
fn name_of(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Whether a collection directory is still the collection's, and the
/// writes in it. See the module documentation.
#[derive(Debug)]
pub(crate) struct DirLife {
    /// The collection's name, for the refusal.
    name: String,
    state: parking_lot::Mutex<LifeState>,
    /// Notified when the last write leaves, and when an end is confirmed
    /// or given up.
    changed: parking_lot::Condvar,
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
            state: parking_lot::Mutex::new(LifeState {
                alive: true,
                ending: false,
                writers: Vec::new(),
            }),
            changed: parking_lot::Condvar::new(),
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
        let me = std::thread::current().id();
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
        let me = std::thread::current().id();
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
    const fn of(life: &'a DirLife) -> Self {
        Self {
            life,
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for Alive<'_> {
    fn drop(&mut self) {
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

#[cfg(test)]
#[path = "dir_life_tests.rs"]
mod tests;
