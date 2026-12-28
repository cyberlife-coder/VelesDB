//! What a claim leaves behind it, and what it says of a directory.

use super::{ask_for, claim, registered, Found, HELD, LOCK_FILE};
use crate::error::{Error, Result};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An empty directory `name` in `parent`, by its canonical path.
fn directory(parent: &tempfile::TempDir, name: &str) -> PathBuf {
    let dir = parent
        .path()
        .canonicalize()
        .expect("test: there")
        .join(name);
    std::fs::create_dir(&dir).expect("test: a directory");
    dir
}

/// `dir` claimed and let go, as a load that opens nothing.
fn loaded(dir: &Path) -> Result<()> {
    let (claim, _past) = claim(dir, Found::Nothing, None)?;
    claim.load(|_| Ok(()))
}

fn is_in_use<T>(answer: &Result<T>) -> bool {
    matches!(answer, Err(Error::CollectionInUse(_)))
}

#[test]
fn a_directory_removed_is_no_longer_waited_for() {
    let parent = tempfile::tempdir().expect("test: tempdir");
    let (gone, next) = (directory(&parent, "gone"), directory(&parent, "next"));
    for dir in [&gone, &next] {
        let lock = File::create(dir.join(LOCK_FILE)).expect("test: a lock file");
        lock.lock().expect("test: held elsewhere");
        assert!(is_in_use(&loaded(dir)));
        assert!(HELD.lock().contains_key(dir));
        drop(lock);
        std::fs::remove_dir_all(dir).expect("test: removed");
    }
    assert!(!HELD.lock().contains_key(&gone));
}

/// Two databases opened one after the other wait once for what both ask for.
#[test]
fn asking_again_does_not_start_the_wait_again() {
    let parent = tempfile::tempdir().expect("test: tempdir");
    let dir = directory(&parent, "v");
    let since = || HELD.lock().get(&dir).copied();
    ask_for([dir.clone()]);
    let first = since();

    ask_for([dir.clone()]);

    assert!(first.is_some());
    assert_eq!(since(), first);
}

#[test]
fn a_database_that_closed_a_collection_does_not_keep_it_from_another() {
    let parent = tempfile::tempdir().expect("test: tempdir");
    let dir = directory(&parent, "v");
    let (first, second) = (Arc::new(()), Arc::new(()));
    let (open, _past) = claim(&dir, Found::Nothing, Some(&first)).expect("test: free");
    assert!(is_in_use(&registered(&dir, Some(&second))));

    drop(open);

    assert!(registered(&dir, Some(&second)).is_ok());
}

/// A link put in the place of the directory leads to the same one, whose stores
/// were opened by a path that is another's now.
#[cfg(unix)]
#[test]
fn a_directory_moved_behind_a_link_while_it_is_loaded_is_refused() {
    let parent = tempfile::tempdir().expect("test: tempdir");
    let dir = directory(&parent, "v");
    let moved = dir.with_file_name("moved");
    let (claim, _past) = claim(&dir, Found::Nothing, None).expect("test: free");

    let loaded = claim.load(|claim| {
        std::fs::rename(&dir, &moved).expect("test: moved");
        std::os::unix::fs::symlink(&moved, &dir).expect("test: a link");
        Ok(claim)
    });

    assert!(is_in_use(&loaded));
}
