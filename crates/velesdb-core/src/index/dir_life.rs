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
//! then marks the life dead ([`confirm`](gate::Ending::confirm)) and forgets it
//! ([`forget`]): every write through a handle that held it is refused
//! from then on with [`Error::CollectionDropped`](crate::Error::CollectionDropped), and the next open of
//! the directory gets a new life. A delete that fails gives the life back
//! alive ([`Ending`](gate::Ending) dropped unconfirmed): the collection takes writes as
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
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod gate;
#[cfg(all(test, loom))]
mod gate_loom_tests;

#[cfg(test)]
pub(crate) use gate::gates_entered;
pub(crate) use gate::{Alive, DirLife};

/// What the gate waits with, and tells its threads apart by.
mod sync {
    pub(super) use parking_lot::{Condvar, Mutex};
    pub(super) use std::thread::{current, ThreadId};
}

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

#[cfg(test)]
#[path = "dir_life_tests.rs"]
mod tests;
