//! Two-slot sparse snapshot publication metadata.
//!
//! Compaction writes the inactive slot completely, then atomically replaces a
//! small manifest. The manifest is the only commit point, so restart never
//! combines files from different snapshot generations.
//!
//! A snapshot is written from a copy of the index taken when the WAL's
//! acknowledged entries ended at some offset, and the WAL keeps taking
//! appends while it is written. The manifest records that point
//! ([`WalBase`]): until the WAL is rewritten behind the snapshot — the
//! header of the new generation, then the entries appended since — a WAL
//! still of the generation it had then is replayed from that offset.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::load_fault::LoadFault;
use crate::error::{Error, Result};
use crate::storage::atomic_write::atomic_write;
use crate::storage::presence::is_there;

/// The manifest this build writes; it reads version 1 too, which records
/// no [`WalBase`].
const MANIFEST_VERSION: u8 = 2;
const MANIFEST_VERSION_1: u8 = 1;
const MAX_MANIFEST_BYTES: u64 = 64;

#[derive(Clone, Debug)]
pub(super) struct SnapshotPaths {
    pub(super) idx: PathBuf,
    pub(super) terms: PathBuf,
    pub(super) meta: PathBuf,
}

#[derive(Debug)]
pub(super) struct ActiveSnapshot {
    pub(super) paths: SnapshotPaths,
    pub(super) wal_generation: Option<u64>,
    /// Where a WAL not yet rewritten behind the snapshot is replayed from.
    pub(super) base: Option<WalBase>,
}

/// The point of the WAL a snapshot holds the entries up to: the generation
/// of its header then (`None`: a WAL without one), and the offset its
/// acknowledged entries ended at. A WAL of that generation is replayed from
/// that offset: the entries before it are in the snapshot, the ones after
/// it were appended while the snapshot was written.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct WalBase {
    pub(crate) generation: Option<u64>,
    pub(crate) offset: u64,
}

#[derive(Debug)]
pub(super) struct PendingSnapshot {
    pub(super) paths: SnapshotPaths,
    manifest: SnapshotManifest,
}

impl PendingSnapshot {
    pub(super) const fn generation(&self) -> u64 {
        self.manifest.generation
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct SnapshotManifest {
    version: u8,
    generation: u64,
    slot: u8,
    base: Option<WalBase>,
}

/// A manifest as version 1 wrote it: no [`WalBase`].
#[derive(Clone, Copy, Debug, Deserialize)]
struct SnapshotManifestV1 {
    version: u8,
    generation: u64,
    slot: u8,
}

/// The snapshot a compaction will publish next — its generation and slot —
/// holding the WAL's entries up to `base`.
pub(super) fn prepare_snapshot(dir: &Path, prefix: &str, base: WalBase) -> Result<PendingSnapshot> {
    let current = read_manifest(dir, prefix)?;
    let (generation, slot) = match current {
        Some(manifest) => (
            manifest.generation.checked_add(1).ok_or_else(|| {
                Error::SparseIndexError("sparse snapshot generation overflow".to_string())
            })?,
            1 - manifest.slot,
        ),
        // Slot 0 is the manifest-free legacy fallback. The first manifested
        // snapshot must use slot 1 even for a new database: if the manifest is
        // lost in a crash, restart can then recover from the old slot-0 files
        // (when present) plus the WAL, or from the WAL alone.
        None => (1, 1),
    };
    Ok(PendingSnapshot {
        paths: slot_paths(dir, prefix, slot),
        manifest: SnapshotManifest {
            version: MANIFEST_VERSION,
            generation,
            slot,
            base: Some(base),
        },
    })
}

pub(super) fn publish_snapshot(dir: &Path, prefix: &str, pending: &PendingSnapshot) -> Result<()> {
    let bytes = postcard::to_allocvec(&pending.manifest)
        .map_err(|e| sparse_error("manifest serialize", e))?;
    atomic_write(&manifest_path(dir, prefix), &bytes)
        .map_err(|e| sparse_error("manifest publish", e))
}

pub(super) fn active_snapshot(
    dir: &Path,
    prefix: &str,
) -> std::result::Result<Option<ActiveSnapshot>, LoadFault> {
    if let Some(manifest) = read_manifest(dir, prefix)? {
        return Ok(Some(ActiveSnapshot {
            paths: slot_paths(dir, prefix, manifest.slot),
            wal_generation: Some(manifest.generation),
            base: manifest.base,
        }));
    }
    let paths = legacy_paths(dir, prefix);
    let published =
        is_there(&paths.meta).map_err(|e| LoadFault::io("snapshot metadata", &paths.meta, &e))?;
    Ok(published.then_some(ActiveSnapshot {
        paths,
        wal_generation: None,
        base: None,
    }))
}

/// The generation of the published snapshot of the index whose WAL is at
/// `wal_path`, and the [`WalBase`] it holds the entries up to; `None`
/// without a manifest.
pub(super) fn committed_generation_for_wal(
    wal_path: &Path,
) -> Result<Option<(u64, Option<WalBase>)>> {
    let parent = wal_path.parent().unwrap_or_else(|| Path::new("."));
    let prefix = wal_prefix(wal_path)?;
    Ok(read_manifest(parent, prefix)?.map(|manifest| (manifest.generation, manifest.base)))
}

fn read_manifest(
    dir: &Path,
    prefix: &str,
) -> std::result::Result<Option<SnapshotManifest>, LoadFault> {
    let path = manifest_path(dir, prefix);
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(LoadFault::io("snapshot manifest", &path, &error)),
    };
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(LoadFault::undecodable(
            "sparse snapshot manifest",
            format!("exceeds {MAX_MANIFEST_BYTES} bytes"),
        ));
    }
    let bytes = std::fs::read(&path).map_err(|e| LoadFault::io("snapshot manifest", &path, &e))?;
    validate_manifest(decode_manifest(&bytes)?).map(Some)
}

