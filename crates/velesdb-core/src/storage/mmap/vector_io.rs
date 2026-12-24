//! `VectorStorage` trait implementation for `MmapStorage`.
//!
//! Extracted from `mmap.rs` for maintainability (04-05 module splitting).
//! Handles store, retrieve, delete, flush, and batch operations.
//!
//! # Durability Contract
//!
//! `store`/`store_batch` append to WAL and update mmap, but callers must invoke
//! `flush()` when they need a deterministic durability barrier.
//! `Drop` only performs best-effort sync and must not be relied on as a commit point.

use super::MmapStorage;
use crate::storage::append_log::{Barrier, LogPlace};
use crate::storage::log_payload::{crc32_hash, DurabilityMode};
use crate::storage::traits::VectorStorage;
use crate::storage::vector_bytes::{bytes_to_vector, vector_to_bytes};

use rustc_hash::FxHashMap;
use std::io;
use std::ops::Range;
use std::sync::atomic::Ordering;

/// Per-entry overhead of a store frame: op(1) + id(8) + len(4) + crc(4).
const STORE_FRAME_OVERHEAD: usize = 17;
/// Size of a delete frame: op(1) + id(8) + crc(4).
const DELETE_FRAME_SIZE: usize = 13;

/// The CRC32-framed store entries of `vectors`, one after the other (Issue
/// #317), as [`wal_replay`](super::wal_replay) reads them:
/// `[op=1:1][id:8][len:4][data:N][crc32:4]`, the CRC over what precedes it.
fn store_frames(vectors: &[(u64, &[f32])], vector_size: usize) -> Vec<u8> {
    let mut frames = Vec::with_capacity(vectors.len() * (vector_size + STORE_FRAME_OVERHEAD));
    for &(id, vector) in vectors {
        let data = vector_to_bytes(vector);
        let start = frames.len();
        frames.push(1u8);
        frames.extend_from_slice(&id.to_le_bytes());
        // Reason: Vector byte length is dimension * 4. With max dimension 65536,
        // max bytes = 262144 which fits in u32 (max 4,294,967,295).
        #[allow(clippy::cast_possible_truncation)]
        let len_u32 = data.len() as u32;
        frames.extend_from_slice(&len_u32.to_le_bytes());
        frames.extend_from_slice(data);
        let crc = crc32_hash(&frames[start..]);
        frames.extend_from_slice(&crc.to_le_bytes());
    }
    frames
}

/// The CRC32-framed delete entries of `ids`, one after the other:
/// `[op=2:1][id:8][crc32:4]`, the CRC over what precedes it.
fn delete_frames(ids: &[u64]) -> Vec<u8> {
    let mut frames = Vec::with_capacity(ids.len() * DELETE_FRAME_SIZE);
    for &id in ids {
        let start = frames.len();
        frames.push(2u8);
        frames.extend_from_slice(&id.to_le_bytes());
        let crc = crc32_hash(&frames[start..]);
        frames.extend_from_slice(&crc.to_le_bytes());
    }
    frames
}

/// RF-2: Shared dimension validation for `store` and `store_batch`.
#[inline]
fn validate_dimension(expected: usize, actual: usize) -> io::Result<()> {
    if actual != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Vector dimension mismatch: expected {expected}, got {actual}"),
        ));
    }
    Ok(())
}

impl VectorStorage for MmapStorage {
    /// Once this returns `Ok` the vector's log entry is as durable as the mode
    /// makes a write, on the disk under `DurabilityMode::Fsync` (#898); a
    /// batch waits for `flush()`.
    fn store(&mut self, id: u64, vector: &[f32]) -> io::Result<()> {
        self.store_all(&[(id, vector)], self.durability.into())
    }

    fn store_batch(&mut self, vectors: &[(u64, &[f32])]) -> io::Result<usize> {
        self.store_all(vectors, Barrier::Held)?;
        Ok(vectors.len())
    }

