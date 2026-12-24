//! Log-structured payload storage with snapshot support.
//!
//! Stores payloads in an append-only log file with an in-memory index.
//! Supports periodic snapshots for fast cold-start recovery.
//!
//! ## WAL Entry Formats
//!
//! **CRC32-protected (current, markers 0xC3/0xC4):**
//! ```text
//! Store:  [0xC3: 1B] [id: 8B LE] [len: 4B LE] [payload: len B] [crc32: 4B LE]
//! Delete: [0xC4: 1B] [id: 8B LE] [crc32: 4B LE]
//! ```
//!
//! **Legacy (markers 1/2, read-only for backward compatibility):**
//! ```text
//! Store:  [1: 1B] [id: 8B LE] [len: 4B LE] [payload: len B]
//! Delete: [2: 1B] [id: 8B LE]
//! ```
//!
//! CRC32 covers all bytes preceding the CRC field. On CRC mismatch during
//! replay, the corrupted entry is skipped and a warning is logged.
//!
//! Snapshot format and I/O are handled by the [`super::snapshot`] module.

use super::append_log::{AppendLog, Barrier, PAYLOAD_LOG};
use super::log_payload_io::{push_store_record, push_tombstones};
use super::quarantine::keep_parts_beside;
use super::snapshot;
use super::traits::PayloadStorage;

// Re-export snapshot items for backward compatibility with existing imports
#[allow(unused_imports)] // SNAPSHOT_MAGIC/VERSION used only in test modules
pub(crate) use snapshot::{crc32_hash, SNAPSHOT_MAGIC, SNAPSHOT_VERSION};

use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::fs::File;
use std::io::{self, BufReader, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Controls how payload WAL writes are synced to disk.
///
/// - `Fsync` (default): `flush()` + `sync_all()` — full durability, safe against power loss.
/// - `FlushOnly`: `flush()` only — data reaches OS kernel but may be lost on power failure.
/// - `None`: No sync — maximum throughput for bulk imports where data can be re-derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DurabilityMode {
    /// Full durability: flush buffer + fsync to disk.
    #[default]
    Fsync,
    /// Flush buffer to OS only (no fsync). Faster but not power-loss safe.
    FlushOnly,
    /// No sync at all. Maximum throughput for bulk imports.
    None,
}

/// Which ids a payload store holds, read without the store's guard
/// ([`LogPayloadStorage::held_ids`]): what a graph's write reads of the store
/// it does not write, under node locks that keep its answer true
/// (`collection/core/size.rs`).
#[derive(Clone)]
pub(crate) struct HeldPayloadIds(Arc<RwLock<FxHashMap<u64, u64>>>);

impl HeldPayloadIds {
    /// Whether the store holds a payload under `id`.
    pub(crate) fn contains(&self, id: u64) -> bool {
        self.0.read().contains_key(&id)
    }
}

/// Log-structured payload storage with snapshot support.
///
/// Stores payloads in an append-only log file with an in-memory index.
/// Supports periodic snapshots for O(1) cold-start recovery instead of O(N) WAL replay.
#[allow(clippy::module_name_repetitions)]
pub struct LogPayloadStorage {
    /// Directory path for storage files
    path: PathBuf,
    /// In-memory index: ID -> Offset of length field in WAL
    index: Arc<RwLock<FxHashMap<u64, u64>>>,
    /// Write-Ahead Log writer (append-only)
    wal: RwLock<AppendLog>,
    /// Independent file handle for reading, protected for seeking
    reader: RwLock<File>,
    /// WAL position at last snapshot (0 = no snapshot)
    last_snapshot_wal_pos: RwLock<u64>,
    /// Durability mode for WAL writes
    durability: DurabilityMode,
    /// Tracked WAL write position (avoids flush+metadata syscall for `DurabilityMode::None`)
    write_offset: RwLock<u64>,
    /// The ids its writes changed, by revision ([`LogPayloadStorage::changes`]).
    changes: super::ChangeLog,
}

// Same reasoning as `MmapStorage`: the id index is shared through `Arc` for
// `held_ids`, its `parking_lot` lock never poisons, and a panic mid-write
// leaves it as the owned index was left. The store stays `UnwindSafe`.
impl std::panic::UnwindSafe for LogPayloadStorage {}

use super::wal_entry::WalEntry;

