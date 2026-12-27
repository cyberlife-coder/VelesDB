//! Sparse index persistence: WAL, compaction, and mmap-based loading.
//!
//! All types and functions in this module are gated behind `#[cfg(feature = "persistence")]`.
//!
//! ## On-disk layout
//!
//! ```text
//! <collection_dir>/
//!   sparse.snapshot   # Durable manifest selecting one complete slot
//!   sparse.wal        # Generation-tagged write-ahead log
//!   sparse.{idx,terms,meta}        # Snapshot slot 0 / legacy layout
//!   .sparse.next.{idx,terms,meta}  # Hidden snapshot slot 1
//! ```
//!
//! Databases without `sparse.snapshot` keep loading directly from the legacy
//! slot-0 files, so the format upgrade requires no migration.

use std::io::{BufWriter, Write};
use std::path::Path;

#[cfg(test)]
use std::cell::Cell;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::inverted_index::{FrozenSegment, SparseInvertedIndex};
use super::load_fault::LoadFault;
use super::persistence_generation::{
    active_snapshot, prepare_snapshot, publish_snapshot, SnapshotPaths, WalBase,
};
use super::persistence_wal::{
    appender_in, holds_an_entry, read_le_f32, read_le_u64, read_wal_generation, sync_wal,
    wal_header, wal_replay_for_generation,
};
use super::types::PostingEntry;
use crate::error::{Error, Result};
use crate::index::wal_appender::WalTail;
use crate::storage::atomic_write::{atomic_write, atomic_write_with, sync_parent_directory};
use crate::storage::presence::{is_entry, is_there};

// Re-export WAL operations for backward compatibility.
pub(crate) use super::persistence_wal::BatchAppends;
pub use super::persistence_wal::{
    wal_append_delete, wal_append_delete_batch, wal_append_upsert, wal_append_upsert_batch,
    wal_replay,
};

// WAL constants are in persistence_wal.rs

/// Number of replayed WAL entries that triggers automatic compaction on load.
const COMPACTION_REPLAY_THRESHOLD: u64 = 10_000;

// ---------------------------------------------------------------------------
// On-disk structures
// ---------------------------------------------------------------------------

/// Metadata header for the compacted sparse index.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SparseMeta {
    pub(super) version: u32,
    /// Documents in the snapshot when it was written. Informational: a load
    /// counts the documents the postings name (`FrozenSegment::new`).
    pub(super) doc_count: u64,
    pub(super) term_count: u32,
}

/// Term dictionary entry mapping `term_id` to its posting range in `sparse.idx`.
#[derive(Debug, Serialize, Deserialize)]
struct TermEntry {
    term_id: u32,
    offset: u64,
    len: u32,
    max_weight: f32,
}

// ---------------------------------------------------------------------------
// WAL operations
// ---------------------------------------------------------------------------

// WAL operations (wal_append_upsert, wal_append_delete, wal_replay) are in persistence_wal.rs

/// Size of a single `PostingEntry` on disk (`u64` `doc_id` + `f32` weight, no padding).
const POSTING_DISK_SIZE: usize = 12; // 8 + 4, packed

const _: () = assert!(
    std::mem::size_of::<u64>() + std::mem::size_of::<f32>() == POSTING_DISK_SIZE,
    "POSTING_DISK_SIZE must match u64 + f32 packed size"
);

// ---------------------------------------------------------------------------
// Named sparse index helpers
// ---------------------------------------------------------------------------

/// Returns the file prefix for a named sparse index.
///
/// - Empty name `""` -> `"sparse"` (backward compat with unprefixed files)
/// - Named `"title"` -> `"sparse-title"`
///
/// The `sparse-` glue is *not* the traversal guard — it only happens to keep a
/// hostile name's first component inside `dir`. The guard is
/// [`crate::validation::validate_sparse_index_name`], applied at the ingest
/// boundary (`validate_vector_upsert_batch`, so no invalid name can sit in the
/// `sparse_indexes` map these prefixes are derived from) and re-applied in the
/// `pub` entry points below. Keep it in place before trusting this join.
fn sparse_file_prefix(name: &str) -> String {
    if name.is_empty() {
        return "sparse".to_string();
    }
    // Belt-and-braces sanitization at the join itself: the Result-returning
    // entry points reject invalid names through `validate_sparse_index_name`,
    // but `needs_compaction` and `wal_path_for_name` are infallible, so any
    // character outside the validated charset is replaced rather than let a
    // separator or traversal component reach the filesystem.
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("sparse-{safe}")
}