    fn retrieve(&self, id: u64) -> io::Result<Option<Vec<f32>>> {
        // EPIC-033/US-004: Use sharded index for reduced contention
        let Some(offset) = self.index.get(id) else {
            return Ok(None);
        };

        let mmap = self.mmap.read();
        let vector_size = self.dimension * std::mem::size_of::<f32>();

        // Use checked arithmetic so a corrupt near-`usize::MAX` index offset
        // cannot wrap past the bound check and panic on the slice below
        // (mirrors `validate_offset` on the zero-copy `retrieve_ref` path).
        let end = offset.checked_add(vector_size).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Offset arithmetic overflow while reading vector",
            )
        })?;
        if end > mmap.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Offset out of bounds",
            ));
        }

        let vector = bytes_to_vector(&mmap[offset..end], self.dimension);
        drop(mmap);
        Ok(Some(vector))
    }

    fn delete(&mut self, id: u64) -> io::Result<()> {
        self.delete_batch(&[id])
    }

    fn flush(&mut self) -> io::Result<()> {
        // Issue #423: Fast durability barrier — WAL + mmap only, no index file.
        //
        // The WAL contains enough information to reconstruct the index on
        // recovery via `wal_replay::replay_wal_to_index`. Writing `vectors.idx`
        // on every flush added ~5-10ms (serialize + fsync) that is unnecessary
        // for crash safety.
        //
        // Use `flush_full()` to also persist the index file (e.g., before
        // shutdown or compaction), or `flush_index()` to write only the index.
        //
        // 1. Flush Mmap
        self.mmap.write().flush()?;

        // 2. Flush WAL — skip entirely when DurabilityMode::None (Issue #423
        // Component 4: no WAL writes occurred, nothing to sync).
        if self.durability != DurabilityMode::None {
            self.wal.write().barrier(self.durability.into())?;
        }

        Ok(())
    }

    fn len(&self) -> usize {
        self.index.len()
    }

    fn ids(&self) -> Vec<u64> {
        self.index.keys()
    }
}

impl MmapStorage {
    /// Returns `true` when a vector is stored under `id` — an index lookup,
    /// without reading the vector itself.
    pub(crate) fn contains(&self, id: u64) -> bool {
        self.index.contains_key(id)
    }

    /// Whether a write goes through the log, or straight to the data file.
    pub(crate) fn is_logged(&self) -> bool {
        self.durability != DurabilityMode::None
    }

    /// Stores the vectors of a row write: one append of the log, brought to
    /// the configured barrier. Accepted, they are as durable as the mode
    /// makes a write; refused, nothing of them is stored or in the log. A
    /// store that waits for a later `flush` would be live by the time that
    /// barrier fails.
    ///
    /// Without a log ([`DurabilityMode::None`]) the data file is synced: it
    /// is all that is written.
    pub(crate) fn store_rows(&mut self, vectors: &[(u64, &[f32])]) -> io::Result<()> {
        self.store_all(vectors, self.durability.into())?;
        if self.durability == DurabilityMode::None {
            self.mmap.write().flush()?;
        }
        Ok(())
    }

    /// Where the log ends, as [`Self::put_back`] takes it.
    pub(crate) fn log_place(&self) -> LogPlace {
        self.wal.read().place()
    }

    /// Takes back a write that appended `written` to the log and whose ids
    /// held `before` it what it says: their vector, or none. The data file
    /// and the log ([`Self::take_off_the_log`]), then the index.
    ///
    /// # Errors
    ///
    /// The I/O error of the log: the ids hold what they held all the same,
    /// and so do they at the next open once the log could be cut or written
    /// (`AppendLog::append_or_owe`).
    pub(crate) fn put_back(
        &mut self,
        before: &[(u64, Option<Vec<f32>>)],
        written: &[Range<LogPlace>],
    ) -> io::Result<()> {
        let held: Vec<(u64, &[f32])> = before
            .iter()
            .filter_map(|(id, vector)| Some((*id, vector.as_deref()?)))
            .collect();
        let new = before.iter().filter(|(_, vector)| vector.is_none());
        let new: Vec<u64> = new.map(|&(id, _)| id).collect();
        let vector_size = self.dimension * std::mem::size_of::<f32>();
        self.changes
            .record(before.iter().map(|&(id, _)| id).collect::<Vec<_>>());
        self.write_vectors_to_mmap(&held, vector_size, &FxHashMap::default())?;
        let logged = self.take_off_the_log(&held, &new, written);
        for id in new {
            if logged.is_ok() {
                self.remove_from_index_and_punch(id);
            } else {
                // Not punched: no entry on the disk says it is deleted.
                self.index.remove(id);
            }
        }
        logged
    }

