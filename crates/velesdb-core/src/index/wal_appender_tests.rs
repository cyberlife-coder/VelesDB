//! The registry of WAL appenders (`appender_for`, `forget_dir`): one
//! appender per directory and kind, whatever the directory is called — by
//! a link, by a relative path —, and a forgotten directory's appenders
//! dropped, refusing writes, and freed. And the order of the append lock and
//! the directory gate.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{appender_for, forget_dir, registered, WalKind};

/// `path`, absolute, spelled relative to the working directory.
fn relative(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir().expect("test: cwd");
    let mut spelled: PathBuf = cwd.components().skip(1).map(|_| "..").collect();
    spelled.push(path.strip_prefix("/").expect("test: absolute"));
    spelled
}

#[cfg(unix)]
#[test]
fn a_directory_has_one_appender_whatever_it_is_called() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let links = tempfile::tempdir().expect("test: tempdir");
    let link = links.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).expect("test: link");

    let by_path = appender_for(dir.path(), WalKind::Edge);
    let by_link = appender_for(&link, WalKind::Edge);
    let by_relative = appender_for(&relative(dir.path()), WalKind::Edge);

    assert!(Arc::ptr_eq(&by_path, &by_link), "a link is the directory");
    assert!(Arc::ptr_eq(&by_path, &by_relative), "so is a relative path");
    let other_kind = appender_for(dir.path(), WalKind::Bm25);
    assert!(!Arc::ptr_eq(&by_path, &other_kind), "a kind has its own");
}

/// Forgotten under another name, the directory's appender is dropped: it
/// refuses writes, and the next writer of the directory gets a new one.
#[cfg(unix)]
#[test]
fn a_directory_forgotten_by_any_name_drops_its_appenders() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let links = tempfile::tempdir().expect("test: tempdir");
    let link = links.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).expect("test: link");
    let old = appender_for(dir.path(), WalKind::Edge);
    drop(old.lock().alive().expect("test: in use"));

    forget_dir(&link);

    let refused = old.lock().alive().expect_err("dropped");
    assert_eq!(refused.code(), "VELES-040", "{refused}");
    let new = appender_for(&relative(dir.path()), WalKind::Edge);
    assert!(!Arc::ptr_eq(&old, &new), "the next writer gets a new one");
    drop(new.lock().alive().expect("which takes writes"));
}

/// An appender a fault left unsettled stays registered once no handle
/// holds it — the next writer must find the file refusing appends —
/// while a settled one goes at the next registration; the unsettled one
/// stays until its directory is forgotten: then it is freed.
#[test]
fn an_unsettled_appender_stays_until_its_directory_is_forgotten() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let canonical = std::fs::canonicalize(dir.path()).expect("test: dir");
    let appender = appender_for(dir.path(), WalKind::Edge);
    appender
        .lock()
        .directory_not_synced(&dir.path().join("edges.wal"));
    let weak = Arc::downgrade(&appender);
    drop(appender);
    drop(appender_for(dir.path(), WalKind::Bm25));
    // The registry lets go of what nobody holds at its next registration.
    let elsewhere = tempfile::tempdir().expect("test: tempdir");
    drop(appender_for(elsewhere.path(), WalKind::Edge));

    assert!(weak.upgrade().is_some(), "kept while unsettled");
    assert_eq!(registered(&canonical), 1, "the settled one went");

    forget_dir(dir.path());

    assert!(weak.upgrade().is_none(), "freed");
    assert_eq!(registered(&canonical), 0);
}

/// A writer that is given only a path waits for a delete without the append
/// lock: the write already in the directory, which the delete waits for,
/// may still need it. Holding it, the three waited for each other for good.
#[test]
fn a_writer_kept_out_by_a_delete_does_not_hold_the_append_lock() {
    use std::time::Duration;

    let dir = tempfile::tempdir().expect("test: tempdir");
    let life = super::dir_life::life_for(&super::dir_life::canonical(dir.path()));
    let appender = appender_for(dir.path(), WalKind::Sparse);
    let wal = dir.path().join("sparse.wal");

    std::thread::scope(|scope| {
        let a_write = life.enter().expect("test: alive");
        // The delete: it gives the life back once the write is out.
        scope.spawn(|| drop(life.end()));
        while !life.is_ending() {
            std::thread::yield_now();
        }
        let path_only =
            scope.spawn(|| crate::index::sparse::persistence_wal::wal_append_delete(&wal, 1));
        // Long enough for it to be at the gate, with or without the lock.
        std::thread::sleep(Duration::from_millis(200));

        let locked = appender.tail.try_lock().is_some();
        drop(a_write);
        assert!(locked, "the append lock is held by a writer at the gate");
        path_only
            .join()
            .expect("test: no panic")
            .expect("the life was given back");
    });
}

/// A directory that was renamed is forgotten with the appenders it had under
/// its old name: what is in its place now has its own.
#[cfg(unix)]
#[test]
fn a_directory_forgotten_under_a_new_name_drops_the_appenders_of_the_old() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let [was, is] = ["was", "is"].map(|name| dir.path().join(name));
    std::fs::create_dir(&was).expect("test: a directory");
    let kept = appender_for(&was, WalKind::Edge);
    std::fs::rename(&was, &is).expect("test: renamed");

    forget_dir(&is);

    kept.lock().alive().expect_err("forgotten");
    std::fs::create_dir(&was).expect("test: another in its place");
    let new = appender_for(&was, WalKind::Edge);
    drop(new.lock().alive().expect("which takes writes"));
}
