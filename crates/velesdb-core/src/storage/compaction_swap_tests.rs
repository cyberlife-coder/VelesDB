//! The data rename commits the already-open file and its writable mapping.

#[cfg(unix)]
mod unix {
    use crate::storage::{MmapStorage, VectorStorage};
    use std::fs;
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    const CHILD_DIR: &str = "VELESDB_COMPACTION_TEST_DIRECTORY";

    #[test]
    fn committed_swap_reuses_open_data_file() -> io::Result<()> {
        if let Some(dir) = std::env::var_os(CHILD_DIR) {
            return check_new_file(Path::new(&dir));
        }

        let dir = tempfile::tempdir()?;
        drop(MmapStorage::new(dir.path(), 4)?);
        // Only the child inherits this creation mask. It may keep using a
        // file it creates, but ordinary users cannot reopen it by path.
        let result = std::process::Command::new("sh")
            .args(["-c", r#"umask 777; exec "$@""#, "sh"])
            .arg(std::env::current_exe()?)
            .args([
                "--exact",
                "storage::compaction::swap_tests::unix::committed_swap_reuses_open_data_file",
            ])
            .env(CHILD_DIR, dir.path())
            .output()?;
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        let data = dir.path().join("vectors.dat");
        assert_eq!(fs::metadata(&data)?.permissions().mode() & 0o777, 0);
        Ok(())
    }

    fn check_new_file(dir: &Path) -> io::Result<()> {
        let mut storage = MmapStorage::new(dir, 4)?;
        storage.store(1, &[1.; 4])?;
        storage.store(2, &[2.; 4])?;
        storage.delete(1)?;
        assert_eq!(storage.compact()?, 16);
        assert_eq!(storage.retrieve(2)?, Some(vec![2.; 4]));
        let mapped = usize::try_from(MmapStorage::INITIAL_SIZE).expect("fits usize");
        storage.ensure_capacity(mapped + 1)?;
        assert_eq!(storage.retrieve(2)?, Some(vec![2.; 4]));
        Ok(())
    }
}

#[cfg(windows)]
mod windows {
    use super::super::{atomic_replace, recover_compaction_artifacts};
    use std::{fs, io};

    #[test]
    fn consecutive_compactions_release_the_backup() -> io::Result<()> {
        use crate::storage::{MmapStorage, VectorStorage};

        let dir = tempfile::tempdir()?;
        let mut storage = MmapStorage::new(dir.path(), 4)?;
        storage.store(1, &[1.; 4])?;
        storage.store(2, &[2.; 4])?;
        storage.store(3, &[3.; 4])?;
        for id in [1, 2] {
            storage.delete(id)?;
            assert_eq!(storage.compact()?, 16);
            assert!(!dir.path().join("vectors.dat.bak").exists());
            assert_eq!(storage.retrieve(3)?, Some(vec![3.; 4]));
        }
        drop(storage);
        let reopened = MmapStorage::new(dir.path(), 4)?;
        assert_eq!(reopened.retrieve(3)?, Some(vec![3.; 4]));
        Ok(())
    }

    #[test]
    fn failed_retry_recovers_only_backup() -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        for original_name in ["vectors.dat", "vectors.dat.bak"] {
            let dir = tempfile::tempdir()?;
            let data = dir.path().join("vectors.dat");
            let staging = dir.path().join("vectors.dat.tmp");
            let staged_index = dir.path().join("vectors.idx.tmp");
            fs::write(dir.path().join(original_name), b"acknowledged")?;
            fs::write(&staging, b"staged")?;
            fs::write(&staged_index, b"staged index")?;
            // Deny only the staged rename, including when recovering from a
            // preceding failed rollback that left the old file under .bak.
            let blocker = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&staging)?;
            assert!(atomic_replace(&staging, &data).is_err());
            drop(blocker);
            recover_compaction_artifacts(&data)?;
            assert_eq!(fs::read(data)?, b"acknowledged");
            assert!(!staged_index.exists());
        }
        Ok(())
    }
}

#[cfg(any(unix, windows))]
mod retry {
    use crate::storage::{MmapStorage, VectorStorage};
    use std::{fs, io, path::Path};

