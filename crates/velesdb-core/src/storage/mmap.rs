//! Memory-mapped file storage for vectors.
//!
//! Uses a combination of an index file (ID -> offset) and a data file (raw vectors).
//! Also implements a simple WAL for durability.
//!
//! # Safety Guarantees (EPIC-032/US-001)
//!
//! All vector data is stored with f32 alignment (4 bytes):
//! - Initial offset starts at 0 (aligned)
//! - Each vector occupies `dimension * 4` bytes (always a multiple of 4)
//! - Offsets are verified at runtime before pointer casting
//!
//! # P2 Optimization: Aggressive Pre-allocation
//!
//! To minimize blocking during `ensure_capacity` (which requires a write lock),
//! we use aggressive pre-allocation:
//! - Initial size: 16MB (vs 64KB before) - handles most small-medium datasets
//! - Growth: at least doubles the file, and by no less than 64MB - fewer resize operations
//! - Explicit `reserve_capacity()` for bulk imports

mod vector_io;
mod wal_replay;

use super::append_log::{AppendLog, Barrier, VECTOR_LOG};
use super::compaction;
use super::guard::VectorSliceGuard;
use super::index_recheck::IndexRecheck;
use super::log_payload::DurabilityMode;
use super::metrics::StorageMetrics;
use super::sharded_index::ShardedIndex;
use super::traits::VectorStorage;
use crate::metrics::global_guardrails_metrics;

use memmap2::MmapMut;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tracing::error;

/// Memory-mapped file storage for vectors.
///
/// Uses a combination of an index file (ID -> offset) and a data file (raw vectors).
/// Also implements a simple WAL for durability.
#[allow(clippy::module_name_repetitions)]
pub struct MmapStorage {
    /// Directory path for storage files
    path: PathBuf,
    /// Vector dimension
    dimension: usize,
    /// In-memory index of ID -> file offset
    /// EPIC-033/US-004: Sharded for reduced lock contention on read-heavy workloads
    index: Arc<ShardedIndex>,
    /// Write-Ahead Log writer
    wal: RwLock<AppendLog>,
    /// File handle for the data file (kept open for resizing).
    ///
    /// Stays `pub(super)` because [`ensure_capacity`](Self::ensure_capacity)'s
    /// sibling module (`mmap_capacity`) reopens (reassigns) this handle after a
    /// compaction swap; a read-only getter cannot express that reassignment.
    pub(super) data_file: File,
    /// Memory mapped data file
    mmap: RwLock<MmapMut>,
    /// Next available offset in the data file
    next_offset: AtomicUsize,
    /// P0 Audit: Metrics for monitoring `ensure_capacity` latency
    metrics: Arc<StorageMetrics>,
    /// Epoch counter incremented every time the mmap is remapped.
    ///
    /// # Overflow Safety
    ///
    /// Uses wrapping arithmetic (guaranteed by `fetch_add`). Even at 1 billion
    /// remaps/second, overflow would take ~584 years. The worst-case scenario
    /// on wrap is a false-positive panic in `VectorSliceGuard::as_slice()`,
    /// which is acceptable given the astronomical time required.
    remap_epoch: AtomicU64,
    /// Controls WAL write and sync behavior for vector storage.
    ///
    /// Issue #423 Component 4: `DurabilityMode::None` skips WAL writes
    /// entirely for bulk import scenarios where data can be re-derived.
    /// Default is `Fsync` (unchanged from pre-#423 behavior).
    durability: DurabilityMode,
    /// The ids the saved index may hold on another vector than the stored
    /// one, each once: those the log this open replayed names, or every id
    /// stored when a comparison of all was asked for
    /// ([`IndexRecheck`]). `Collection::open` takes them
    /// ([`MmapStorage::take_unverified_ids`]).
    unverified_ids: Vec<u64>,
    /// Asked before the log is emptied, and by every save of the index.
    recheck: Arc<IndexRecheck>,
    /// Who reads the vector log (`storage::log_readers`): compaction consults
    /// the minimum watermark before reclaiming the log, so a registered
    /// consumer never loses a position it still needs (Requirement 6.3). With
    /// none, truncation is unchanged from before this seam existed.
    readers: Arc<super::log_readers::LogReaders>,
    /// The ids its writes changed, by revision ([`MmapStorage::changes`]).
    changes: super::ChangeLog,
}