impl LogPayloadStorage {
    /// Creates a new `LogPayloadStorage` with the default durability mode (`Fsync`).
    ///
    /// If a snapshot file exists and is valid, loads from snapshot and replays
    /// only the WAL delta for fast startup. Otherwise, falls back to full WAL replay.
    ///
    /// # Errors
    ///
    /// Returns an error if file operations fail.
    pub fn new<P: AsRef<Path>>(path: P) -> io::Result<Self> {
        Self::new_with_durability(path, DurabilityMode::default())
    }

    /// Creates a new `LogPayloadStorage` with the specified durability mode.
    ///
    /// See [`DurabilityMode`] for available modes and their trade-offs.
    ///
    /// # Errors
    ///
    /// Returns an error if file operations fail.
    pub fn new_with_durability<P: AsRef<Path>>(
        path: P,
        durability: DurabilityMode,
    ) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        std::fs::create_dir_all(&path)?;
        let log_path = path.join("payloads.log");

        let mut wal = AppendLog::open(&log_path, PAYLOAD_LOG)?;
        let (reader, wal_len) = Self::open_wal_reader(&log_path)?;
        let (index, last_snapshot_wal_pos, good_len) =
            Self::load_or_replay_index(&path, &log_path, wal_len)?;
        Self::cut_torn_tail(&mut wal, &log_path, good_len..wal_len)?;
        let write_offset = wal.end();

