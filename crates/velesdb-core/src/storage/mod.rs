//! Storage backends for persistent vector storage.
//!
//! This module contains memory-mapped file storage implementation for vectors
//! and log-structured storage for metadata payloads.
//!
//! # Public Types
//!
//! - [`VectorStorage`], [`PayloadStorage`]: Storage traits
//! - [`MmapStorage`]: Memory-mapped vector storage
//! - [`LogPayloadStorage`]: Log-structured payload storage
//! - [`VectorSliceGuard`]: Zero-copy vector slice guard
//! - [`metrics`]: Storage operation metrics (P0 audit - latency monitoring)
//! - [`async_ops`]: Async wrappers for blocking I/O (EPIC-034/US-001)
//! - [`wal_cursor`]: Shippable WAL cursor — additive, read-only API over the
//!   existing WAL framing for replication consumers (no on-disk format change)
#![allow(clippy::doc_markdown)] // Storage docs include API and platform identifiers.

pub(crate) mod answer_reads;
mod append_log;
pub mod async_ops;
pub(crate) mod atomic_write;
mod change_log;
mod compaction;
pub(crate) mod dir_lock;
mod guard;
mod histogram;
pub(crate) mod index_recheck;
#[cfg(test)]
mod kept_tail_tests;
mod log_payload;
mod log_payload_io;
mod log_readers;
pub mod metrics;
mod mmap;
mod mmap_capacity;
#[cfg(all(test, unix))]
pub(crate) mod power_cut_hooks;
pub(crate) mod presence;
#[cfg(test)]
mod presence_tests;
pub(crate) mod quarantine;
mod sharded_index;
#[cfg(test)]
mod sharded_index_tests;
pub(crate) mod snapshot;
pub(crate) mod temporary_files;
mod traits;
pub mod vector_bytes;
#[cfg(test)]
mod vector_bytes_tests;
pub mod wal_cursor;
#[cfg(test)]
mod wal_cursor_legacy_tests;
#[cfg(test)]
mod wal_cursor_property_tests;
pub mod wal_cursor_reader;
mod wal_entry;
#[cfg(test)]
mod wal_retention_property_tests;

#[cfg(test)]
mod compaction_tests;
#[cfg(test)]
mod deferred_index_tests;
#[cfg(test)]
mod guard_tests;
#[cfg(test)]
mod histogram_tests;
#[cfg(test)]
mod idx_persistence_tests;
#[cfg(test)]
mod log_payload_tests;
#[cfg(test)]
mod loom_tests;
#[cfg(test)]
mod metrics_tests;
#[cfg(test)]
mod mmap_durability_tests;
#[cfg(all(test, unix))]
mod power_cut_tests;
#[cfg(test)]
mod refused_write_tests;
#[cfg(test)]
mod snapshot_tests;
#[cfg(test)]
mod storage_reliability_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod unread_undo_tests;
#[cfg(test)]
mod wal_recovery_tests;

// Re-export public types
pub(crate) use change_log::ChangeLog;
pub use guard::VectorSliceGuard;
pub(crate) use log_payload::PayloadVersion;
pub use log_payload::{DurabilityMode, LogPayloadStorage};
pub(crate) use log_payload_io::StoredPayload;
pub use metrics::{LatencyStats, StorageMetrics};
pub(crate) use mmap::HeldVectorIds;
pub use mmap::MmapStorage;
pub use traits::{PayloadStorage, VectorStorage};

pub use wal_cursor::{WalConsumerId, WalCursor, WalPosition, WalRecord, WalWatermarkRegistry};
pub use wal_cursor_reader::LogWalCursor;

pub(crate) use append_log::LogPlace;
/// The names a test arms a fault of a store's log for
/// (`index::wal_framing::fault`).
#[cfg(test)]
pub(crate) use append_log::{PAYLOAD_LOG, VECTOR_LOG};

/// Parses payload-snapshot bytes with the parser [`LogPayloadStorage`] runs
/// when it opens, and discards the parsed index.
///
/// This is the entry `fuzz/fuzz_targets/fuzz_snapshot_parser.rs` drives. It is
/// compiled only under `--cfg fuzzing`, which cargo-fuzz sets, and in this
/// crate's unit tests, where `snapshot_tests` calls it: every PR builds and
/// runs the entry itself. Its `fuzzing` gate and the fuzz target's call are
/// not checked by any PR, because no PR job builds `fuzz/` (#2311). No
/// ordinary build contains it, and it is not part of the API.
///
/// # Errors
///
/// Returns `InvalidData` if `data` is not a well-formed snapshot.
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub fn parse_payload_snapshot(data: &[u8]) -> std::io::Result<()> {
    snapshot::parse_snapshot(data).map(drop)
}
