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
use crate::storage::log_payload::{crc32_hash, DurabilityMode};
use crate::storage::traits::VectorStorage;
use crate::storage::vector_bytes::{bytes_to_vector, vector_to_bytes};

use rustc_hash::FxHashMap;
use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::Ordering;

/// Writes a CRC32-framed store entry to the WAL.
///
/// Format: `[op:1][id:8][len:4][data:N][crc32:4]`
///
/// The CRC32 covers `op + id + len + data`.
///
/// Reuses `buf` to avoid per-call heap allocation in batch mode.
/// Callers must provide a `Vec<u8>` that will be `clear()`-ed and reused.
/// Pattern mirrors `LogPayloadStorage::write_store_record`.
fn write_wal_store_entry(
    wal: &mut io::BufWriter<File>,
    id: u64,
    data: &[u8],
    buf: &mut Vec<u8>,
) -> io::Result<()> {
    serialize_wal_store_entry(id, data, buf);
    let crc = crc32_hash(buf);
    wal.write_all(buf)?;
    wal.write_all(&crc.to_le_bytes())
}

/// Per-entry WAL overhead: op(1) + id(8) + len(4) + crc(4) = 17 bytes.
const WAL_STORE_ENTRY_OVERHEAD: usize = 17;

/// Serializes multiple CRC32-framed store entries into `group_buf` and
/// writes them to the WAL in a single `write_all` call.
///
/// Each entry retains the standard per-entry CRC32 frame for backward
/// compatibility with [`wal_replay`](super::wal_replay). The only difference from calling
/// [`write_wal_store_entry`] in a loop is that the I/O is coalesced:
/// one syscall instead of 2N.
///
/// `entry_buf` is a scratch buffer reused for CRC computation per entry.
fn write_wal_store_entries_grouped(
    wal: &mut io::BufWriter<File>,
    vectors: &[(u64, &[f32])],
    vector_byte_size: usize,
    entry_buf: &mut Vec<u8>,
    group_buf: &mut Vec<u8>,
) -> io::Result<()> {
    let entry_size = vector_byte_size + WAL_STORE_ENTRY_OVERHEAD;
    group_buf.clear();
    group_buf.reserve(vectors.len() * entry_size);

    for &(id, vector) in vectors {
        let data = vector_to_bytes(vector);
        serialize_wal_store_entry(id, data, entry_buf);
        let crc = crc32_hash(entry_buf);
        group_buf.extend_from_slice(entry_buf);
        group_buf.extend_from_slice(&crc.to_le_bytes());
    }

    wal.write_all(group_buf)
}

/// Serializes a single WAL store frame (without CRC suffix) into `buf`.
///
/// After this call, `buf` contains `[op:1][id:8][len:4][data:N]` which is
/// the payload that CRC32 covers.
fn serialize_wal_store_entry(id: u64, data: &[u8], buf: &mut Vec<u8>) {
    buf.clear();
    buf.push(1u8);
    buf.extend_from_slice(&id.to_le_bytes());
    // Reason: Vector byte length is dimension * 4. With max dimension 65536,
    // max bytes = 262144 which fits in u32 (max 4,294,967,295).
    #[allow(clippy::cast_possible_truncation)]
    let len_u32 = data.len() as u32;
    buf.extend_from_slice(&len_u32.to_le_bytes());
    buf.extend_from_slice(data);
}

/// Writes a CRC32-framed delete entry to the WAL.
///
/// Format: `[op:1][id:8][crc32:4]`
///
/// The CRC32 covers `op + id`.
///
/// Reuses `buf` to avoid per-call heap allocation in batch mode.
/// Pattern mirrors `write_wal_store_entry`.
fn write_wal_delete_entry(
    wal: &mut io::BufWriter<File>,
    id: u64,
    buf: &mut Vec<u8>,
) -> io::Result<()> {
    buf.clear();
    buf.push(2u8);
    buf.extend_from_slice(&id.to_le_bytes());
    let crc = crc32_hash(buf);
    wal.write_all(buf)?;
    wal.write_all(&crc.to_le_bytes())
}

/// Per-entry WAL delete frame size: op(1) + id(8) + crc(4) = 13 bytes.
const WAL_DELETE_ENTRY_SIZE: usize = 13;

