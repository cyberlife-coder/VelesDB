//! The registry of WAL appenders (`appender_for`, `forget_dir`): one
//! appender per directory and kind, whatever the directory is called — by
//! a link, by a relative path —, and a forgotten directory's appenders
//! dropped, refusing writes, and freed.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{appender_for, forget_dir, registered, WalKind};

const CTX: &str = "Edge WAL";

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
    let wal = dir.path().join("edges.wal");
    let old = appender_for(dir.path(), WalKind::Edge);
    old.lock()
        .refuse_if_dropped(&wal, CTX)
        .expect("test: in use");

    forget_dir(&link);

    let refused = old
        .lock()
        .refuse_if_dropped(&wal, CTX)
        .expect_err("dropped");
    assert!(
        refused.to_string().contains("collection dropped"),
        "{refused}"
    );
    let new = appender_for(&relative(dir.path()), WalKind::Edge);
    assert!(!Arc::ptr_eq(&old, &new), "the next writer gets a new one");
    new.lock()
        .refuse_if_dropped(&wal, CTX)
        .expect("which takes writes");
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
