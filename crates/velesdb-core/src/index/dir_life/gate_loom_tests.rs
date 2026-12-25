//! The directory gate under loom: `gate.rs` itself, over loom's mutex and
//! condition variable, run through every interleaving of a write, a flush
//! and a delete that loom's preemption bound allows.
//!
//! ```bash
//! LOOM_MAX_PREEMPTIONS=3 RUSTFLAGS="--cfg loom" cargo test -p velesdb-core --features loom,persistence dir_life::gate_loom -- --test-threads=1
//! ```
//!
//! loom fails a run in which every thread waits, so a model that ends says
//! that no interleaving deadlocks.

use std::sync::Arc;

use loom::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use loom::thread::{spawn, JoinHandle};

use gate::DirLife;

use crate::pools::Awaited;
use crate::Error;

#[path = "gate.rs"]
mod gate;

/// loom's primitives under the signatures of `parking_lot`'s the gate uses.
mod sync {
    use std::ops::{Deref, DerefMut};

    pub(super) use loom::thread::{current, ThreadId};

    const POISONED: &str = "test: no thread of a model panics in the gate";

    #[derive(Debug)]
    pub(super) struct Mutex<T>(loom::sync::Mutex<T>);

    /// Empty only inside [`Condvar::wait`].
    pub(super) struct Guard<'a, T>(Option<loom::sync::MutexGuard<'a, T>>);

    impl<T> Mutex<T> {
        pub(super) fn new(value: T) -> Self {
            Self(loom::sync::Mutex::new(value))
        }

        pub(super) fn lock(&self) -> Guard<'_, T> {
            Guard(Some(self.0.lock().expect(POISONED)))
        }
    }

    impl<T> Deref for Guard<'_, T> {
        type Target = T;

        fn deref(&self) -> &T {
            self.0.as_ref().expect("test: held")
        }
    }

    impl<T> DerefMut for Guard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            self.0.as_mut().expect("test: held")
        }
    }

    #[derive(Debug)]
    pub(super) struct Condvar(loom::sync::Condvar);

    impl Condvar {
        pub(super) fn new() -> Self {
            Self(loom::sync::Condvar::new())
        }

        pub(super) fn wait<T>(&self, guard: &mut Guard<'_, T>) {
            let held = guard.0.take().expect("test: held");
            guard.0 = Some(self.0.wait(held).expect(POISONED));
        }

        pub(super) fn notify_all(&self) {
            self.0.notify_all();
        }
    }
}

/// A collection directory: its gate, and whether it is there.
struct Dir {
    life: DirLife,
    there: AtomicBool,
    /// Whether something else may be in its place.
    given_away: AtomicBool,
    /// How many writes are in it, those that close a store left out.
    writes: AtomicUsize,
}

impl Dir {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            life: DirLife::new("docs".to_string()),
            there: AtomicBool::new(true),
            given_away: AtomicBool::new(false),
            writes: AtomicUsize::new(0),
        })
    }

    /// A write, or a flush: in the directory only while it is there, and
    /// refused by name once it is not. One that calls another enters twice.
    fn write(&self) {
        match self.life.enter() {
            Ok(_alive) => {
                self.writes.fetch_add(1, Ordering::Relaxed);
                assert!(self.there.load(Ordering::Relaxed), "in a removed directory");
                let nested = self.life.enter().expect("a thread in enters again");
                assert!(self.there.load(Ordering::Relaxed));
                drop(nested);
                self.writes.fetch_sub(1, Ordering::Relaxed);
            }
            Err(refused) => {
                assert!(matches!(&refused, Error::CollectionDropped(name) if name == "docs"));
                assert!(
                    !self.there.load(Ordering::Relaxed),
                    "refused while it is there"
                );
            }
        }
    }

    /// A store that is closed: it writes in the directory, or not at all once
    /// a delete removed it, and waits for none.
    fn close(&self) {
        if let Some(_closing) = self.life.enter_to_close() {
            assert!(!self.given_away.load(Ordering::Relaxed), "another's");
        }
    }

    /// A delete; `removed` is whether it could move the directory.
    fn delete(&self, removed: bool) {
        let ending = self.life.end();
        assert_eq!(self.writes.load(Ordering::Relaxed), 0, "a write is in");
        assert!(self.life.is_ending());
        if removed {
            self.there.store(false, Ordering::Relaxed);
            ending.confirm();
            assert_eq!(self.life.writers(), 0, "a store is being closed");
            self.given_away.store(true, Ordering::Relaxed);
        }
    }

    fn on_a_thread(self: &Arc<Self>, act: fn(&Self)) -> JoinHandle<()> {
        let dir = Arc::clone(self);
        spawn(move || act(&dir))
    }
}

/// A write, a flush and a delete at once.
fn model(removed: bool, write: fn(&Dir)) {
    loom::model(move || {
        let dir = Dir::new();
        let threads = [dir.on_a_thread(write), dir.on_a_thread(Dir::write)];
        dir.delete(removed);
        for thread in threads {
            thread.join().expect("test: a thread of the model");
        }
        assert_eq!(Awaited::held(), 0, "every write left");
    });
}

/// The delete closes a store of its own while it holds the life, too.
#[test]
fn a_store_that_closes_beside_a_delete_writes_before_it_ends() {
    model(true, |dir| {
        dir.close();
        dir.write();
    });
    loom::model(|| {
        let dir = Dir::new();
        let closing = dir.on_a_thread(Dir::close);
        let ending = dir.life.end();
        dir.close();
        ending.confirm();
        dir.given_away.store(true, Ordering::Relaxed);
        closing.join().expect("test: a thread of the model");
    });
}

#[test]
fn a_write_and_a_flush_are_whole_or_refused_beside_a_delete() {
    model(true, Dir::write);
}

/// A write that waited at the gate of a delete that could not move the
/// directory goes on: none is refused, none waits for ever.
#[test]
fn a_write_and_a_flush_go_on_after_a_delete_that_failed() {
    model(false, |dir| {
        dir.write();
        assert!(dir.life.is_alive());
    });
}

/// What an observer may do: delete the collection it hears a write of,
/// with a flush and another delete running. The write left the gate first
/// (`Collection::run_write`), and nothing waits for ever.
#[test]
fn a_write_that_left_the_gate_may_delete_the_collection() {
    model(true, |dir| {
        dir.write();
        dir.delete(true);
    });
}

/// The same from inside the gate waits for itself, which is why no foreign
/// code runs there. That loom finds it says the models above would.
#[test]
#[should_panic(expected = "deadlock")]
fn a_write_that_deletes_from_inside_the_gate_waits_for_itself() {
    model(true, |dir| {
        let _alive = dir.life.enter();
        dir.delete(true);
    });
}