        Ok(Self {
            path,
            index: Arc::new(RwLock::new(index)),
            wal: RwLock::new(wal),
            reader: RwLock::new(reader),
            last_snapshot_wal_pos: RwLock::new(last_snapshot_wal_pos),
            durability,
            write_offset: RwLock::new(write_offset),
            changes: super::ChangeLog::default(),
        })
    }

    /// Which ids its writes changed, by revision: every store and delete
    /// records the ids it wrote — a refused one wrote none — under the store's
    /// write guard, so two holds of the read guard reading the same revision
    /// read the same payloads, and a later one can ask which ids changed in
    /// between. What a ranked walk reads between its holds
    /// (`collection/search/ranked.rs`).
    #[must_use]
    pub(crate) fn changes(&self) -> &super::ChangeLog {
        &self.changes
    }

    /// Opens the WAL file, which the open of its append side created if it
    /// was absent, for random-access reading.
    ///
    /// Returns the reader handle and the current WAL length in bytes.
    fn open_wal_reader(log_path: &Path) -> io::Result<(File, u64)> {
        let reader = File::open(log_path)?;
        let wal_len = reader.metadata()?.len();
        Ok((reader, wal_len))
    }

    /// Cuts `tail`, what the replay of the log could not read, off its end.
    ///
    /// Replay stops at the first unreadable record, so every byte from there
    /// on is unreachable by it; leaving them in place would make later
    /// appends land behind the garbage, and the next open would stop at the
    /// garbage again and never reach them (#2754). They are the only copy of
    /// whatever they were: they are kept beside the log, durably, first
    /// ([`keep_parts_beside`]). The cut is durable before any new write.
    ///
    /// # Errors
    ///
    /// The I/O error of keeping them, with nothing cut; or that of the cut.
    fn cut_torn_tail(wal: &mut AppendLog, log_path: &Path, tail: Range<u64>) -> io::Result<()> {
        if tail.is_empty() {
            return Ok(());
        }
        let kept = keep_parts_beside(log_path, std::slice::from_ref(&tail))?;
        wal.cut_to(tail.start)?;
        tracing::warn!(
            log = %log_path.display(),
            kept = %kept.display(),
            readable_bytes = tail.start,
            unreadable_bytes = tail.end - tail.start,
            "payload WAL: what replay could not read was moved beside it"
        );
        Ok(())
    }

    /// Loads the payload index, trying a snapshot first, falling back to full WAL replay.
    ///
    /// Returns `(index, last_snapshot_wal_position, good_wal_len)` where
    /// `good_wal_len` is where replay stopped: `wal_len` when every record was
    /// replayed, or the last good record boundary when a torn tail is present.
    fn load_or_replay_index(
        dir: &Path,
        log_path: &Path,
        wal_len: u64,
    ) -> io::Result<(FxHashMap<u64, u64>, u64, u64)> {
        let snapshot_path = dir.join("payloads.snapshot");
        match snapshot::load_snapshot(&snapshot_path) {
            Ok((snapshot_index, snapshot_wal_pos)) => {
                let (index, good_len) =
                    Self::replay_wal_from(log_path, snapshot_index, snapshot_wal_pos, wal_len)?;
                Ok((index, snapshot_wal_pos, good_len))
            }
            Err(e) => {
                // `NotFound` is the expected cold-start case (no snapshot yet).
                // Any other error kind means a snapshot existed but failed to
                // load (corrupt header, truncated file, bad CRC) — surface it
                // so operators can see recovery fell back to a full WAL
                // replay instead of the fast path, even though the fallback
                // itself is correct.
                if e.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(
                        error = %e,
                        path = %snapshot_path.display(),
                        "payload snapshot failed to load, falling back to full WAL replay"
                    );
                }
                let (index, good_len) =
                    Self::replay_wal_from(log_path, FxHashMap::default(), 0, wal_len)?;
                Ok((index, 0, good_len))
            }
        }
    }

    /// Replays WAL entries from `start_pos` to `end_pos`, updating the index.
    ///
    /// Returns the index and the offset at which replay stopped: `end_pos` when
    /// every record was replayed, or the start of the first torn/corrupt record
    /// (the last good record boundary) when replay stopped early.
    fn replay_wal_from(
        log_path: &Path,
        mut index: FxHashMap<u64, u64>,
        start_pos: u64,
        end_pos: u64,
    ) -> io::Result<(FxHashMap<u64, u64>, u64)> {
        if start_pos >= end_pos {
            return Ok((index, end_pos));
        }

        let file = File::open(log_path)?;
        let mut reader_buf = BufReader::new(file);
        reader_buf.seek(SeekFrom::Start(start_pos))?;

        let mut pos = start_pos;
        while pos < end_pos {
            // `read` returns `None` to stop cleanly on a torn tail (crash
            // mid-append) or on mid-stream corruption (unknown marker), keeping
            // every entry replayed so far; see `wal_entry`'s policy.
            let Some(entry) = WalEntry::read(&mut reader_buf, pos) else {
                break;
            };
            // `apply` returns `Ok(None)` for a torn tail in the payload region
            // (short/oversized final record): stop cleanly, keeping prior entries.
            let Some(next_pos) = entry.apply(&mut index, &mut reader_buf, end_pos)? else {
                break;
            };
            pos = next_pos;
        }

        Ok((index, pos))
    }

    /// Creates a snapshot of the current index state.
    ///
    /// The snapshot captures:
    /// - Current WAL position
    /// - All index entries (ID -> offset mappings)
    /// - CRC32 checksum for integrity
    ///
    /// # Errors
    ///
    /// Returns an error if file operations fail.
    pub fn create_snapshot(&mut self) -> io::Result<()> {
        // Flush WAL before snapshotting to ensure data is on disk for the reader
        self.wal.write().barrier(Barrier::Synced)?;

        let index = self.index.read();
        let wal_pos = *self.write_offset.read();

        snapshot::create_snapshot_file(&self.path, &index, wal_pos)?;

        *self.last_snapshot_wal_pos.write() = wal_pos;

        Ok(())
    }

    /// Number of ids holding a payload: an in-memory index read, no I/O.
    pub(crate) fn len(&self) -> usize {
        self.index.read().len()
    }

    /// The log position the next record is written at. The log is
    /// append-only, so every record written from here on starts at or after
    /// it ([`Self::ids_written_since`]).
    pub(crate) fn wal_position(&self) -> u64 {
        *self.write_offset.read()
    }

    /// The ids whose stored payload was written at or after `position`
    /// ([`Self::wal_position`]): those whose record starts there or later.
    /// An id deleted since holds no payload and is not listed. An index scan,
    /// no I/O.
    pub(crate) fn ids_written_since(&self, position: u64) -> Vec<u64> {
        // The index holds the offset of a record's length field, inside the
        // record: past its start, and before the end of any record that
        // starts before `position`, a record boundary.
        self.index
            .read()
            .iter()
            .filter(|&(_, &offset)| offset >= position)
            .map(|(&id, _)| id)
            .collect()
    }

    /// Where the payload of each id of `ids` is in the log, `None` where the
    /// id stores none: what [`Self::put_back`] takes. An index lookup, no I/O.
    pub(crate) fn positions(&self, ids: &[u64]) -> Vec<(u64, Option<u64>)> {
        let index = self.index.read();
        ids.iter()
            .map(|&id| (id, index.get(&id).copied()))
            .collect()
    }

    /// Takes back the write that appended `appended` to the log, its ids
    /// holding again what they held `before` ([`Self::positions`]): the log
    /// is append-only, so the payloads they had are still in it.
    ///
    /// The records of the write leave the log while nothing was written
    /// behind them, which takes no room on a full disk; else the payloads the
    /// ids had, and the tombstones of those that had none, are written behind
    /// them.
    ///
    /// # Errors
    ///
    /// The I/O error of the log: the ids hold what they held all the same,
    /// until the next open, which may replay the write.
    pub(crate) fn put_back(
        &mut self,
        before: &[(u64, Option<u64>)],
        appended: &[Range<u64>],
    ) -> io::Result<()> {
        {
            let mut index = self.index.write();
            for &(id, position) in before {
                match position {
                    Some(position) => index.insert(id, position),
                    None => index.remove(&id),
                };
            }
        }
        self.changes
            .record(before.iter().map(|&(id, _)| id).collect::<Vec<_>>());
        if self.cut_last_records(appended)? {
            return Ok(());
        }
        let records = self.records_of(before.iter().map(|&(id, _)| id))?;
        let appended = self.wal.write().append(&records, self.durability.into());
        self.follow_the_log();
        appended.map(drop)
    }

    /// The records a replay makes `ids` hold what they hold now from.
    fn records_of(&self, ids: impl Iterator<Item = u64>) -> io::Result<Vec<u8>> {
        let mut records = Vec::new();
        for id in ids {
            match self.retrieve(id)? {
                Some(payload) => {
                    push_store_record(&mut records, id, &payload)?;
                }
                None => push_tombstones(&mut records, &[id]),
            }
        }
        Ok(records)
    }

    /// Brings `write_offset` to the end of the log.
    fn follow_the_log(&self) {
        let end = self.wal.read().end();
        *self.write_offset.write() = end;
    }

    /// Cuts `appended` off the end of the log, and answers whether it could:
    /// `false`, with nothing or only the last of them cut, when a record of
    /// another write is behind one of them, or a snapshot of the index counts
    /// on it.
    fn cut_last_records(&mut self, appended: &[Range<u64>]) -> io::Result<bool> {
        let snapshot = *self.last_snapshot_wal_pos.read();
        for range in appended.iter().rev() {
            if self.wal.read().end() != range.end || snapshot > range.start {
                return Ok(false);
            }
            let cut = self.wal.write().cut_to(range.start);
            self.follow_the_log();
            cut?;
        }
        Ok(true)
    }

    /// Returns `true` when a payload is stored under `id` — an index lookup,
    /// without reading the payload itself.
    pub(crate) fn contains(&self, id: u64) -> bool {
        self.index.read().contains_key(&id)
    }

    /// Which ids this store holds, readable without its guard: the index it
    /// keeps them in, shared (it locks itself).
    pub(crate) fn held_ids(&self) -> HeldPayloadIds {
        HeldPayloadIds(Arc::clone(&self.index))
    }

    /// Returns whether a new snapshot should be created.
    ///
    /// Heuristic: Returns true if WAL has grown by more than the default threshold
    /// bytes since the last snapshot.
    #[must_use]
    pub fn should_create_snapshot(&self) -> bool {
        snapshot::should_create_snapshot(
            *self.last_snapshot_wal_pos.read(),
            *self.write_offset.read(),
        )
    }

    /// Attempts to create a snapshot if the WAL has grown past the threshold.
    ///
    /// Best-effort: on failure the error is logged but not propagated,
    /// because the WAL write that triggered the check already succeeded.
    fn maybe_auto_snapshot(&mut self) {
        if self.should_create_snapshot() {
            if let Err(e) = self.create_snapshot() {
                tracing::warn!(
                    error = %e,
                    "Auto-snapshot after WAL growth failed; will retry on next write"
                );
            }
        }
    }

    /// Stores multiple payloads in a single batch operation.
    ///
    /// Optimized for bulk imports: acquires WAL + index + offset locks once,
    /// writes all records sequentially, and performs a **single** durability
    /// sync at the end instead of per-point fsync.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization, the WAL write or its sync fails:
    /// nothing of the batch is stored then.
    pub fn store_batch(&mut self, entries: &[(u64, &serde_json::Value)]) -> io::Result<()> {
        self.write_all(entries, &[], self.durability.into())
    }

    /// Stores multiple payloads without forcing an fsync at the end.
    ///
    /// Identical to [`store_batch`](Self::store_batch) except the final
    /// `sync_all()` is replaced by a buffer-only `flush()`. WAL entries are
    /// written and the `BufWriter` is flushed to the OS kernel, but not
    /// fsynced to disk.
    ///
    /// Use this for intermediate batches in a streaming bulk import, where
    /// only the final batch needs full durability. Call
    /// [`PayloadStorage::flush()`] after the last batch to force fsync.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization or the WAL write fails: nothing of
    /// the batch is stored then.
    pub fn store_batch_deferred(
        &mut self,
        entries: &[(u64, &serde_json::Value)],
    ) -> io::Result<()> {
        self.write_all(entries, &[], Barrier::Flushed)
    }

    /// Writes the payloads of a row write: stores `entries` and deletes the
    /// payloads of `deletes`, in one append under one barrier. Refused,
    /// nothing of either is stored or in the log.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization, the WAL write or its sync fails.
    pub(crate) fn write_rows(
        &mut self,
        entries: &[(u64, &serde_json::Value)],
        deletes: &[u64],
    ) -> io::Result<()> {
        // `&mut self` serializes all writers: no store of an id lands between
        // this read and the write of its tombstone.
        let live = self.live_ids(deletes);
        self.write_all(entries, &live, self.durability.into())
    }

    /// Stores `entries` and deletes `live`, ids the index holds, their
    /// records brought to `barrier`: every write of this type. The log takes
    /// the whole batch or none of it (`AppendLog::append`), and the index
    /// follows it.
    // The wal/index/write_offset triple is held together for the whole record
    // write on purpose: the WAL bytes, the index entries they describe and the
    // offset that bounds them must move as one, or a concurrent reader can see
    // an offset past bytes the index does not yet describe.
    #[expect(clippy::significant_drop_tightening)]
    fn write_all(
        &mut self,
        entries: &[(u64, &serde_json::Value)],
        live: &[u64],
        barrier: Barrier,
    ) -> io::Result<()> {
        if entries.is_empty() && live.is_empty() {
            return Ok(());
        }
        let mut records = Vec::with_capacity(256);
        let mut length_fields = Vec::with_capacity(entries.len());
        for &(id, payload) in entries {
            length_fields.push((id, push_store_record(&mut records, id, payload)?));
        }
        push_tombstones(&mut records, live);

        // Scoped block: lock guards released before auto-snapshot (which acquires locks).
        {
            let mut wal = self.wal.write();
            let mut index = self.index.write();
            let mut offset = self.write_offset.write();
            let start = wal.append(&records, barrier)?;
            *offset = wal.end();
            for (id, length_field) in length_fields {
                index.insert(id, start + length_field);
            }
            for id in live {
                index.remove(id);
            }
            let stored = entries.iter().map(|&(id, _)| id);
            let changed: Vec<u64> = stored.chain(live.iter().copied()).collect();
            self.changes.record(changed);
        }

        self.maybe_auto_snapshot();
        Ok(())
    }

    /// Deletes multiple payloads under ONE durability barrier.
    ///
    /// Every CRC-protected tombstone (`Marker(0xC4) | ID(8) | CRC32(4)`) is
    /// built into one buffer and appended with one sync, whatever the number
    /// of ids: a loop over single deletes cost one fsync PER POINT on this
    /// store (finding C3).
    ///
    /// Ids absent from the index are skipped (no tombstone): there is nothing
    /// for a replay to shadow, and no fsync to pay for it.
    ///
    /// # Crash contract
    ///
    /// The batch's tombstones become durable together: a crash before the
    /// sync loses ALL of them (the payloads simply remain live on replay —
    /// nothing is half-applied), a crash after it persists all. A torn tail
    /// inside the record group is skipped by CRC framing on replay. Index
    /// entries are removed only after the sync succeeded, so acknowledged
    /// in-memory state never runs ahead of the WAL.
    ///
    /// # Errors
    ///
    /// Returns an error if the WAL write or sync fails; the index is left
    /// untouched in that case, and nothing of the batch is in the WAL
    /// (`AppendLog::append`): no open replays it.
    pub fn delete_batch(&mut self, ids: &[u64]) -> io::Result<()> {
        self.write_rows(&[], ids)
    }

    /// The ids of `ids` the index holds, in the order given.
    fn live_ids(&self, ids: &[u64]) -> Vec<u64> {
        let index = self.index.read();
        ids.iter()
            .copied()
            .filter(|id| index.contains_key(id))
            .collect()
    }
}

