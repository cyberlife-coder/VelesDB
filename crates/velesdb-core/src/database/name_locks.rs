//! One lock per collection name, for the operations that decide what a
//! name is: a create, a delete, the open of a collection found on disk.
//!
//! A registry lock cannot do it. A create looks at the registries and at
//! the directory, makes the directory, writes the collection and only
//! then registers it; a getter that finds the name in no registry opens
//! what is on disk. Two of them on one name, each seeing the name free or
//! the directory there, would open one collection twice — two handles
//! over one set of files, each with its own WAL offsets — or delete what
//! the other is creating. Holding a registry's write lock across a create
//! would serialise every collection behind one that is being written.
//!
//! So each name has its own lock, held across the whole decision. Names
//! do not wait for each other.
//!
//! # Lock order
//!
//! A name's lock is taken before every other lock of the database
//! (`docs/CONCURRENCY_MODEL.md`), and one thread holds one name at a time.
//! It is not reentrant: what runs under it does not call a create, a
//! delete or a getter of the same name. The observer is told of a create
//! or a delete after the lock is released.

use std::collections::HashSet;

/// The names being decided. A name in `held` is locked.
#[derive(Debug, Default)]
pub(super) struct NameLocks {
    held: parking_lot::Mutex<HashSet<String>>,
    released: parking_lot::Condvar,
}

/// A collection name, locked until this is dropped.
#[derive(Debug)]
pub(super) struct NameLock<'a> {
    locks: &'a NameLocks,
    name: &'a str,
}

impl NameLocks {
    /// Locks `name`, waiting while another thread holds it.
    pub(super) fn lock<'a>(&'a self, name: &'a str) -> NameLock<'a> {
        let mut held = self.held.lock();
        while held.contains(name) {
            self.released.wait(&mut held);
        }
        held.insert(name.to_string());
        drop(held);
        NameLock { locks: self, name }
    }

    /// Whether `name` is locked, by any thread.
    #[cfg(test)]
    pub(super) fn is_locked(&self, name: &str) -> bool {
        self.held.lock().contains(name)
    }
}

impl<'a> NameLock<'a> {
    pub(super) fn name(&self) -> &'a str {
        self.name
    }
}

impl Drop for NameLock<'_> {
    fn drop(&mut self) {
        self.locks.held.lock().remove(self.name);
        self.locks.released.notify_all();
    }
}

#[cfg(test)]
#[path = "name_locks_tests.rs"]
mod tests;
