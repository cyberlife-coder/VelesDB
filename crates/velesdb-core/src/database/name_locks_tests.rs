//! Tests for the per-name locks, on [`NameLocks`] alone. What a create, a
//! delete and a getter make of them is in `name_lock_tests.rs`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::NameLocks;

#[test]
fn a_name_is_locked_until_its_lock_is_dropped() {
    let locks = NameLocks::default();

    let held = locks.lock("docs");
    assert!(locks.is_locked("docs"));
    assert_eq!(held.name(), "docs");
    drop(held);

    assert!(!locks.is_locked("docs"));
    drop(locks.lock("docs"));
}

#[test]
fn another_name_does_not_wait() {
    let locks = NameLocks::default();
    let _docs = locks.lock("docs");

    let _other = locks.lock("other");

    assert!(locks.is_locked("docs") && locks.is_locked("other"));
}

#[test]
fn a_second_lock_of_a_name_waits_for_the_first() {
    let locks = Arc::new(NameLocks::default());
    let first = locks.lock("docs");
    let got_it = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (locks, got_it) = (Arc::clone(&locks), Arc::clone(&got_it));
        std::thread::spawn(move || {
            let _second = locks.lock("docs");
            got_it.store(true, Ordering::SeqCst);
        })
    };

    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !got_it.load(Ordering::SeqCst),
        "the name is held: the second lock waits"
    );
    drop(first);
    waiter.join().expect("test: waiter");

    assert!(got_it.load(Ordering::SeqCst));
    assert!(!locks.is_locked("docs"));
}
