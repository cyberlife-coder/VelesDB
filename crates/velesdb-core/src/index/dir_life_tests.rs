//! The liveness gate of a collection directory (`dir_life`): writes enter
//! it, a delete ends it — waiting for the writes in, keeping new ones out
//! — and a delete that fails gives it back alive.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use super::{canonical, forget, life_for, registered, resolved, DirLife};
use crate::Error;

fn life() -> Arc<DirLife> {
    Arc::new(DirLife::new("docs".to_string()))
}

/// Long enough for a thread that would get past a wait to have done so.
const SETTLE: Duration = Duration::from_millis(150);

#[test]
fn an_ended_life_refuses_every_write_naming_the_collection() {
    let life = life();
    drop(life.enter().expect("alive"));

    life.end().confirm();

    assert!(!life.is_alive());
    let Err(refused) = life.enter() else {
        panic!("an ended life takes no write");
    };
    assert!(matches!(&refused, Error::CollectionDropped(name) if name == "docs"));
}

#[test]
fn an_ending_given_back_leaves_the_life_alive() {
    let life = life();

    drop(life.end());

    assert!(life.is_alive());
    drop(life.enter().expect("the collection takes writes as before"));
}

/// A thread in enters again at once, even while a delete waits for it to
/// leave: a write calling another write method does not deadlock.
#[test]
fn a_thread_in_enters_again_while_a_delete_waits() {
    let life = life();
    let outer = life.enter().expect("in");
    let ending = {
        let life = Arc::clone(&life);
        std::thread::spawn(move || life.end().confirm())
    };
    std::thread::sleep(SETTLE);

    let inner = life.enter().expect("reentrant, not waiting");
    drop(inner);
    assert!(life.is_alive(), "the delete waits for the write in");
    drop(outer);
    ending.join().expect("test: the delete ends");

    assert!(!life.is_alive());
}

/// The delete's wait for the writes in, and its hold on the life, keep a
/// thread that was not in out: it waits, and is refused once the life
/// ended — the check and the write cannot straddle the delete.
#[test]
fn a_write_that_comes_while_a_delete_holds_the_life_waits_then_is_refused() {
    let life = life();
    let ending = life.end();
    let entered = Arc::new(AtomicBool::new(false));
    let writer = {
        let (life, entered) = (Arc::clone(&life), Arc::clone(&entered));
        std::thread::spawn(move || {
            let outcome = life.enter().map(drop);
            entered.store(true, Ordering::SeqCst);
            outcome
        })
    };
    std::thread::sleep(SETTLE);
    assert!(
        !entered.load(Ordering::SeqCst),
        "it waits while the delete holds the life"
    );

    ending.confirm();

    let outcome = writer.join().expect("test: writer");
    assert!(matches!(outcome, Err(Error::CollectionDropped(_))));
}

/// A delete that fails lets the writes that waited go on.
#[test]
fn a_write_that_waited_on_a_delete_that_failed_goes_on() {
    let life = life();
    let ending = life.end();
    let writer = {
        let life = Arc::clone(&life);
        std::thread::spawn(move || life.enter().map(drop))
    };
    std::thread::sleep(SETTLE);

    drop(ending);

    writer
        .join()
        .expect("test: writer")
        .expect("the write goes on");
}

/// A delete ends the life only once every write in has left: what a write
/// checked is still true when it writes.
#[test]
fn a_delete_waits_for_every_write_in() {
    let life = life();
    let start = Arc::new(Barrier::new(3));
    let ended = Arc::new(AtomicBool::new(false));
    let writers: Vec<_> = (0..2)
        .map(|_| {
            let (life, start, ended) = (Arc::clone(&life), Arc::clone(&start), Arc::clone(&ended));
            std::thread::spawn(move || {
                let alive = life.enter().expect("in before the delete");
                start.wait();
                std::thread::sleep(SETTLE);
                assert!(
                    !ended.load(Ordering::SeqCst),
                    "no delete while a write is in"
                );
                drop(alive);
            })
        })
        .collect();
    start.wait();

    life.end().confirm();
    ended.store(true, Ordering::SeqCst);

    for writer in writers {
        writer.join().expect("test: writer");
    }
}