/// Returns `true` when `name`'s index has changes its snapshot lacks.
///
/// Every mutation WAL-appends before applying and compaction truncates the
/// WAL only after publishing a snapshot, so an EMPTY WAL alongside a
/// published snapshot manifest proves index == snapshot. A missing manifest
/// (never compacted) always compacts, and so does a file that cannot be
/// looked at: the compaction returns what is wrong with it.
#[must_use]
pub fn needs_compaction(dir: &Path, name: &str) -> bool {
    let prefix = sparse_file_prefix(name);
    holds_an_entry(&dir.join(format!("{prefix}.wal")))
        || !matches!(is_there(&dir.join(format!("{prefix}.snapshot"))), Ok(true))
}

/// Compacts a named sparse index to disk using name-prefixed files.
///
/// Default name `""` uses unprefixed `sparse.*` files for backward compat.
///
/// # Errors
///
/// Returns an error if disk writes fail.
pub fn compact_named(dir: &Path, name: &str, index: &SparseInvertedIndex) -> Result<()> {
    compact_named_in(&mut appender_in(dir).lock(), dir, name, index)
}

/// [`compact_named`] under the append lock the caller holds: a collection's,
/// for the WALs of its sparse indexes.
///
/// # Errors
///
/// As [`compact_named`].
pub(crate) fn compact_named_in(
    tail: &mut WalTail<'_>,
    dir: &Path,
    name: &str,
    index: &SparseInvertedIndex,
) -> Result<()> {
    crate::validation::validate_sparse_index_name(name)?;
    let prefix = sparse_file_prefix(name);
    compact_with_prefix(tail, dir, &prefix, index)
}

/// Loads a named sparse index from disk using name-prefixed files.
///
/// # Errors
///
/// Returns an error if files exist but are corrupt.
pub fn load_named_from_disk(dir: &Path, name: &str) -> Result<Option<SparseInvertedIndex>> {
    crate::validation::validate_sparse_index_name(name)?;
    Ok(load_for_open(&mut appender_in(dir).lock(), dir, name)?)
}

/// Loads the index `name` of the collection directory `dir` for an open,
/// which decides by the fault what becomes of an index that does not load
/// (`load_fault`). `tail` is the append lock of the index's WAL, held.
///
/// # Errors
///
/// The [`LoadFault`] of the load.
pub(crate) fn load_for_open(
    tail: &mut WalTail<'_>,
    dir: &Path,
    name: &str,
) -> std::result::Result<Option<SparseInvertedIndex>, LoadFault> {
    load_from_disk_with_prefix(tail, dir, &sparse_file_prefix(name))
}

/// Every file an index of `prefix` can have in `dir`, in the order a move
/// aside takes them: the manifest first, so that an index whose move was
/// interrupted is not one a load would start to read.
fn index_files(dir: &Path, prefix: &str) -> Vec<std::path::PathBuf> {
    [
        format!("{prefix}.snapshot"),
        format!("{prefix}.meta"),
        format!("{prefix}.terms"),
        format!("{prefix}.idx"),
        format!(".{prefix}.next.meta"),
        format!(".{prefix}.next.terms"),
        format!(".{prefix}.next.idx"),
        format!("{prefix}.wal"),
    ]
    .iter()
    .map(|file| dir.join(file))
    .collect()
}

/// Whether `file` is the name of a file [`index_files`] lists for some
/// index, or of a move's marker ([`move_marker`]).
pub(crate) fn is_index_file(file: &str) -> bool {
    let of_an_index = |prefix: &str| prefix == "sparse" || prefix.starts_with("sparse-");
    if let Some(next) = file.strip_prefix('.') {
        return next.rsplit_once(".next.").is_some_and(|(prefix, kind)| {
            of_an_index(prefix) && matches!(kind, "meta" | "terms" | "idx")
        });
    }
    file.rsplit_once('.').is_some_and(|(prefix, kind)| {
        let known = ["snapshot", "meta", "terms", "idx", "wal", "moving-aside"];
        of_an_index(prefix) && known.contains(&kind)
    })
}

fn move_marker(dir: &Path, prefix: &str) -> std::path::PathBuf {
    dir.join(format!("{prefix}.moving-aside"))
}

