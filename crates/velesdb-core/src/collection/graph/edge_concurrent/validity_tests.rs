//! The validity protocol of the edge store's read snapshots, on its owner
//! (`SnapshotValidity`): what a reader takes for current while rebuilds
//! begin, fail and end around it.

use std::rc::Rc;

use super::super::csr_hooks::{run_once_at, At};
use super::SnapshotValidity;

/// A reader that found no rebuild running, and then a clear flag, still
/// does not take the snapshot for current when a rebuild started in
/// between: that rebuild cleared the flag and has not installed its
/// snapshot. Without the last read of the started count, the old snapshot
/// would pass for current.
#[test]
fn a_rebuild_that_starts_while_a_reader_checks_keeps_the_snapshot_not_current() {
    let validity = Rc::new(SnapshotValidity::new());
    validity.mark_stale();
    let racing = Rc::clone(&validity);
    let _hook = run_once_at(At::NoneRunning, move || {
        let mut rebuilding = racing.begin();
        assert!(rebuilding.clear_stale_flag(), "test: the rebuild owes one");
        // Still running when the reader reads the flag.
        std::mem::forget(rebuilding);
    });

    assert!(
        !validity.is_current(),
        "a snapshot being replaced is not current"
    );
}

#[test]
fn a_snapshot_is_current_until_a_write_marks_it_stale() {
    let validity = SnapshotValidity::new();
    assert!(validity.is_current(), "the empty store's snapshot");
    validity.mark_stale();
    assert!(!validity.is_current(), "a write marked it stale");
}

/// A rebuild that installs ends with the snapshot current; one that fails
/// marks it stale again before it ends.
#[test]
fn a_rebuild_that_fails_leaves_the_snapshot_stale() {
    let validity = SnapshotValidity::new();
    validity.mark_stale();
    {
        let mut rebuilding = validity.begin();
        assert!(rebuilding.clear_stale_flag());
        assert!(!validity.is_current(), "not while it runs");
        rebuilding.build(|| Err(())).expect_err("test: it fails");
    }
    assert!(!validity.is_current(), "a failed rebuild installed nothing");
    {
        let mut rebuilding = validity.begin();
        assert!(rebuilding.clear_stale_flag());
        rebuilding
            .build(|| Ok::<(), ()>(()))
            .expect("test: it installs");
    }
    assert!(validity.is_current(), "the next one installed its snapshot");
}

/// A full rebuild owes a snapshot whatever the flag said: one that ends
/// without installing leaves it stale.
#[test]
fn a_full_rebuild_that_installs_nothing_leaves_the_snapshot_stale() {
    let validity = SnapshotValidity::new();
    {
        let mut rebuilding = validity.begin();
        rebuilding.clear_stale_flag_for_a_full_rebuild();
    }
    assert!(!validity.is_current());
}

/// A lazy rebuild that finds the flag clear owes nothing.
#[test]
fn a_rebuild_of_a_current_snapshot_owes_nothing() {
    let validity = SnapshotValidity::new();
    {
        let mut rebuilding = validity.begin();
        assert!(!rebuilding.clear_stale_flag());
    }
    assert!(validity.is_current());
}