impl PayloadStorage for LogPayloadStorage {
    fn store(&mut self, id: u64, payload: &serde_json::Value) -> io::Result<()> {
        self.store_batch(&[(id, payload)])
    }

    fn retrieve(&self, id: u64) -> io::Result<Option<serde_json::Value>> {
        let index = self.index.read();
        let Some(&offset) = index.get(&id) else {
            return Ok(None);
        };
        drop(index);

        // H-2: Only flush when DurabilityMode::None is configured: every write is in
        // the file once accepted in Fsync and FlushOnly modes.
        // Skipping this avoids acquiring the WAL write lock on every read, which would
        // serialize all readers behind writers.
        if self.durability == DurabilityMode::None {
            self.wal.write().expose()?;
        }

        // Positional reads (`read_at`/`seek_read`) take `&File` and never touch
        // a shared file cursor, so a *shared* read lock is enough: concurrent
        // hydrations no longer serialize behind an exclusive write lock. The
        // guard is also released before `serde_json::from_slice` so deserialize
        // runs fully outside the lock.
        let payload_bytes = {
            let reader = self.reader.read();
            // `write_offset` is the tracked WAL length: every append advances
            // it under the write path's lock and every entry lives strictly
            // below it, so it is a valid out-of-bounds guard for positional
            // reads — without paying a `metadata()` (fstat) syscall on every
            // single payload hydration.
            let file_len = *self.write_offset.read();
            read_length_prefixed_payload(&reader, offset, file_len)?
        };

        let payload = serde_json::from_slice(&payload_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        Ok(Some(payload))
    }

    fn delete(&mut self, id: u64) -> io::Result<()> {
        self.delete_batch(&[id])
    }

    fn flush(&mut self) -> io::Result<()> {
        self.wal.write().barrier(self.durability.into())
    }

    fn ids(&self) -> Vec<u64> {
        self.index.read().keys().copied().collect()
    }
}

/// Reads `buf.len()` bytes from `file` starting at absolute `offset` without
/// disturbing any shared file cursor.
///
/// Uses positional I/O (`pread` on Unix via [`std::os::unix::fs::FileExt`],
/// overlapped `ReadFile` on Windows via [`std::os::windows::fs::FileExt`]), so
/// the same `&File` can be read concurrently from many threads under a shared
/// lock — the offset is passed to the syscall rather than seeked on the handle.
///
/// [`std::os::windows::fs::FileExt`]: https://doc.rust-lang.org/std/os/windows/fs/trait.FileExt.html
#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset)
}