/// One life per directory, whatever it is called, until it is forgotten:
/// then the next writer gets a new one, alive.
#[test]
fn a_directory_has_one_life_until_it_is_forgotten() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let first = life_for(dir.path());
    let again = life_for(&dir.path().join("."));
    assert!(Arc::ptr_eq(&first, &again));
    let canonical = canonical(dir.path());
    // A test beside this one may still have the life of a directory that was
    // removed, whose identity this one was given.
    let known = registered(&canonical, None).expect("test: asked by no database");
    assert!(known.iter().any(|life| Arc::ptr_eq(life, &first)));

    first.end().confirm();
    drop(forget(&known));

    let next = life_for(dir.path());
    assert!(!Arc::ptr_eq(&first, &next));
    assert!(next.is_alive());
}

/// The directory was renamed since the life began: it ends all the same.
#[cfg(unix)]
#[test]
fn a_renamed_directory_keeps_its_life() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let [was, is, other] = ["was", "is", "other"].map(|name| dir.path().join(name));
    for made in [&was, &other] {
        std::fs::create_dir(made).expect("test: a directory");
    }
    let [life, beside] = [&was, &other].map(|dir| life_for(dir));
    std::fs::rename(&was, &is).expect("test: renamed");

    crate::index::wal_appender::forget_dir(&is);

    assert!(!life.is_alive());
    assert!(beside.is_alive());
    assert!(life_for(&is).is_alive(), "a new one");
}

/// A store closes in the life it was opened in, or not at all: beside a
/// delete it does not wait, the delete does; nothing closes once it ended.
#[test]
fn a_store_closes_beside_a_delete_and_not_behind_it() {
    let life = life();
    let ending = life.end();
    drop(life.enter_to_close().expect("on the thread that deletes"));
    let closing = {
        let (life, (tell, told)) = (Arc::clone(&life), std::sync::mpsc::channel());
        let thread = std::thread::spawn(move || {
            let closing = life.enter_to_close().expect("not ended yet");
            tell.send(()).expect("test: told");
            std::thread::sleep(SETTLE);
            assert!(life.is_alive(), "the delete waits");
            drop(closing);
        });
        told.recv().expect("test: in");
        thread
    };

    ending.confirm();

    closing.join().expect("test: closed");
    assert!(life.enter_to_close().is_none(), "ended");
}

/// Two directories that took each other's name: the life of the one of that
/// name ends, and that of the one that had it.
#[cfg(unix)]
#[test]
fn a_directory_that_took_the_name_of_another_ends_both_lives() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let [one, two, aside] = ["one", "two", "aside"].map(|name| dir.path().join(name));
    for made in [&one, &two] {
        std::fs::create_dir(made).expect("test: a directory");
    }
    let lives = [&one, &two].map(|dir| life_for(dir));
    for (from, to) in [(&one, &aside), (&two, &one), (&aside, &two)] {
        std::fs::rename(from, to).expect("test: renamed");
    }

    crate::index::wal_appender::forget_dir(&one);

    assert!(lives.iter().all(|life| !life.is_alive()));
}

/// A directory that is not there has the path it will have.
#[cfg(unix)]
#[test]
fn a_directory_to_come_is_known_by_the_path_it_will_have() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).expect("test: link");
    let to_come = canonical(&link.join("new"));

    std::fs::create_dir(dir.path().join("new")).expect("test: made");

    assert_eq!(to_come, canonical(&link.join("new")));
}

/// A path the system does not resolve is made absolute: a relative one would
/// be another directory once the process changes its own, and some of its
/// files could be made where others could not.
#[test]
fn a_path_that_is_not_resolved_is_absolute() {
    let here = std::env::current_dir().expect("test: a directory");

    let path = resolved("no-such-directory/v").expect("a path");

    assert_eq!(path, here.join("no-such-directory/v"));
}