/// Serializes multiple CRC32-framed delete entries and writes them to the
/// WAL in a single `write_all` call.
///
/// Each entry retains the standard per-entry CRC32 frame of
/// [`write_wal_delete_entry`], so replay is unchanged — only the I/O is
/// coalesced (one syscall instead of 2N). Mirrors
/// [`write_wal_store_entries_grouped`].
fn write_wal_delete_entries_grouped(wal: &mut io::BufWriter<File>, ids: &[u64]) -> io::Result<()> {
    let mut entry_buf = Vec::with_capacity(1 + 8);
    let mut group_buf = Vec::with_capacity(ids.len() * WAL_DELETE_ENTRY_SIZE);

    for &id in ids {
        entry_buf.clear();
        entry_buf.push(2u8);
        entry_buf.extend_from_slice(&id.to_le_bytes());
        let crc = crc32_hash(&entry_buf);
        group_buf.extend_from_slice(&entry_buf);
        group_buf.extend_from_slice(&crc.to_le_bytes());
    }

    wal.write_all(&group_buf)
}

/// The barrier of a delete batch: its frames flushed and, under
/// [`DurabilityMode::Fsync`], synced.
fn delete_barrier(wal: &mut io::BufWriter<File>, durability: DurabilityMode) -> io::Result<()> {
    #[cfg(test)]
    if crate::storage::vector_delete_flush_fails() {
        return Err(io::Error::other("injected vector WAL flush failure"));
    }
    wal.flush()?;
    if durability == DurabilityMode::Fsync {
        wal.get_ref().sync_all()?;
    }
    Ok(())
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
    fn store(&mut self, id: u64, vector: &[f32]) -> io::Result<()> {
        validate_dimension(self.dimension, vector.len())?;
        self.changes.record([id]);

        let vector_bytes = vector_to_bytes(vector);

        // 1. Write to WAL with CRC32 framing (Issue #317).
        // Issue #423: Skip WAL when DurabilityMode::None for bulk imports.
        // #898: Honor DurabilityMode::Fsync on the single-store path — the
        // entry must be durable on disk before this call returns Ok. Batched
        // paths stay deferred and rely on `flush()` for their barrier.
        if self.durability != DurabilityMode::None {
            let mut wal = self.wal.write();
            let mut buf = Vec::with_capacity(1 + 8 + 4 + vector_bytes.len());
            write_wal_store_entry(&mut wal, id, vector_bytes, &mut buf)?;
            if self.durability == DurabilityMode::Fsync {
                wal.flush()?;
                wal.get_ref().sync_all()?;
            }
        }

        // 2. Determine offset (EPIC-033/US-004: Use sharded index)
        let vector_size = vector_bytes.len();

        // #898 follow-up: validate the new offset with `checked_add` BEFORE
        // committing the `fetch_add`. Previously the allocator was advanced
        // first, so on the overflow error path `next_offset` was left
        // advanced/wrapped — corrupting allocator state for subsequent stores.
        // We reserve the slot only after the bounds check passes.
        let (offset, end, is_new) = if let Some(existing_offset) = self.index.get(id) {
            let end = existing_offset.checked_add(vector_size).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "store offset overflow")
            })?;
            (existing_offset, end, false)
        } else {
            // M-2: Use Acquire/AcqRel to ensure mmap writes are visible on ARM/RISC-V.
            let offset = self.next_offset.load(Ordering::Acquire);
            let end = offset.checked_add(vector_size).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "store offset overflow")
            })?;
            // Reserve only after validation: `end` is the new watermark.
            self.next_offset.store(end, Ordering::Release);
            (offset, end, true)
        };

        // Ensure capacity and write
        self.ensure_capacity(end)?;

        {
            let mut mmap = self.mmap.write();
            mmap[offset..end].copy_from_slice(vector_bytes);
        }

        // 3. Update Index if new (EPIC-033/US-004: Use sharded index)
        if is_new {
            self.index.insert(id, offset);
        }

        Ok(())
    }

    fn store_batch(&mut self, vectors: &[(u64, &[f32])]) -> io::Result<usize> {
        if vectors.is_empty() {
            return Ok(0);
        }
        self.changes.record(vectors.iter().map(|&(id, _)| id));

        let vector_size = self.dimension * std::mem::size_of::<f32>();

        // Validate all dimensions upfront
        for (_, vector) in vectors {
            validate_dimension(self.dimension, vector.len())?;
        }

        // 1. Calculate total space needed and prepare batch WAL entry
        // Perf: Use FxHashMap for O(1) lookup instead of Vec with O(n) find
        // EPIC-033/US-004: Use sharded index for reduced contention
        let (new_vector_offsets, total_new_size) =
            self.compute_new_offsets(vectors, vector_size)?;

        // 2. Pre-allocate space for all new vectors at once.
        // #898 follow-up: validate the new watermark with `checked_add` BEFORE
        // committing it (mirroring `store()`), so an overflowing batch cannot
        // leave `next_offset` advanced/wrapped and corrupt allocator state.
        if total_new_size > 0 {
            let start_offset = self.next_offset.load(Ordering::Acquire);
            let end = start_offset.checked_add(total_new_size).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "batch store offset overflow")
            })?;
            self.ensure_capacity(end)?;
            self.next_offset.store(end, Ordering::Release);
        }

        // 3. WAL group write: serialize all entries into one buffer, single
        //    write_all() call. Each entry keeps its own CRC32 frame for backward
        //    compatibility with wal_replay. Reduces syscalls from ~N to 1.
        //    Issue #423 Component 4: Skip WAL when DurabilityMode::None.
        if self.durability != DurabilityMode::None {
            let mut wal = self.wal.write();
            let mut entry_buf = Vec::with_capacity(1 + 8 + 4 + vector_size);
            let mut group_buf = Vec::new();
            write_wal_store_entries_grouped(
                &mut wal,
                vectors,
                vector_size,
                &mut entry_buf,
                &mut group_buf,
            )?;
            // Note: no fsync here, caller controls durability via `flush()`.
        }

        // 4. Write all vectors to mmap contiguously
        self.write_vectors_to_mmap(vectors, vector_size, &new_vector_offsets)?;

        // 5. Batch update index (EPIC-033/US-004: Use sharded index)
        for (id, offset) in new_vector_offsets {
            self.index.insert(id, offset);
        }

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
        self.changes.record([id]);
        // 1. Write to WAL with CRC32 framing (Issue #317).
        // Issue #423 Component 4: Skip WAL when DurabilityMode::None.
        // #898 follow-up: the delete intent MUST reach the WAL before the
        // destructive `punch_hole` below. The hole-punch zeroes the on-disk
        // bytes; if we crashed after punching but before the delete record was
        // durable, replay would never see the delete and would re-insert the id
        // pointing at now-zeroed data — resurrecting it as a zero vector. So we
        // flush the BufWriter unconditionally (ordering correctness) and fsync
        // under Fsync (durability ack), mirroring the single-store path.
        if self.durability != DurabilityMode::None {
            let mut wal = self.wal.write();
            let mut buf = Vec::with_capacity(1 + 8);
            write_wal_delete_entry(&mut wal, id, &mut buf)?;
            wal.flush()?;
            if self.durability == DurabilityMode::Fsync {
                wal.get_ref().sync_all()?;
            }
        }

        // 2-4. Remove from index and hole-punch (shared with `delete_batch`).
        self.remove_from_index_and_punch(id);

        Ok(())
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
        match self.durability {
            DurabilityMode::Fsync => {
                let mut wal = self.wal.write();
                wal.flush()?;
                wal.get_ref().sync_all()?;
            }
            DurabilityMode::FlushOnly => {
                self.wal.write().flush()?;
            }
            DurabilityMode::None => {}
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

    /// Deletes a whole batch of vectors under ONE durability barrier.
    ///
    /// Batched counterpart of [`VectorStorage::delete`], which pays one WAL
    /// `flush` + `sync_all` PER ID: calling it in a loop is what made a batch
    /// delete of N points cost N fsyncs on this store alone (finding C3).
    /// Here every CRC32-framed delete entry is serialized into one buffer,
    /// written with a single `write_all`, and synced once — byte-for-byte
    /// identical to what N sequential [`VectorStorage::delete`] calls would
    /// have written, so [`super::wal_replay`] needs no change.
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
    /// nothing has been applied: the index and data file are untouched, and
    /// the batch's frames are taken back off the WAL — out of the writer and
    /// the file — so that no later flush makes them durable and no open
    /// replays them (logged when that fails).
    pub(crate) fn delete_batch(&mut self, ids: &[u64]) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }

        // 1. Group WAL write: all delete frames, one syscall, one barrier.
        if self.durability != DurabilityMode::None {
            let mut wal = self.wal.write();
            let start = wal.get_ref().metadata()?.len() + wal.buffer().len() as u64;
            let written = write_wal_delete_entries_grouped(&mut wal, ids)
                .and_then(|()| delete_barrier(&mut wal, self.durability));
            let retracted = match &written {
                Ok(()) => Ok(()),
                Err(_) => crate::storage::wal_retract::retract(&mut wal, start),
            };
            drop(wal);
            if let Err(retract_error) = retracted {
                tracing::error!(
                    %retract_error,
                    "a refused vector delete could not be taken back off the WAL: the \
                     next open may replay it"
                );
                self.changes.record(ids.iter().copied());
            }
            written?;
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
    /// Shared apply step of [`VectorStorage::delete`] and
    /// [`Self::delete_batch`]. Callers MUST have made the corresponding WAL
    /// delete entry durable (per their durability mode) before calling — the
    /// hole-punch is destructive (see the #898 note in `delete`).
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