    /// Cuts `written` off the log, or writes behind it the vectors of `held`
    /// and the deletion of `new`.
    ///
    /// Cut, the write leaves the data file alone to say what the ids of
    /// `held` hold, and the refused vectors were written there in place: so
    /// it is synced first. A consumer of the log may have read the records.
    fn take_off_the_log(
        &self,
        held: &[(u64, &[f32])],
        new: &[u64],
        written: &[Range<LogPlace>],
    ) -> io::Result<()> {
        if self.durability == DurabilityMode::None {
            return Ok(());
        }
        let read_by_none = self.watermarks().min_watermark().is_none();
        let may_cut = read_by_none && self.sync_vectors(held).is_ok();
        let mut wal = self.wal.write();
        if may_cut && wal.cut_last(written)? {
            return Ok(());
        }
        let mut frames = store_frames(held, self.dimension * std::mem::size_of::<f32>());
        frames.extend(delete_frames(new));
        wal.append_or_owe(&frames, self.durability.into())
    }

    /// Syncs the part of the data file the ids of `held` are in, where the
    /// mode makes a write last through a power cut.
    fn sync_vectors(&self, held: &[(u64, &[f32])]) -> io::Result<()> {
        let places = || held.iter().filter_map(|&(id, _)| self.index.get(id));
        let (Some(first), Some(last)) = (places().min(), places().max()) else {
            return Ok(());
        };
        if self.durability != DurabilityMode::Fsync {
            return Ok(());
        }
        let len = last - first + self.dimension * std::mem::size_of::<f32>();
        self.mmap.read().flush_range(first, len)?;
        #[cfg(all(test, unix))]
        crate::storage::power_cut_hooks::mapped_synced(
            &self.data_file,
            first as u64..(first + len) as u64,
        );
        Ok(())
    }

    /// Stores `vectors`, their log entries brought to `barrier`: every store
    /// of this type.
    ///
    /// The data file grows first, then the log takes the whole batch or
    /// none of it (`AppendLog::append`), then the batch is applied. Refused
    /// at either, it left nothing: not in the log, where a later
    /// acknowledged entry would land behind it, nor in the index.
    fn store_all(&mut self, vectors: &[(u64, &[f32])], barrier: Barrier) -> io::Result<()> {
        if vectors.is_empty() {
            return Ok(());
        }
        vectors
            .iter()
            .try_for_each(|(_, vector)| validate_dimension(self.dimension, vector.len()))?;
        let vector_size = self.dimension * std::mem::size_of::<f32>();
        let (new_vector_offsets, total_new_size) =
            self.compute_new_offsets(vectors, vector_size)?;
        let end = self.make_room(total_new_size)?;
        // Issue #423: no log under `DurabilityMode::None`, for bulk imports.
        if self.durability != DurabilityMode::None {
            let frames = store_frames(vectors, vector_size);
            self.wal.write().append(&frames, barrier)?;
        }
        self.changes.record(vectors.iter().map(|&(id, _)| id));
        self.next_offset.store(end, Ordering::Release);
        self.write_vectors_to_mmap(vectors, vector_size, &new_vector_offsets)?;
        self.index_new_vectors(new_vector_offsets);
        Ok(())
    }

    fn index_new_vectors(&self, offsets: FxHashMap<u64, usize>) {
        for (id, offset) in offsets {
            self.index.insert(id, offset);
        }
    }

