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

#[cfg(unix)]
mod rights {
    use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use super::super::{create, create_named, mode};

    /// A file of `dir` with the mode `mode`.
    fn file(dir: &Path, mode: u32) -> PathBuf {
        let path = dir.join("file.bin");
        std::fs::write(&path, b"old").expect("test: file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("test: mode");
        path
    }

    fn mode_of(found: &std::fs::Metadata) -> u32 {
        found.permissions().mode() & 0o777
    }

    /// The temporary file is created with no right the file it replaces
    /// does not give, before any mode is set on it.
    #[test]
    fn a_temporary_file_is_created_with_no_right_more_than_the_file() {
        let modes = [
            (0o600, 0o600),
            (0o640, 0o600),
            (0o660, 0o600),
            (0o644, 0o644),
            (0o604, 0o600),
        ];
        for (kept, at_most) in modes {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let path = file(dir.path(), kept);
            let mut builder = tempfile::Builder::new();
            let replaced = mode::of(&path).expect("test: looked at");
            builder.permissions(PermissionsExt::from_mode(mode::to_create(replaced)));

            let created = builder.tempfile_in(dir.path()).expect("test: created");

            let found = mode_of(&created.as_file().metadata().expect("test: metadata"));
            assert_eq!(found & !at_most, 0, "{kept:o} is created {found:o}");
        }
    }

    #[test]
    fn a_group_the_process_may_not_give_to_is_cut_to_the_rights_of_others() {
        for (kept, left) in [
            (0o640, 0o600),
            (0o664, 0o644),
            (0o666, 0o666),
            (0o600, 0o600),
            (0o604, 0o600),
        ] {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let path = file(dir.path(), kept);
            let mut builder = tempfile::Builder::new();
            let replaced = mode::of(&path).expect("test: looked at");
            builder.permissions(PermissionsExt::from_mode(mode::to_create(replaced)));
            let created = builder.tempfile_in(dir.path()).expect("test: created");
            // Of another group than the file it replaces.
            if chown(created.path(), None, Some(54321)).is_err() {
                eprintln!("not run: this process may not give a file to a group");
                return;
            }

            let refuse = |_: &std::fs::File, _| Err(std::io::ErrorKind::PermissionDenied.into());
            mode::keep(created.as_file(), replaced, refuse).expect("the mode");

            let found = created.as_file().metadata().expect("test: metadata");
            assert_eq!(mode_of(&found), left, "{kept:o}");
        }
    }

    #[test]
    fn a_replacement_has_the_group_of_the_file_it_replaces() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let path = file(dir.path(), 0o640);
        if chown(&path, None, Some(54321)).is_err() {
            eprintln!("not run: this process may not give a file to a group");
            return;
        }
        let (written, _temporary) = create(dir.path(), &path).expect("test: create");

        let found = written.metadata().expect("test: metadata");
        assert_eq!((found.gid(), mode_of(&found)), (54321, 0o640));
    }

    /// Under a name of its own or not, whatever the process's umask takes.
    #[test]
    fn a_replacement_has_every_right_of_the_file_it_replaces() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let path = file(dir.path(), 0o666);

        let named = create_named(&dir.path().join("named"), &path).expect("test: create");
        let (unnamed, _temporary) = create(dir.path(), &path).expect("test: create");

        for written in [named, unnamed] {
            let found = written.metadata().expect("test: metadata");
            assert_eq!(mode_of(&found), 0o666);
        }
    }
}