/// Moves every file of the index `name` aside, each to
/// `<file name>.unreadable-<millis>` beside it, and returns the new paths:
/// what an open does with an index it cannot decode, before any index of
/// that name can be created over its files. The files share one time, that
/// of the move.
///
/// A move is marked: `{prefix}.moving-aside`, holding the time, is written
/// and made durable before the first file is renamed, and removed after
/// the last. A move that does not get to its end — a rename failed, the
/// process stopped — leaves the marker, and the marker alone is what tells
/// the next open to finish it ([`finish_interrupted_move`]). Nothing is
/// inferred from the quarantine names in the directory: they are never
/// removed, and say nothing of the files that are there now.
///
/// The order is [`index_files`]'s. A failed directory sync after a rename
/// is logged and the move kept (`storage::quarantine::move_aside_at`).
///
/// # Errors
///
/// Returns the I/O error of the marker's write, of the first file that
/// could not be moved — the files before it are moved, the others are
/// where they were, the marker is left — or of the marker's removal.
pub(crate) fn move_index_aside(dir: &Path, name: &str) -> std::io::Result<Vec<std::path::PathBuf>> {
    let prefix = sparse_file_prefix(name);
    let millis = crate::storage::quarantine::unix_millis();
    let marker = move_marker(dir, &prefix);
    atomic_write(&marker, millis.to_string().as_bytes())?;
    move_marked_index_aside(dir, &prefix, &marker, millis)
}