    /// Grows the data file by the `added` bytes of new vectors, on blocks the
    /// disk gave it (`reserve_blocks`), and returns the end they reach. `checked_add` before anything is committed, so an
    /// overflowing batch cannot leave `next_offset` advanced (#898).
    fn make_room(&mut self, added: usize) -> io::Result<usize> {
        let start = self.next_offset.load(Ordering::Acquire);
        let end = start.checked_add(added).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "batch store offset overflow")
        })?;
        if added > 0 {
            self.ensure_capacity(end)?;
            #[cfg(target_os = "linux")]
            crate::storage::compaction::reserve_blocks(
                &self.data_file,
                start as u64,
                added as u64,
            )?;
        }
        Ok(end)
    }

    /// Deletes vectors, one or many, under ONE durability barrier.
    ///
    /// # Crash-safety ordering (#898 invariant, batch granularity)
    ///
    /// Every delete entry reaches the WAL — flushed unconditionally, fsynced
    /// under [`DurabilityMode::Fsync`] — BEFORE any hole-punch below zeroes
    /// on-disk bytes. A crash before the barrier loses the whole batch's
    /// deletes (the vectors simply remain live; nothing was punched yet);
    /// a crash after it replays every delete. A punched region is therefore
    /// always shadowed by a durable delete record — no id can be resurrected
    /// as a zero vector.
    ///
    /// # Errors
    ///
    /// Returns an error if the WAL write, flush, or fsync fails. On error
    /// nothing has been applied, and nothing of the batch is in the WAL
    /// (`AppendLog::append`): the index and data file are untouched, and no
    /// open replays it.
    pub(crate) fn delete_batch(&mut self, ids: &[u64]) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }

        // 1. All delete frames in one write, under one barrier.
        if self.durability != DurabilityMode::None {
            let frames = delete_frames(ids);
            self.wal.write().append(&frames, self.durability.into())?;
        }
        self.changes.record(ids.iter().copied());

        // 2. Apply: index removal + hole-punch, only after the WAL barrier.
        for &id in ids {
            self.remove_from_index_and_punch(id);
        }

        Ok(())
    }

    /// Removes `id` from the index and hole-punches its data region.
    ///
    /// Callers MUST have made the corresponding WAL delete entry durable (per
    /// their durability mode) before calling — the hole-punch is destructive (see the #898 note in [`Self::delete_batch`]).
    fn remove_from_index_and_punch(&self, id: u64) {
        // Get offset before removing from index (for hole-punch).
        // EPIC-033/US-004: Use sharded index for reduced contention.
        let offset = self.index.get(id);

        self.index.remove(id);

        // EPIC-033/US-003: Hole-punch to reclaim disk space immediately.
        // This releases disk blocks back to the filesystem without rewriting
        // the file.
        if let Some(offset) = offset {
            let vector_size = self.dimension * std::mem::size_of::<f32>();
            // Best-effort: ignore errors (space will be reclaimed on compact())
            // Reason: offset and vector_size are bounded by file size, always fit in u64 on 64-bit
            let offset_u64 = u64::try_from(offset).unwrap_or(u64::MAX);
            let size_u64 = u64::try_from(vector_size).unwrap_or(u64::MAX);
            if offset_u64 != u64::MAX && size_u64 != u64::MAX {
                let _ =
                    crate::storage::compaction::punch_hole(&self.data_file, offset_u64, size_u64);
            }
        }
    }

    /// Computes offsets for new vectors (not yet in the index).
    ///
    /// Returns a map of `(id -> offset)` for new vectors and the total
    /// byte size needed for all new vectors.
    fn compute_new_offsets(
        &self,
        vectors: &[(u64, &[f32])],
        vector_size: usize,
    ) -> io::Result<(FxHashMap<u64, usize>, usize)> {
        let mut new_vector_offsets: FxHashMap<u64, usize> = FxHashMap::default();
        new_vector_offsets.reserve(vectors.len());
        // M-2: single Acquire load gives a consistent base under `&mut self`.
        let base = self.next_offset.load(Ordering::Acquire);
        let mut total_new_size = 0usize;

        for &(id, _) in vectors {
            if !self.index.contains_key(id) {
                // #898 follow-up: checked arithmetic so a pathological batch
                // cannot wrap an offset/size past the validated allocator state.
                let offset = base.checked_add(total_new_size).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "batch store offset overflow")
                })?;
                new_vector_offsets.insert(id, offset);
                total_new_size = total_new_size.checked_add(vector_size).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "batch store size overflow")
                })?;
            }
        }

        Ok((new_vector_offsets, total_new_size))
    }

    /// Writes all vectors to the mmap, resolving offsets from the index
    /// or from `new_vector_offsets` for newly inserted IDs.
    fn write_vectors_to_mmap(
        &self,
        vectors: &[(u64, &[f32])],
        vector_size: usize,
        new_vector_offsets: &FxHashMap<u64, usize>,
    ) -> io::Result<()> {
        let mut mmap = self.mmap.write();

        for &(id, vector) in vectors {
            let vector_bytes = vector_to_bytes(vector);

            let offset = if let Some(existing) = self.index.get(id) {
                existing
            } else {
                new_vector_offsets.get(&id).copied().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "ID not found in new_vector_offsets",
                    )
                })?
            };

            let end = offset.checked_add(vector_size).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "batch store offset overflow")
            })?;
            mmap[offset..end].copy_from_slice(vector_bytes);
        }
        drop(mmap);

        Ok(())
    }
}