/// Windows counterpart to [`read_exact_at`]. `seek_read` carries the offset in
/// an `OVERLAPPED` structure (it does not rely on the shared cursor), so it is
/// safe under concurrent shared-locked reads; it may return short, so loop
/// until `buf` is filled.
#[cfg(windows)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut filled = 0usize;
    while filled < buf.len() {
        let read = file.seek_read(&mut buf[filled..], offset + filled as u64)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "failed to fill whole buffer",
            ));
        }
        filled += read;
    }
    Ok(())
}

/// Reads a length-prefixed payload at `offset`: a 4-byte LE length followed by
/// that many payload bytes. The declared length is bounded by the bytes
/// remaining after the prefix (OOM guard #897/#898) before allocating.
///
/// Uses positional reads on a borrowed `&File`, so callers only need a shared
/// read lock — the file cursor is never mutated.
fn read_length_prefixed_payload(file: &File, offset: u64, file_len: u64) -> io::Result<Vec<u8>> {
    let mut len_bytes = [0u8; 4];
    read_exact_at(file, &mut len_bytes, offset)?;
    let declared = u64::from(u32::from_le_bytes(len_bytes));

    // OOM guard (#897/#898): a corrupt length field must not drive an unbounded
    // allocation. The payload cannot exceed the bytes remaining after the prefix.
    let pos_after_len = offset.saturating_add(4);
    let remaining = file_len.saturating_sub(pos_after_len);
    if declared > remaining {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload length exceeds file size",
        ));
    }
    let len = usize::try_from(declared)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "payload length overflow"))?;

    let mut payload_bytes = vec![0u8; len];
    read_exact_at(file, &mut payload_bytes, pos_after_len)?;
    Ok(payload_bytes)
}