    #[cfg(unix)]
    fn block_promotion(index: &Path) -> io::Result<impl FnOnce() -> io::Result<()> + '_> {
        let saved = index.with_extension("prior");
        fs::rename(index, &saved)?;
        fs::create_dir(index)?;
        Ok(move || {
            fs::remove_dir(index)?;
            fs::rename(saved, index)
        })
    }

    #[cfg(windows)]
    fn block_promotion(index: &Path) -> io::Result<impl FnOnce() -> io::Result<()>> {
        use std::os::windows::fs::OpenOptionsExt;
        // Allow reads and writes to succeed but deny deletion during promotion.
        let blocker = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(index)?;
        Ok(move || {
            drop(blocker);
            Ok(())
        })
    }

    #[test]
    fn retry_preserves_committed_index_and_later_writes() -> io::Result<()> {
        for retry_after_repair in [false, true] {
            check_retry(retry_after_repair)?;
        }
        Ok(())
    }

    fn check_retry(retry_after_repair: bool) -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let mut storage = MmapStorage::new(path, 4)?;
        for id in 1..=5_u8 {
            storage.store(u64::from(id), &[f32::from(id); 4])?;
        }
        storage.flush()?;
        drop(storage);
        let mut storage = MmapStorage::new(path, 4)?;
        assert_eq!(fs::metadata(path.join("vectors.wal"))?.len(), 0);

        let index = path.join("vectors.idx");
        let index_stage = path.join("vectors.idx.tmp");
        let unblock = block_promotion(&index)?;
        storage.delete(1)?;
        storage.delete(3)?;
        assert!(storage.compact().is_err());
        assert!(!path.join("vectors.dat.tmp").exists());
        let committed_index = fs::read(&index_stage)?;
        storage.store(5, &[55.; 4])?;
        storage.store(6, &[66.; 4])?;
        storage.delete(4)?;
        storage.flush()?;
        assert!(storage.compact().is_err());
        assert_eq!(fs::read(&index_stage)?, committed_index);

        unblock()?;
        if retry_after_repair {
            assert!(storage.compact()? > 0);
        }
        drop(storage);
        let reopened = MmapStorage::new(path, 4)?;
        assert_eq!(reopened.retrieve(2)?, Some(vec![2.; 4]));
        assert_eq!(reopened.retrieve(5)?, Some(vec![55.; 4]));
        assert_eq!(reopened.retrieve(6)?, Some(vec![66.; 4]));
        for deleted in [1, 3, 4] {
            assert_eq!(reopened.retrieve(deleted)?, None);
        }
        Ok(())
    }
}

mod discard {
    use super::super::recover_compaction_artifacts;
    use std::{fs, io};

    #[cfg(unix)]
    #[test]
    fn empty_parent_syncs_the_current_directory() -> io::Result<()> {
        super::super::durable_rename_barrier(Some(std::path::Path::new("")), &[])
    }

    #[test]
    fn failed_index_discard_keeps_the_uncommitted_marker() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("vectors.dat");
        let index = dir.path().join("vectors.idx");
        let data_stage = dir.path().join("vectors.dat.tmp");
        let index_stage = dir.path().join("vectors.idx.tmp");
        fs::write(&data, b"old data")?;
        fs::write(&index, b"old offsets")?;
        fs::write(&data_stage, b"uncommitted data")?;
        // A directory forces remove_file to fail on every supported platform.
        fs::create_dir(&index_stage)?;
        assert!(recover_compaction_artifacts(&data).is_err());
        assert_eq!(fs::read(&data_stage)?, b"uncommitted data");
        fs::remove_dir(&index_stage)?;
        fs::write(&index_stage, b"uncommitted offsets")?;
        recover_compaction_artifacts(&data)?;
        assert_eq!(fs::read(index)?, b"old offsets");
        assert!(!data_stage.exists());
        assert!(!index_stage.exists());
        Ok(())
    }

    #[test]
    fn recovery_after_discarding_the_index_keeps_original_offsets() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("vectors.dat");
        let index = dir.path().join("vectors.idx");
        let stage = dir.path().join("vectors.dat.tmp");
        fs::write(&data, b"old data")?;
        fs::write(&index, b"old offsets")?;
        // Process stopped after removing the index sidecar, before removing
        // the data marker. The copy was never committed.
        fs::write(&stage, b"uncommitted data")?;
        recover_compaction_artifacts(&data)?;
        assert_eq!(fs::read(index)?, b"old offsets");
        assert!(!stage.exists());
        Ok(())
    }
}