// The id index is shared through `Arc` so a graph write can read this
// store's ids without its guard (`held_ids`). `Arc` hides the index's
// `parking_lot` locks from the auto trait, but nothing about unwinding
// changed: those locks never poison, and a panic mid-write leaves the index
// exactly as it left the owned index before. So the store stays
// `UnwindSafe`, as it was.
impl std::panic::UnwindSafe for MmapStorage {}

/// Which ids a vector store holds, read without the store's guard
/// ([`MmapStorage::held_ids`]): what a graph's write reads of the store it
/// does not write, under node locks that keep its answer true
/// (`collection/core/size.rs`).
#[derive(Clone)]
pub(crate) struct HeldVectorIds(Arc<ShardedIndex>);

impl HeldVectorIds {
    /// Whether the store holds a vector under `id`.
    pub(crate) fn contains(&self, id: u64) -> bool {
        self.0.contains_key(id)
    }
}

/// The vector log, in the storage's directory.
const LOG_FILE: &str = "vectors.wal";
/// The id → offset index beside it.
const INDEX_FILE: &str = "vectors.idx";

impl MmapStorage {
    /// P2: Increased from 64KB to 16MB for better initial capacity.
    pub(super) const INITIAL_SIZE: u64 = 16 * 1024 * 1024;

    /// P2: Increased from 1MB to 64MB minimum growth.
    pub(super) const MIN_GROWTH: u64 = 64 * 1024 * 1024;

    /// P2: Growth factor for exponential pre-allocation.
    pub(super) const GROWTH_FACTOR: u64 = 2;

    /// Creates a new `MmapStorage` or opens an existing one.
    ///
    /// Uses the default durability mode (`Fsync`).
    ///
    /// # Arguments
    ///
    /// * `path` - Directory to store data
    /// * `dimension` - Vector dimension
    ///
    /// # Errors
    ///
    /// Returns an error if file operations fail.
    pub fn new<P: AsRef<Path>>(path: P, dimension: usize) -> io::Result<Self> {
        Self::new_with_durability(path, dimension, DurabilityMode::default())
    }

    /// Creates a new `MmapStorage` with the specified durability mode.
    ///
    /// See [`DurabilityMode`] for available modes and their trade-offs.
    ///
    /// Issue #423 Component 4: `DurabilityMode::None` skips WAL writes
    /// entirely for bulk import scenarios. Data is written directly to
    /// the mmap file and is readable immediately, but not recoverable
    /// from WAL after a crash.
    ///
    /// # Arguments
    ///
    /// * `path` - Directory to store data
    /// * `dimension` - Vector dimension
    /// * `durability` - WAL write/sync behavior
    ///
    /// # Errors
    ///
    /// Returns an error if file operations fail.
    pub fn new_with_durability<P: AsRef<Path>>(
        path: P,
        dimension: usize,
        durability: DurabilityMode,
    ) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        std::fs::create_dir_all(&path)?;

        let (data_file, mmap) = Self::open_data_file(&path)?;

        let index_path = path.join(INDEX_FILE);
        let data_len = data_file.metadata()?.len();
        let (index, next_offset) = Self::load_index(&index_path, dimension, data_len)?;

        let recheck = Arc::new(IndexRecheck::of(&path)?);
        let (mmap, next_offset, unverified_ids) = Self::replay_wal(
            mmap,
            next_offset,
            &path,
            &index,
            dimension,
            &data_file,
            &recheck,
        )?;
        // After the replay, which empties the log of what it read.
        let wal = AppendLog::open(&path.join(LOG_FILE), VECTOR_LOG)?;

