//! Tests for snapshot functionality.

#[cfg(test)]
mod tests {
    use super::super::snapshot::*;

    #[test]
    fn test_memory_state_default() {
        let state = MemoryState::default();
        assert!(state.semantic.is_empty());
        assert!(state.episodic.is_empty());
        assert!(state.procedural.is_empty());
        assert!(state.ttl.is_empty());
    }

    #[test]
    fn test_create_and_load_snapshot() {
        let state = MemoryState {
            semantic: vec![1, 2, 3],
            episodic: vec![4, 5, 6],
            procedural: vec![7, 8, 9],
            ttl: vec![10, 11, 12],
        };

        let snapshot_data = create_snapshot(&state);
        let loaded_state = load_snapshot(&snapshot_data).expect("Failed to load snapshot");

        assert_eq!(state.semantic, loaded_state.semantic);
        assert_eq!(state.episodic, loaded_state.episodic);
        assert_eq!(state.procedural, loaded_state.procedural);
        assert_eq!(state.ttl, loaded_state.ttl);
    }

    /// The bytes of a TTL section, as the versions that had one wrote it.
    fn ttl_section(entries: &[(u8, u64, u64)]) -> Vec<u8> {
        let mut bytes = (entries.len() as u64).to_le_bytes().to_vec();
        for (store, id, expires_at) in entries {
            bytes.push(*store);
            for number in [*id, *expires_at, 1] {
                bytes.extend(number.to_le_bytes());
            }
        }
        bytes
    }

    #[test]
    fn the_ttl_section_of_an_older_snapshot_is_read() {
        let section = ttl_section(&[(0, 7, 100), (1, 7, 200), (2, 9, 300), (0, 8, 400)]);
        let [facts, events, procedures] = read_expiries(&section).expect("test: a section");
        assert_eq!((facts.len(), facts[&7], facts[&8]), (2, 100, 400));
        assert_eq!((events.len(), events[&7]), (1, 200));
        assert_eq!((procedures.len(), procedures[&9]), (1, 300));
        for empty in [Vec::new(), ttl_section(&[])] {
            let read = read_expiries(&empty).expect("test: no entry");
            assert!(read.iter().all(rustc_hash::FxHashMap::is_empty));
        }
    }

    #[test]
    fn a_ttl_section_that_is_none_is_refused() {
        let section = ttl_section(&[(0, 7, 100), (1, 7, 200)]);
        let mut more_announced = section.clone();
        more_announced[0] = 3;
        let mut endless = section.clone();
        endless[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        let cut = section[..section.len() - 1].to_vec();
        let no_store = ttl_section(&[(3, 7, 100)]);
        for bytes in [more_announced, endless, cut, no_store, vec![1, 2, 3]] {
            let read = read_expiries(&bytes);
            let refused = matches!(read, Err(SnapshotError::CorruptedData(_)));
            assert!(refused, "{bytes:?}: {read:?}");
        }
    }

    #[test]
    fn test_snapshot_invalid_magic() {
        let data = vec![
            0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let result = load_snapshot(&data);
        assert!(matches!(result, Err(SnapshotError::InvalidMagic)));
    }

    #[test]
    fn test_snapshot_checksum_validation() {
        let state = MemoryState::default();
        let mut snapshot_data = create_snapshot(&state);
        if let Some(last) = snapshot_data.last_mut() {
            *last ^= 0xFF;
        }
        let result = load_snapshot(&snapshot_data);
        assert!(matches!(
            result,
            Err(SnapshotError::ChecksumMismatch { .. })
        ));
    }

    /// #1044: a forged section length must return `CorruptedData`, never panic.
    /// The length is overwritten to `u64::MAX` so the unchecked `offset + len`
    /// in `read_section` would have wrapped; the checked arithmetic must reject
    /// it. The CRC is recomputed so validation reaches `read_section`.
    #[test]
    fn test_snapshot_forged_section_length_is_rejected_not_panicked() {
        use crate::storage::snapshot::crc32_hash;

        let state = MemoryState {
            semantic: vec![1, 2, 3],
            episodic: vec![4, 5, 6],
            procedural: vec![7, 8, 9],
            ttl: vec![10, 11, 12],
        };
        let mut data = create_snapshot(&state);

        // Forge the first (semantic) section length: bytes [5..13).
        data[5..13].copy_from_slice(&u64::MAX.to_le_bytes());

        // Recompute the trailing CRC so the header check passes and execution
        // reaches the (now checked) section reader.
        let crc_offset = data.len() - 4;
        let crc = crc32_hash(&data[..crc_offset]);
        data[crc_offset..].copy_from_slice(&crc.to_le_bytes());

        let result = load_snapshot(&data);
        assert!(
            matches!(result, Err(SnapshotError::CorruptedData(_))),
            "forged section length must yield CorruptedData, got {result:?}"
        );
    }

    /// A section length whose low 32 bits equal the real length
    /// (`(1 << 32) + 3`) must be rejected on every target: on wasm32 an
    /// `as usize` cast truncated it to `3` and the forged header was accepted.
    #[test]
    fn test_snapshot_section_length_truncating_to_real_length_is_rejected() {
        use crate::storage::snapshot::crc32_hash;

        let state = MemoryState {
            semantic: vec![1, 2, 3],
            episodic: vec![4, 5, 6],
            procedural: vec![7, 8, 9],
            ttl: vec![10, 11, 12],
        };
        let mut data = create_snapshot(&state);
        data[5..13].copy_from_slice(&((1u64 << 32) + 3).to_le_bytes());
        let crc_offset = data.len() - 4;
        let crc = crc32_hash(&data[..crc_offset]);
        data[crc_offset..].copy_from_slice(&crc.to_le_bytes());

        let result = load_snapshot(&data);
        assert!(
            matches!(result, Err(SnapshotError::CorruptedData(_))),
            "truncating section length must yield CorruptedData, got {result:?}"
        );
    }

    /// Audit #2590: `save_snapshot_to_file` must go through the shared
    /// `atomic_write` barriers — a fault at the parent-directory fsync
    /// must fail the save (a barrier not wired would pass vacuously),
    /// and the plain path must round-trip.
    #[test]
    fn test_save_snapshot_to_file_reaches_dir_fsync() {
        use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("snapshot_00000001.vamm");
        let state = MemoryState::default();

        let guard = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
        let result = save_snapshot_to_file(&path, &state);
        drop(guard);
        assert!(result.is_err(), "the dir-fsync barrier must be in-path");

        save_snapshot_to_file(&path, &state).expect("clean save");
        let loaded = load_snapshot_from_file(&path).expect("load back");
        assert!(loaded.semantic.is_empty());
    }
}