/// Finishes the move aside of the index `name` that an earlier open began
/// and did not finish, under the time that move began at; `None` when no
/// move of the index is marked.
///
/// A marker without a time that can be read — its write is atomic, so
/// only damage leaves one — still says a move began: it is finished under
/// the current time. A marker alone, behind a move whose every file went,
/// is removed.
///
/// An open calls this before it loads the index and fails if it fails: a
/// marker left in place would have a later open move aside whatever index
/// of that name was written in between.
///
/// # Errors
///
/// As [`move_index_aside`], and the I/O error of the marker's read.
pub(crate) fn finish_interrupted_move(
    dir: &Path,
    name: &str,
) -> std::io::Result<Option<Vec<std::path::PathBuf>>> {
    let prefix = sparse_file_prefix(name);
    let marker = move_marker(dir, &prefix);
    let begun = match std::fs::read_to_string(&marker) {
        Ok(time) => time
            .trim()
            .parse()
            .unwrap_or_else(|_| crate::storage::quarantine::unix_millis()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    move_marked_index_aside(dir, &prefix, &marker, begun).map(Some)
}

/// Moves the files of the index of `prefix` that are there aside under
/// `millis`, then removes `marker` and makes the removal durable.
fn move_marked_index_aside(
    dir: &Path,
    prefix: &str,
    marker: &Path,
    millis: u128,
) -> std::io::Result<Vec<std::path::PathBuf>> {
    let mut moved = Vec::new();
    for file in index_files(dir, prefix) {
        // One that cannot be looked at is left with its marker: the next
        // open moves it.
        if !is_entry(&file)? {
            continue;
        }
        #[cfg(test)]
        super::load_hooks::moving(&file)?;
        moved.push(crate::storage::quarantine::move_aside_at(&file, millis)?);
    }
    std::fs::remove_file(marker)?;
    sync_parent_directory(marker)?;
    Ok(moved)
}

/// Returns the WAL path for a named sparse index.
#[must_use]
pub fn wal_path_for_name(dir: &Path, name: &str) -> std::path::PathBuf {
    let prefix = sparse_file_prefix(name);
    dir.join(format!("{prefix}.wal"))
}

// ---------------------------------------------------------------------------
// Compaction
// ---------------------------------------------------------------------------

/// Compacts the in-memory index to disk using the default (unprefixed) file names.
///
/// Delegates to `compact_with_prefix` with prefix `"sparse"`.
///
/// # Errors
///
/// Returns an error if disk writes fail or if an internal index invariant is violated.
pub fn compact(dir: &Path, index: &SparseInvertedIndex) -> Result<()> {
    compact_with_prefix(&mut appender_in(dir).lock(), dir, "sparse", index)
}

/// Compacts the in-memory index to disk using the given file prefix, under
/// the append lock the caller holds throughout: the three steps of
/// [`capture_named`], [`write_captured`] and [`keep_wal_after`] in one go.
///
/// # Errors
///
/// Returns an error if disk writes fail or if the index's internal posting map is
/// inconsistent (a term ID present in the sorted key list is absent from the map).
fn compact_with_prefix(
    tail: &mut WalTail<'_>,
    dir: &Path,
    prefix: &str,
    index: &SparseInvertedIndex,
) -> Result<()> {
    let captured = capture_with_prefix(tail, dir, prefix, index)?;
    let generation = write_captured(dir, &captured)?;
    keep_wal_after(tail, dir, &captured, generation)
}

/// A copy of a sparse index taken for its snapshot, and the point of its
/// WAL the copy holds the entries up to ([`capture_named`]).
pub(crate) struct CapturedSnapshot {
    prefix: String,
    merged: FxHashMap<u32, (Vec<PostingEntry>, f32)>,
    doc_count: u64,
    base: WalBase,
}

/// Copies the index `name` for its snapshot, with the point of its WAL the
/// copy holds the entries up to: the generation of the WAL's header and the
/// length of its acknowledged entries, read under `tail`. The caller holds
/// whatever keeps the index and its WAL from changing meanwhile — a
/// collection, `sparse_indexes` exclusively and the append lock — and may
/// release it before [`write_captured`]: what is appended since is kept by
/// [`keep_wal_after`].
///
/// # Errors
///
/// Returns an error for an invalid `name`, or if the WAL's header or
/// length cannot be read.
pub(crate) fn capture_named(
    tail: &mut WalTail<'_>,
    dir: &Path,
    name: &str,
    index: &SparseInvertedIndex,
) -> Result<CapturedSnapshot> {
    crate::validation::validate_sparse_index_name(name)?;
    capture_with_prefix(tail, dir, &sparse_file_prefix(name), index)
}

fn capture_with_prefix(
    tail: &mut WalTail<'_>,
    dir: &Path,
    prefix: &str,
    index: &SparseInvertedIndex,
) -> Result<CapturedSnapshot> {
    let wal = dir.join(format!("{prefix}.wal"));
    let base = WalBase {
        generation: read_wal_generation(&wal)?,
        offset: tail.acknowledged_len(&wal, "sparse WAL")?,
    };
    Ok(CapturedSnapshot {
        prefix: prefix.to_owned(),
        merged: index.get_merged_postings_for_compaction(),
        doc_count: index.doc_count(),
        base,
    })
}

/// Writes `captured` to the inactive snapshot slot and publishes it through
/// `{prefix}.snapshot`, the WAL's entries up to its base made durable
/// first; returns the generation it published. Needs no lock: the
/// manifest records the base, so an open until [`keep_wal_after`] replays
/// the WAL from there.
///
/// # Errors
///
/// Returns an error if disk writes fail or the copy is inconsistent.
pub(crate) fn write_captured(dir: &Path, captured: &CapturedSnapshot) -> Result<u64> {
    let prefix = &captured.prefix;
    sync_wal(&dir.join(format!("{prefix}.wal")))?;
    let pending = prepare_snapshot(dir, prefix, captured.base)?;
    write_snapshot_slot(&pending.paths, &captured.merged, captured.doc_count)?;
    check_publication_boundary(PublicationBoundary::CommitPoint)?;
    publish_snapshot(dir, prefix, &pending)?;
    Ok(pending.generation())
}

/// Rewrites the WAL behind the snapshot of `generation` written from
/// `captured`: the header of `generation`, then the entries appended since
/// the capture (`WalTail::keep_after`), under the append lock `tail` the
/// caller holds.
///
/// # Errors
///
/// Returns an error if the WAL cannot be read or replaced.
pub(crate) fn keep_wal_after(
    tail: &mut WalTail<'_>,
    dir: &Path,
    captured: &CapturedSnapshot,
    generation: u64,
) -> Result<()> {
    check_publication_boundary(PublicationBoundary::WalTruncation)?;
    let wal = dir.join(format!("{}.wal", captured.prefix));
    tail.keep_after(
        &wal,
        captured.base.offset,
        &wal_header(generation),
        "sparse WAL",
    )
    .map_err(|error| Error::SparseIndexError(format!("sparse WAL durable reset: {error}")))
}

/// Writes the three files of the snapshot slot `paths` from the merged
/// postings of an index holding `doc_count` documents: the postings, the
/// term dictionary that points into them, then the metadata.
fn write_snapshot_slot(
    paths: &SnapshotPaths,
    merged: &FxHashMap<u32, (Vec<PostingEntry>, f32)>,
    doc_count: u64,
) -> Result<()> {
    let mut term_ids: Vec<u32> = merged.keys().copied().collect();
    term_ids.sort_unstable();

    check_publication_boundary(PublicationBoundary::IndexPromotion)?;
    let term_entries = write_idx_snapshot(&paths.idx, &term_ids, merged)?;
    check_publication_boundary(PublicationBoundary::TermsPromotion)?;
    write_terms_snapshot(&paths.terms, &term_entries)?;
    check_publication_boundary(PublicationBoundary::MetaPromotion)?;
    write_meta_snapshot(&paths.meta, doc_count, &term_ids)
}

/// Writes the posting index file and returns the term dictionary entries.
fn write_idx_snapshot(
    path: &Path,
    term_ids: &[u32],
    merged: &FxHashMap<u32, (Vec<PostingEntry>, f32)>,
) -> Result<Vec<TermEntry>> {
    atomic_write_with(path, |writer| write_idx_contents(writer, term_ids, merged))
        .map_err(|e| Error::SparseIndexError(format!("compact idx publish: {e}")))
}

fn write_idx_contents(
    writer: &mut BufWriter<std::fs::File>,
    term_ids: &[u32],
    merged: &FxHashMap<u32, (Vec<PostingEntry>, f32)>,
) -> Result<Vec<TermEntry>> {
    let mut entries = Vec::with_capacity(term_ids.len());
    let mut offset = 0_u64;
    for &term_id in term_ids {
        let (postings, max_weight) = lookup_term(term_id, merged)?;
        write_postings(writer, postings)?;
        entries.push(term_entry(term_id, postings, *max_weight, offset));
        offset += (postings.len() * POSTING_DISK_SIZE) as u64;
    }
    Ok(entries)
}

fn term_entry(term_id: u32, postings: &[PostingEntry], max_weight: f32, offset: u64) -> TermEntry {
    TermEntry {
        term_id,
        offset,
        #[allow(clippy::cast_possible_truncation)]
        len: postings.len() as u32,
        max_weight,
    }
}

fn lookup_term(
    term_id: u32,
    merged: &FxHashMap<u32, (Vec<PostingEntry>, f32)>,
) -> Result<&(Vec<PostingEntry>, f32)> {
    merged.get(&term_id).ok_or_else(|| {
        Error::SparseIndexError(format!(
            "compact: term_id {term_id} absent from merged postings map"
        ))
    })
}

fn write_postings(w: &mut BufWriter<std::fs::File>, postings: &[PostingEntry]) -> Result<()> {
    for entry in postings {
        w.write_all(&entry.doc_id.to_le_bytes())
            .map_err(|e| Error::SparseIndexError(format!("compact idx write: {e}")))?;
        w.write_all(&entry.weight.to_le_bytes())
            .map_err(|e| Error::SparseIndexError(format!("compact idx write: {e}")))?;
    }
    Ok(())
}

/// Writes the term dictionary file.
fn write_terms_snapshot(path: &Path, term_entries: &[TermEntry]) -> Result<()> {
    let terms_data = postcard::to_allocvec(term_entries)
        .map_err(|e| Error::SparseIndexError(format!("compact terms serialize: {e}")))?;
    atomic_write(path, &terms_data)
        .map_err(|e| Error::SparseIndexError(format!("compact terms publish: {e}")))
}

/// Writes the metadata file.
fn write_meta_snapshot(path: &Path, doc_count: u64, term_ids: &[u32]) -> Result<()> {
    let meta = SparseMeta {
        version: 1,
        doc_count,
        #[allow(clippy::cast_possible_truncation)]
        term_count: term_ids.len() as u32,
    };
    let meta_data = postcard::to_allocvec(&meta)
        .map_err(|e| Error::SparseIndexError(format!("compact meta serialize: {e}")))?;
    atomic_write(path, &meta_data)
        .map_err(|e| Error::SparseIndexError(format!("compact meta publish: {e}")))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PublicationBoundary {
    IndexPromotion,
    TermsPromotion,
    MetaPromotion,
    CommitPoint,
    WalTruncation,
}

#[cfg(not(test))]
#[allow(clippy::unnecessary_wraps)] // Test builds return injected boundary failures.
fn check_publication_boundary(_boundary: PublicationBoundary) -> Result<()> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    static PUBLICATION_FAULT: Cell<Option<PublicationBoundary>> = const { Cell::new(None) };
}

#[cfg(test)]
fn check_publication_boundary(boundary: PublicationBoundary) -> Result<()> {
    PUBLICATION_FAULT.with(|fault| {
        if fault.get() == Some(boundary) {
            fault.set(None);
            return Err(Error::SparseIndexError(format!(
                "fault injected at {boundary:?}"
            )));
        }
        Ok(())
    })
}

#[cfg(test)]
pub(super) struct PublicationFaultGuard(Option<PublicationBoundary>);

#[cfg(test)]
impl PublicationFaultGuard {
    pub(super) fn inject(boundary: PublicationBoundary) -> Self {
        let previous = PUBLICATION_FAULT.with(|fault| fault.replace(Some(boundary)));
        Self(previous)
    }
}

#[cfg(test)]
impl Drop for PublicationFaultGuard {
    fn drop(&mut self) {
        PUBLICATION_FAULT.with(|fault| fault.set(self.0));
    }
}

// ---------------------------------------------------------------------------
// Loading from disk
// ---------------------------------------------------------------------------

/// Loads a sparse index from disk using default (unprefixed) file names.
///
/// Delegates to `load_from_disk_with_prefix` with prefix `"sparse"`.
///
/// # Errors
///
/// Returns an error if files exist but are corrupt.
pub fn load_from_disk(dir: &Path) -> Result<Option<SparseInvertedIndex>> {
    Ok(load_from_disk_with_prefix(
        &mut appender_in(dir).lock(),
        dir,
        "sparse",
    )?)
}

/// Loads a sparse index from disk using the given file prefix.
///
/// Returns `Ok(None)` if no `{prefix}.meta` file is found (empty collection).
/// If `{prefix}.wal` exists, replays it after loading compacted data.
/// If replayed entries exceed the compaction threshold, triggers automatic compaction.
///
/// # Errors
///
/// Returns an error if files exist but cannot be read, deserialized, or contain
/// corrupt byte sequences that cannot be converted to the expected fixed-size arrays.
fn load_from_disk_with_prefix(
    tail: &mut WalTail<'_>,
    dir: &Path,
    prefix: &str,
) -> std::result::Result<Option<SparseInvertedIndex>, LoadFault> {
    let Some(snapshot) = active_snapshot(dir, prefix)? else {
        return load_wal_only(tail, dir, prefix);
    };

    let meta = load_and_validate_meta(&snapshot.paths.meta)?;
    let index = load_compacted_index(&snapshot.paths, &meta)?;

    let wal_path = dir.join(format!("{prefix}.wal"));
    let replayed = wal_replay_for_generation(
        tail,
        &wal_path,
        &index,
        snapshot.wal_generation,
        snapshot.base,
    )?;
    if replayed >= COMPACTION_REPLAY_THRESHOLD {
        compact_with_prefix(tail, dir, prefix, &index).map_err(LoadFault::Failed)?;
    }

    Ok(Some(index))
}

/// Handles the WAL-only scenario when no compacted files exist.
fn load_wal_only(
    tail: &mut WalTail<'_>,
    dir: &Path,
    prefix: &str,
) -> std::result::Result<Option<SparseInvertedIndex>, LoadFault> {
    let wal_path = dir.join(format!("{prefix}.wal"));
    if !is_there(&wal_path).map_err(|e| LoadFault::io("WAL", &wal_path, &e))? {
        return Ok(None);
    }
    let index = SparseInvertedIndex::new();
    // No snapshot is expected: a WAL that carries the generation of one
    // was written behind a manifest that is no longer there, and the
    // entries it holds are the index's changes since, not the index.
    let replayed = wal_replay_for_generation(tail, &wal_path, &index, None, None)?;
    if replayed == 0 {
        return Ok(None);
    }
    if replayed >= COMPACTION_REPLAY_THRESHOLD {
        compact_with_prefix(tail, dir, prefix, &index).map_err(LoadFault::Failed)?;
    }
    Ok(Some(index))
}

/// Reads and validates the sparse metadata file.
fn load_and_validate_meta(meta_path: &Path) -> std::result::Result<SparseMeta, LoadFault> {
    let meta_data =
        std::fs::read(meta_path).map_err(|e| LoadFault::io("metadata", meta_path, &e))?;
    let meta: SparseMeta = postcard::from_bytes(&meta_data)
        .map_err(|e| LoadFault::undecodable("load meta deserialize", e))?;
    if meta.version != 1 {
        return Err(LoadFault::unsupported("sparse meta version", meta.version));
    }
    Ok(meta)
}

/// Loads the compacted index from term dictionary and posting index files.
fn load_compacted_index(
    paths: &SnapshotPaths,
    meta: &SparseMeta,
) -> std::result::Result<SparseInvertedIndex, LoadFault> {
    let terms_data = std::fs::read(&paths.terms)
        .map_err(|e| LoadFault::io("term dictionary", &paths.terms, &e))?;
    let term_entries: Vec<TermEntry> = postcard::from_bytes(&terms_data)
        .map_err(|e| LoadFault::undecodable("load terms deserialize", e))?;

    // Untrusted input: the decoded term dictionary length must match the count
    // recorded in the metadata header. A mismatch means a corrupt or crafted
    // file (e.g. a `term_count` that disagrees with the actual postings layout).
    if term_entries.len() != meta.term_count as usize {
        return Err(LoadFault::undecodable(
            "load terms",
            format!(
                "term count mismatch (meta {} != decoded {})",
                meta.term_count,
                term_entries.len()
            ),
        ));
    }

    let idx_data =
        std::fs::read(&paths.idx).map_err(|e| LoadFault::io("postings", &paths.idx, &e))?;

    let postings =
        build_postings_from_idx(&idx_data, &term_entries).map_err(LoadFault::Undecodable)?;

    // The document count comes from the postings, not from `meta.doc_count`:
    // a snapshot compacted while an empty vector still counted as a document
    // recorded one too many, and trusting it would write that count back
    // into every later snapshot.
    let frozen = FrozenSegment::new(postings);
    Ok(SparseInvertedIndex::from_frozen_segment(frozen))
}

/// Deserializes the posting lists from a raw index buffer and its term dictionary.
///
/// Extracted to keep `load_from_disk` within the pedantic line-count budget.
fn build_postings_from_idx(
    idx_data: &[u8],
    term_entries: &[TermEntry],
) -> Result<FxHashMap<u32, (Vec<PostingEntry>, f32)>> {
    let mut postings: FxHashMap<u32, (Vec<PostingEntry>, f32)> = FxHashMap::default();

    for te in term_entries {
        let entries = read_term_postings(idx_data, te)?;
        postings.insert(te.term_id, (entries, te.max_weight));
    }

    Ok(postings)
}

/// Validates an (untrusted) term's byte range against the file length and
/// returns its start offset. All arithmetic is done in `u64` so a crafted
/// `offset`/`len` cannot truncate on a 32-bit target and slip past the check.
fn validate_term_range(idx_data_len: usize, te: &TermEntry) -> Result<usize> {
    let byte_count = u64::from(te.len)
        .checked_mul(POSTING_DISK_SIZE as u64)
        .ok_or_else(|| {
            Error::SparseIndexError(format!("load idx: term {} len overflow", te.term_id))
        })?;
    let end = te.offset.checked_add(byte_count).ok_or_else(|| {
        Error::SparseIndexError(format!("load idx: term {} range overflow", te.term_id))
    })?;

    if end > idx_data_len as u64 {
        return Err(Error::SparseIndexError(format!(
            "load idx: term {} offset {}+{byte_count} exceeds file size {idx_data_len}",
            te.term_id, te.offset,
        )));
    }
    // Safe to narrow now: `end <= idx_data_len <= usize::MAX`, so `offset` fits.
    usize::try_from(te.offset).map_err(|_| {
        Error::SparseIndexError(format!("load idx: term {} offset too large", te.term_id))
    })
}

/// Reads one term's posting list (`te.len` 12-byte `doc_id`/weight pairs) after
/// validating its byte range fits within `idx_data`.
fn read_term_postings(idx_data: &[u8], te: &TermEntry) -> Result<Vec<PostingEntry>> {
    let start = validate_term_range(idx_data.len(), te)?;
    let mut entries = Vec::with_capacity(te.len as usize);
    let mut pos = start;
    for _ in 0..te.len {
        // The range was verified above, so every 12-byte window is in-bounds.
        // read_le_u64/f32 propagate rather than panic to catch future regressions.
        let doc_id = read_le_u64(idx_data, pos, "load idx: corrupt doc_id bytes")?;
        pos += 8;
        let weight = read_le_f32(idx_data, pos, "load idx: corrupt weight bytes")?;
        pos += 4;
        entries.push(PostingEntry { doc_id, weight });
    }
    Ok(entries)
}

#[cfg(test)]
#[path = "offset_bound_tests.rs"]
mod offset_bound_tests;