        Ok(Self {
            path,
            dimension,
            index: Arc::new(index),
            readers: wal.readers(),
            wal: RwLock::new(wal),
            data_file,
            mmap: RwLock::new(mmap),
            next_offset: AtomicUsize::new(next_offset),
            metrics: Arc::new(StorageMetrics::new()),
            remap_epoch: AtomicU64::new(0),
            durability,
            unverified_ids,
            recheck,
            changes: super::ChangeLog::default(),
        })
    }

    /// Which ids its writes changed, by revision: every store and delete
    /// records the ids it wrote — a refused one wrote none — under the store's
    /// write guard, so two holds of the read guard reading the same revision
    /// read the same vectors, and a later one can ask which ids changed in
    /// between. What a ranked walk reads between its holds
    /// (`collection/search/ranked.rs`).
    #[must_use]
    pub(crate) fn changes(&self) -> &super::ChangeLog {
        &self.changes
    }

    /// Takes the ids the open compares with the saved index (see the
    /// `unverified_ids` field): none are left for a second call.
    pub(crate) fn take_unverified_ids(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.unverified_ids)
    }

    /// Withdraws the request the replay of the log made
    /// ([`Self::take_unverified_ids`]): the index saved holds what is stored.
    ///
    /// # Errors
    ///
    /// The I/O error that kept the request.
    pub(crate) fn index_verified(&self) -> io::Result<()> {
        self.recheck.answered(&self.recheck.last())
    }

    /// The request to compare every row with the saved index at the next
    /// open.
    pub(crate) fn recheck(&self) -> &Arc<IndexRecheck> {
        &self.recheck
    }

    /// Registers a replication consumer, returning an opaque handle used to
    /// advance its low-watermark.
    ///
    /// While registered, the consumer holds retention over the WAL: compaction
    /// will not reclaim any position at or beyond `min` over all registered
    /// watermarks (Requirement 6.3). A freshly registered consumer starts at
    /// [`WalPosition::START`](super::wal_cursor::WalPosition::START).
    pub fn register_consumer(&self) -> super::wal_cursor::WalConsumerId {
        self.watermarks().register()
    }

    /// Drops a previously registered consumer, releasing any retention it held.
    pub fn deregister_consumer(&self, consumer: super::wal_cursor::WalConsumerId) {
        self.watermarks().deregister(consumer);
    }

    /// Advances a consumer's low-watermark to `up_to` — the oldest position it
    /// still needs. Advancement is monotonic; an unknown consumer or a
    /// backwards move is ignored.
    pub fn advance_low_watermark(
        &self,
        consumer: super::wal_cursor::WalConsumerId,
        up_to: super::wal_cursor::WalPosition,
    ) {
        self.watermarks().advance(consumer, up_to);
    }

    /// Returns the current durability mode.
    #[must_use]
    pub fn durability(&self) -> DurabilityMode {
        self.durability
    }

    /// Sets the durability mode at runtime.
    pub fn set_durability_mode(&mut self, mode: DurabilityMode) {
        self.durability = mode;
    }

    /// Returns a reference to the storage metrics.
    #[must_use]
    pub fn metrics(&self) -> &StorageMetrics {
        &self.metrics
    }

    // -------------------------------------------------------------------------
    // Field accessors for sibling modules (`mmap_capacity`).
    //
    // Descendant modules (`mmap::vector_io`, `mmap::wal_replay`) and this module
    // read the fields directly; these getters exist so the fields can stay
    // private while `mmap_capacity` still borrows them (interior mutability via
    // the returned reference preserves the original locking semantics).
    // -------------------------------------------------------------------------

    /// Storage directory path.
    #[inline]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Configured vector dimension.
    #[inline]
    pub(super) fn dimension(&self) -> usize {
        self.dimension
    }

    /// Sharded ID -> offset index (interior-mutable).
    #[inline]
    pub(super) fn index(&self) -> &ShardedIndex {
        &self.index
    }

    /// Which ids this store holds, readable without its guard: the index it
    /// keeps them in, shared (its shards lock themselves).
    pub(crate) fn held_ids(&self) -> HeldVectorIds {
        HeldVectorIds(Arc::clone(&self.index))
    }

    /// Write-Ahead Log writer lock.
    #[inline]
    pub(super) fn wal(&self) -> &RwLock<AppendLog> {
        &self.wal
    }

    /// Memory-mapped data file lock.
    #[inline]
    pub(super) fn mmap(&self) -> &RwLock<MmapMut> {
        &self.mmap
    }

    /// Next-available data-file offset counter.
    #[inline]
    pub(super) fn next_offset(&self) -> &AtomicUsize {
        &self.next_offset
    }

    /// Remap epoch counter, bumped on every mmap remap.
    #[inline]
    pub(super) fn remap_epoch(&self) -> &AtomicU64 {
        &self.remap_epoch
    }

    /// Replication-consumer low-watermark registry.
    #[inline]
    pub(super) fn watermarks(&self) -> &super::wal_cursor::WalWatermarkRegistry {
        self.readers.consumers()
    }

    /// Opens or creates the data file of `dir`, ensuring it has at least
    /// `INITIAL_SIZE` bytes, once an interrupted compaction is recovered, and
    /// maps it.
    fn open_data_file(dir: &Path) -> io::Result<(File, MmapMut)> {
        let data_path = dir.join("vectors.dat");
        compaction::recover_compaction_artifacts(&data_path)?;
        let data_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data_path)?;

        let file_len = data_file.metadata()?.len();
        if file_len == 0 {
            data_file.set_len(Self::INITIAL_SIZE)?;
        }
        let mmap = Self::create_initial_mmap(&data_file)?;
        Ok((data_file, mmap))
    }

    /// Creates the initial memory map for the data file.
    fn create_initial_mmap(data_file: &File) -> io::Result<MmapMut> {
        // SAFETY: data_file is a valid, open file with set_len() called to ensure
        // the mapping range is fully allocated.
        // - Condition 1: File was opened with read+write permissions.
        // - Condition 2: set_len() was called to ensure the file has INITIAL_SIZE bytes.
        // - Condition 3: MmapMut requires readable and writable file, guaranteed by OpenOptions.
        // SAFETY: Memory mapping requires unsafe due to potential for undefined behavior if file is truncated externally.
        let mmap = unsafe { MmapMut::map_mut(data_file) }?;
        Self::advise_random(&mmap);
        Ok(mmap)
    }

    /// Tells the kernel this mapping is accessed randomly (per-offset vector
    /// reads), so readahead does not evict hot pages fetching neighbors we
    /// never touch. Best-effort: an unsupported platform just keeps the
    /// default readahead behavior.
    fn advise_random(mmap: &MmapMut) {
        #[cfg(unix)]
        if let Err(e) = mmap.advise(memmap2::Advice::Random) {
            tracing::debug!("madvise(MADV_RANDOM) failed: {e}");
        }
        #[cfg(not(unix))]
        let _ = mmap;
    }

    /// Loads the sharded index from disk, returning the index and the next write offset.
    ///
    /// Validates every persisted offset against the backing file size (#898):
    /// a corrupt index entry whose `offset + vector_size` overflows or exceeds
    /// `data_len` would otherwise yield out-of-bounds reads or an inflated
    /// `next_offset`. Such an index is rejected as corrupt. A 0-byte file is
    /// the one exception: it is the footprint of a torn legacy in-place
    /// rewrite, carries no information, and is treated as absent.
    fn load_index(
        index_path: &Path,
        dimension: usize,
        data_len: u64,
    ) -> io::Result<(ShardedIndex, usize)> {
        if !super::presence::is_there(index_path)? {
            return Ok((ShardedIndex::new(), 0));
        }

        let bytes = std::fs::read(index_path)?;
        if bytes.is_empty() {
            // A valid postcard-encoded index is never 0 bytes (even an empty
            // map serializes to one length byte). A 0-byte vectors.idx is the
            // footprint of a torn in-place rewrite by pre-atomic-persist
            // versions and carries no information: treat it as absent so WAL
            // replay can rebuild, instead of failing open() forever. A
            // non-empty corrupt file still fails loudly below — it may
            // witness real corruption that must not be silently discarded.
            tracing::warn!("vectors.idx is 0 bytes (torn legacy rewrite); rebuilding from WAL");
            return Ok((ShardedIndex::new(), 0));
        }
        let flat_index: FxHashMap<u64, usize> = postcard::from_bytes(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let max_end = Self::end_of_vectors(&flat_index, dimension, data_len)?;
        Ok((ShardedIndex::from_hashmap(flat_index), max_end))
    }

    /// Where the last vector `flat_index` places ends, each one inside the
    /// data file.
    fn end_of_vectors(
        flat_index: &FxHashMap<u64, usize>,
        dimension: usize,
        data_len: u64,
    ) -> io::Result<usize> {
        let refused = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why);
        let vector_size = dimension * std::mem::size_of::<f32>();
        let mut max_end = 0usize;
        for &offset in flat_index.values() {
            let end = offset
                .checked_add(vector_size)
                .ok_or_else(|| refused("index offset arithmetic overflow"))?;
            let end_u64 = u64::try_from(end)
                .map_err(|_| refused("index offset exceeds addressable range"))?;
            if end_u64 > data_len {
                return Err(refused("index offset exceeds data file size"));
            }
            max_end = max_end.max(end);
        }
        Ok(max_end)
    }

    /// Replays the WAL to recover writes since the last flush.
    ///
    /// Crash-safe ordering (#898): apply WAL entries → flush the recovered mmap
    /// → persist `vectors.idx` → only then truncate the WAL. Truncating before
    /// the mmap and index are durable would lose the replayed writes on a crash
    /// in that window. A WAL with no replayable entry has no such window and is
    /// emptied by the replay itself.
    ///
    /// Returns the ids to compare with the saved HNSW index, each once: those
    /// the log names, or every id stored when a comparison of all was asked
    /// for, or when parts of the log cannot be read. Before the log is
    /// emptied, a comparison of all is asked for: this process may stop
    /// before it made its own.
    ///
    /// Retention (Requirement 6.3) is intentionally *not* consulted here: this
    /// runs during `open` before any [`WalWatermarkRegistry`](super::wal_cursor::WalWatermarkRegistry)
    /// consumer can register, so the retained set is always empty and the
    /// reclaim matches the pre-cursor baseline. Runtime reclaim (compaction)
    /// gates on the registry instead.
    fn replay_wal(
        mut mmap: MmapMut,
        mut next_offset: usize,
        dir: &Path,
        index: &ShardedIndex,
        dimension: usize,
        data_file: &File,
        recheck: &IndexRecheck,
    ) -> io::Result<(MmapMut, usize, Vec<u64>)> {
        let wal_path = &dir.join(LOG_FILE);
        let mut touched_ids = Vec::new();
        let replayed = wal_replay::replay_wal_to_index(
            wal_path,
            index,
            dimension,
            &mut mmap,
            data_file,
            &mut next_offset,
            &mut touched_ids,
        )?;
        let compare_all = recheck.is_asked() || !replayed.unreadable.is_empty();
        if replayed.read_something() {
            mmap.flush()?;
            Self::empty_replayed_log(dir, data_file, index, &replayed, recheck)?;
        }
        if compare_all {
            touched_ids.extend(index.keys());
        }
        touched_ids.sort_unstable();
        touched_ids.dedup();
        Ok((mmap, next_offset, touched_ids))
    }

    /// Empties the log of `dir` once what was `replayed` of it is durable
    /// without it. The recovered vector bytes are, their mapping flushed.
    fn empty_replayed_log(
        dir: &Path,
        data_file: &File,
        index: &ShardedIndex,
        replayed: &wal_replay::Replayed,
        recheck: &IndexRecheck,
    ) -> io::Result<()> {
        let wal_path = &dir.join(LOG_FILE);
        // The growth of the file during the replay (`ReplayTarget`'s
        // `ensure_capacity`, a `set_len`), which flushing the mapping does not
        // make durable everywhere: `vectors.idx`, written next, would point
        // past the end of a file back at its former length, and the next open
        // refuses that, with the log gone.
        data_file.sync_all()?;
        Self::persist_index_file(&dir.join(INDEX_FILE), index)?;
        // The log holds the only copy of what the replay could not read.
        wal_replay::keep_unreadable(wal_path, &replayed.unreadable)?;
        // The HNSW index saved does not follow yet the writes the log names.
        let _until_the_open_saved_it = recheck.ask()?;
        wal_replay::truncate_wal(wal_path)
    }

    /// Serializes the sharded index to `index_path`, atomically.
    ///
    /// Shared by [`Self::flush_index`] and WAL replay recovery: neither an
    /// interrupted persist nor a second one beside it leaves a torn
    /// `vectors.idx` behind.
    fn persist_index_file(index_path: &Path, index: &ShardedIndex) -> io::Result<()> {
        compaction::replace_flat_index(index_path, &index.to_hashmap())
    }

    // ensure_capacity, reserve_capacity, compact, fragmentation_ratio are in mmap_capacity.rs

    /// Retrieves a vector by ID without copying (zero-copy).
    ///
    /// Returns a guard providing direct mmap access. Faster than `retrieve()`
    /// as it eliminates heap allocation and memcpy. Guard must be dropped to release lock.
    ///
    /// # Errors
    ///
    /// Returns an error if the stored offset is out of bounds.
    ///
    /// # Panics
    ///
    /// Panics if the stored offset is not f32-aligned (must be multiple of 4).
    /// This should never happen with properly stored data.
    pub fn retrieve_ref(&self, id: u64) -> io::Result<Option<VectorSliceGuard<'_>>> {
        // EPIC-033/US-004: Use sharded index for reduced contention
        let Some(offset) = self.index.get(id) else {
            return Ok(None);
        };

        // Now acquire mmap read lock and validate bounds
        let mmap = self.mmap.read();
        let vector_size = self.dimension * std::mem::size_of::<f32>();

        Self::validate_offset(offset, vector_size, mmap.len())?;

        #[allow(clippy::cast_ptr_alignment)]
        // SAFETY: We validated bounds/alignment above and keep the mmap read lock
        // in `VectorSliceGuard`, so `ptr` stays valid for the guard lifetime.
        // - Condition 1: `end <= mmap.len()` guarantees the addressed range exists.
        // - Condition 2: `offset` is aligned to `align_of::<f32>()`.
        // - Condition 3: `mmap` read lock pins the mapping while guard is alive.
        // SAFETY: Zero-copy read path needs raw pointer conversion to `[f32]`.
        let ptr = unsafe { mmap.as_ptr().add(offset).cast::<f32>() };

        let epoch_at_creation = self.remap_epoch.load(Ordering::Acquire);
        Ok(Some(VectorSliceGuard {
            _guard: mmap,
            ptr,
            len: self.dimension,
            epoch_ptr: &self.remap_epoch,
            epoch_at_creation,
        }))
    }

    /// Validates that `offset` is within bounds and f32-aligned.
    ///
    /// Returns an error if the offset overflows, is out of bounds, or
    /// is not aligned to `align_of::<f32>()`.
    fn validate_offset(offset: usize, vector_size: usize, mmap_len: usize) -> io::Result<()> {
        let end = offset.checked_add(vector_size).ok_or_else(|| {
            global_guardrails_metrics().record_invalid_offset_read_error();
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Offset arithmetic overflow while reading vector",
            )
        })?;

        if end > mmap_len {
            global_guardrails_metrics().record_invalid_offset_read_error();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Offset out of bounds",
            ));
        }

        // EPIC-032/US-001: Verify alignment before pointer cast
        if !offset.is_multiple_of(std::mem::align_of::<f32>()) {
            global_guardrails_metrics().record_invalid_offset_read_error();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "EPIC-032/US-001: offset {offset} is not f32-aligned (must be multiple of {})",
                    std::mem::align_of::<f32>()
                ),
            ));
        }

        Ok(())
    }

    /// Persists the `vectors.idx` index file to disk with fsync.
    ///
    /// Issue #423: Extracted from the former `flush()` to allow callers to
    /// control when the (expensive) index serialization happens. The WAL
    /// provides crash recovery even if this file is stale, so it can be
    /// deferred to compaction or explicit shutdown.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization or I/O fails.
    pub fn flush_index(&self) -> io::Result<()> {
        // EPIC-033/US-004: Convert ShardedIndex to flat HashMap for serialization
        // EPIC-069/US-001: fsync index file for crash recovery on Windows
        let index_path = self.path.join(INDEX_FILE);
        self.wal.write().keep();
        Self::persist_index_file(&index_path, &self.index)
    }

    /// Full durability flush: WAL + mmap + `vectors.idx`.
    ///
    /// Equivalent to the pre-#423 `flush()` behavior. Use this on shutdown
    /// or before compaction to ensure the index file is up-to-date, avoiding
    /// a full WAL replay on the next startup.
    ///
    /// # Errors
    ///
    /// Returns an error if any I/O operation fails.
    pub fn flush_full(&mut self) -> io::Result<()> {
        self.flush()?;
        // fsync the data file BEFORE persisting the index (mirrors the replay
        // growth path in `replay_wal`). `flush()` msyncs the mmap and fsyncs the
        // WAL, but neither guarantees a live `set_len` growth (from
        // `ensure_capacity`) has its inode size journaled. `flush_index()` then
        // persists `vectors.idx` with offsets that reference the grown region.
        // On a filesystem where the size update is not durable, a crash could
        // leave the data file at its pre-growth length while the persisted index
        // points past EOF -> next open, `load_index` rejects it ("index offset
        // exceeds data file size") and open fails before `replay_wal` can rebuild
        // from the (still-intact) WAL. Syncing the size here keeps the data file
        // and the index we persist next mutually consistent.
        self.data_file.sync_all()?;
        self.flush_index()
    }

    /// Attempts a best-effort durability sync during shutdown.
    ///
    /// This method never returns an error and never blocks on lock contention:
    /// if the WAL/mmap lock cannot be acquired immediately, the flush step is
    /// skipped and shutdown continues.
    ///
    /// Use explicit [`VectorStorage::flush`]
    /// to obtain a deterministic durability barrier.
    pub(crate) fn flush_on_shutdown_best_effort(&self) {
        // 1. Flush WAL first (operation log)
        self.try_flush_wal();

        // 2. Flush mmap to persist vector bytes
        self.try_flush_mmap();
    }

    /// Best-effort WAL flush: skips if lock is contended, and once the file is
    /// another store's (`AppendLog`).
    fn try_flush_wal(&self) {
        if let Some(mut wal) = self.wal.try_write() {
            let life = wal.life();
            let Some(_alive) = life.enter_to_close() else {
                return;
            };
            if let Err(e) = wal.barrier(Barrier::Synced) {
                error!(?e, "Failed to sync WAL in MmapStorage shutdown path");
            }
        }
    }

    /// Best-effort mmap flush: skips if lock is contended.
    fn try_flush_mmap(&self) {
        if let Some(mmap) = self.mmap.try_write() {
            if let Err(e) = mmap.flush() {
                error!(?e, "Failed to flush mmap in MmapStorage shutdown path");
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Drop implementation – best-effort sync on graceful shutdown.
//
// Important: `drop` is not a transactional durability boundary.
// Call `flush()` explicitly when the caller requires deterministic durability.
// -----------------------------------------------------------------------------
impl Drop for MmapStorage {
    fn drop(&mut self) {
        self.flush_on_shutdown_best_effort();
    }
}
