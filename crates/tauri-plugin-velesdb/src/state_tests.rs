//! Tests for the agent-memory configuration of [`VelesDbState`].

use super::*;
use tempfile::tempdir;

/// Without a configured dimension the handle keeps core's default (384).
#[test]
fn the_memory_dimension_defaults_to_cores() {
    let dir = tempdir().expect("test: temp dir");
    let state = VelesDbState::new(dir.path().to_path_buf());

    assert_eq!(
        state.memory_dimension(),
        velesdb_core::agent::DEFAULT_DIMENSION
    );
    let built = state
        .with_memory(|mem| Ok(mem.semantic().dimension()))
        .expect("test: memory handle");
    assert_eq!(built, velesdb_core::agent::DEFAULT_DIMENSION);
}

/// A configured dimension reaches the handle: a 4-d embedding stores and
/// queries, where the fixed 384-d handle refused it with a dimension
/// mismatch.
#[test]
fn a_configured_memory_dimension_reaches_the_handle() {
    let dir = tempdir().expect("test: temp dir");
    let state = VelesDbState::new(dir.path().to_path_buf()).with_memory_dimension(4);
    let embedding = [0.1_f32, 0.2, 0.3, 0.4];

    let hits = state
        .with_memory(|mem| {
            mem.semantic().store(1, "four dims", &embedding)?;
            Ok(mem.semantic().query(&embedding, 1)?)
        })
        .expect("test: a 4-d fact must store and query");

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, 1);
    assert_eq!(
        state
            .with_memory(|mem| Ok(mem.episodic().dimension()))
            .expect("test: memory handle"),
        4
    );
}

/// The snapshots of the memory go with the database that is open, wherever
/// a link its path goes through leads since.
#[cfg(unix)]
#[test]
fn the_snapshots_stay_with_the_open_database() {
    use std::os::unix::fs::symlink;
    let root = tempdir().expect("test: temp dir");
    let [first, second, link] = ["first", "second", "link"].map(|name| root.path().join(name));
    for dir in [&first, &second] {
        std::fs::create_dir(dir).expect("test: directory");
    }
    symlink(&first, &link).expect("test: link");
    let state = VelesDbState::new(link.clone()).with_memory_dimension(4);
    state.open().expect("test: open");
    std::fs::remove_file(&link).expect("test: unlinked");
    symlink(&second, &link).expect("test: linked elsewhere");

    state
        .with_memory(|mem| Ok(mem.snapshot()?))
        .expect("test: snapshot");

    assert!(first.join(MEMORY_SNAPSHOT_DIR).is_dir());
    let elsewhere = std::fs::read_dir(&second).expect("test: read").count();
    assert_eq!(elsewhere, 0);
}

/// A directory whose name is not UTF-8 holds the snapshots of its database.
#[cfg(target_os = "linux")]
#[test]
fn the_snapshots_are_in_a_directory_whose_name_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let root = tempdir().expect("test: temp dir");
    let name = std::ffi::OsStr::from_bytes(b"data\xe9");
    let opened = || VelesDbState::new(root.path().join(name)).with_memory_dimension(4);

    opened()
        .with_memory(|mem| Ok(mem.snapshot()?))
        .expect("test: snapshot");

    assert!(root.path().join(name).join(MEMORY_SNAPSHOT_DIR).is_dir());
    let state = opened();
    state.open().expect("test: open");
    let memory = state.inner.existing_memory_handle(4).expect("test: opened");
    let versions = memory.expect("it is there").list_snapshot_versions();
    assert_eq!(versions.expect("test: listed").len(), 1, "for a read too");
    let there = std::fs::read_dir(root.path()).expect("test: read").count();
    assert_eq!(there, 1, "and nowhere else");
}