/// A manifest's bytes, by the version their first byte names: version 1
/// records no [`WalBase`].
fn decode_manifest(bytes: &[u8]) -> std::result::Result<SnapshotManifest, LoadFault> {
    let undecodable = |e| LoadFault::undecodable("sparse snapshot manifest deserialize", e);
    if bytes.first() == Some(&MANIFEST_VERSION_1) {
        let v1: SnapshotManifestV1 = postcard::from_bytes(bytes).map_err(undecodable)?;
        return Ok(SnapshotManifest {
            version: v1.version,
            generation: v1.generation,
            slot: v1.slot,
            base: None,
        });
    }
    postcard::from_bytes(bytes).map_err(undecodable)
}

/// A manifest of another format version is one this build does not read;
/// one of this version with a slot or a generation no writer produces is
/// not a manifest.
fn validate_manifest(
    manifest: SnapshotManifest,
) -> std::result::Result<SnapshotManifest, LoadFault> {
    if manifest.version != MANIFEST_VERSION && manifest.version != MANIFEST_VERSION_1 {
        return Err(LoadFault::unsupported(
            "sparse snapshot manifest version",
            manifest.version,
        ));
    }
    if manifest.slot > 1 || manifest.generation == 0 {
        return Err(LoadFault::undecodable(
            "invalid sparse snapshot manifest",
            format!("generation={}, slot={}", manifest.generation, manifest.slot),
        ));
    }
    Ok(manifest)
}

fn wal_prefix(wal_path: &Path) -> Result<&str> {
    wal_path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".wal"))
        .ok_or_else(|| {
            Error::SparseIndexError(format!("invalid sparse WAL path: {}", wal_path.display()))
        })
}

fn manifest_path(dir: &Path, prefix: &str) -> PathBuf {
    dir.join(format!("{prefix}.snapshot"))
}

fn legacy_paths(dir: &Path, prefix: &str) -> SnapshotPaths {
    slot_paths(dir, prefix, 0)
}

fn slot_paths(dir: &Path, prefix: &str, slot: u8) -> SnapshotPaths {
    let stem = if slot == 0 {
        prefix.to_string()
    } else {
        format!(".{prefix}.next")
    };
    SnapshotPaths {
        idx: dir.join(format!("{stem}.idx")),
        terms: dir.join(format!("{stem}.terms")),
        meta: dir.join(format!("{stem}.meta")),
    }
}

fn sparse_error(context: &str, error: impl std::fmt::Display) -> Error {
    Error::SparseIndexError(format!("sparse snapshot {context}: {error}"))
}
