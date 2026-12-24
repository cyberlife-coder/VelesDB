use std::path::Path;

use super::{create, replaced_by, sweep};

fn is_ours(name: &str) -> bool {
    name == "file.bin"
}

/// The entries of `dir`, by name.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("test: read dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A sweep leaves the file a writer of this process is writing, whatever
/// path the sweep takes to the directory, and removes the one no writer
/// has any more.
#[test]
fn a_sweep_leaves_a_live_writer_its_file() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (file, writing) = create(dir.path(), &dir.path().join("file.bin")).expect("test: create");
    std::fs::write(dir.path().join("file.bin.tmp.a1B2c3"), b"torn").expect("test: left");

    sweep(&dir.path().join("."), is_ours);

    let name = writing.path().file_name().expect("test: name");
    assert_eq!(entries(dir.path()), [name.to_string_lossy()]);
    // Closed first, as `atomic_write` does: Windows keeps the name of an
    // open file.
    drop((file, writing));
    assert!(entries(dir.path()).is_empty(), "removed by its writer");
}

#[test]
fn only_a_name_this_module_gives_is_a_temporary_file() {
    let names = [
        ("file.bin.tmp.a1B2c3", Some("file.bin")),
        ("a.tmp.b.tmp.a1B2c3", Some("a.tmp.b")),
        ("file.bin.tmp", None),
        ("file.bin.tmp.", None),
        ("file.bin.tmp.a1B2c", None),
        ("file.bin.tmp.a1B2c34", None),
        ("file.bin.tmp.a1B2c.", None),
        ("file.bin", None),
    ];
    for (name, replaced) in names {
        assert_eq!(replaced_by(name.as_ref()), replaced, "{name}");
    }
}

/// A directory that is not there, or not a directory, has nothing to
/// sweep.
#[test]
fn a_sweep_of_no_directory_does_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    sweep(&dir.path().join("none"), is_ours);
}

/// A link is replaced by a file, as `rename` does it and 8.2.0 did: what it
/// led to is not written, and gives the new file its mode.
#[cfg(unix)]
#[test]
fn a_link_is_replaced_and_what_it_leads_to_left() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (target, link) = (dir.path().join("target"), dir.path().join("link"));
    std::fs::write(&target, b"old").expect("test: target");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).expect("test: mode");
    std::os::unix::fs::symlink(&target, &link).expect("test: link");

    crate::storage::atomic_write::atomic_write(&link, b"new").expect("the write");

    let found = std::fs::symlink_metadata(&link).expect("test: metadata");
    assert!(found.is_file(), "a file, not a link");
    assert_eq!(found.permissions().mode() & 0o777, 0o640);
    assert_eq!(std::fs::read(&link).expect("test: read"), b"new");
    assert_eq!(std::fs::read(&target).expect("test: read"), b"old");
}

/// The replaced file cannot be looked at: the write is refused, before
/// anything is written.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_looked_at_is_not_a_new_one() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let link = dir.path().join("loop");
    std::os::unix::fs::symlink(&link, &link).expect("test: a link to itself");

    crate::storage::atomic_write::atomic_write(&link, b"new").expect_err("cannot be looked at");

    assert_eq!(entries(dir.path()), ["loop"]);
}
