use super::LockedFile;

fn opened(path: &std::path::Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .expect("test: open")
}

#[test]
fn a_second_holder_is_refused_until_the_first_is_dropped() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("lock");
    let held = LockedFile::lock(opened(&path)).expect("the first holder");

    assert!(LockedFile::lock(opened(&path)).is_err());

    drop(held);
    assert!(LockedFile::lock(opened(&path)).is_ok());
}

/// A copy of the descriptor, as a process started meanwhile has one.
#[cfg(unix)]
#[test]
fn the_drop_gives_the_lock_back_whatever_copy_of_the_descriptor_is_left() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("lock");
    let held = LockedFile::lock(opened(&path)).expect("the first holder");
    let inherited = held.try_clone().expect("test: a copy");

    drop(held);

    assert!(LockedFile::lock(opened(&path)).is_ok());
    drop(inherited);
}
