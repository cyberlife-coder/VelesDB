//! A collection's BM25 index on open: loaded where its coverage marker
//! vouches for the snapshot, rebuilt from the payload store where nothing
//! does.
//!
//! The index holds the text of every payload the collection stores, and the
//! payload store is what it is derived from. A snapshot and its WAL can hold
//! less:
//!
//! - a crash, or a refused append, between the payload log and the BM25 WAL
//!   leaves a stored payload whose text is in neither;
//! - 8.2.0 — which still opens a data directory this version wrote, since
//!   the snapshot keeps the format it reads — left a graph's nodes without
//!   an embedding out of both, and left torn entries in the WAL with others
//!   behind them.
//!
//! So a snapshot is trusted only through the marker this version writes
//! beside every one it saves ([`Bm25Coverage`]: the fingerprint of that
//! snapshot's bytes, and the payload log position its writer read before
//! serializing the index). A payload stored before that position had its
//! BM25 change in the snapshot, or its id in the WAL after it, or both: the
//! WAL of a flush that a crash stopped before it emptied it is older than
//! the snapshot. `flush_full` holds
//! `text_wal` exclusively from the serialization through the WAL truncate,
//! and every BM25 change holds it shared from its WAL append through its
//! in-memory apply (`Collection::flush_bm25_index`). On open:
//!
//! - a marker for this exact snapshot → the snapshot is loaded; every id
//!   its WAL names, and every payload written to the log since the recorded
//!   position, is indexed again from what is stored, and every document
//!   whose payload is gone dropped. No text is read from the WAL, which a
//!   refused append leaves without the newest one;
//! - no marker, another snapshot's (8.2.0 wrote it), a position past the
//!   log's end (the log lost its tail), or a WAL that is not to be trusted
//!   (`bm25_persistence_wal::Replay::Untrusted`) → the index is rebuilt from
//!   the payload store: the WAL, the untrusted snapshot's delta, is emptied,
//!   then the rebuilt snapshot is written, then its marker, each durable
//!   before the next. A crash anywhere in between leaves a snapshot no
//!   marker vouches for, or one caught up from its position, and the next
//!   open ends at the same index. A directory 8.2.0 wrote is rebuilt once.

use std::path::Path;
use std::sync::Arc;

use super::lifecycle_load::payload_to_index;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::index::bm25_persistence::{
    load_coverage, save_coverage, save_snapshot, Bm25Coverage, StoredSnapshot,
};
use crate::index::bm25_persistence_wal::{wal_path_for_bm25, wal_replay, wal_truncate, Replay};
use crate::index::wal_appender::{appender_for, WalKind};
use crate::index::Bm25Index;
use crate::lock_audit::RwLock;
use crate::storage::{LogPayloadStorage, PayloadStorage};

impl Collection {
    /// The BM25 index from its snapshot `stored`: loaded and caught up where
    /// the marker vouches for it, else rebuilt (module doc).
    pub(super) fn load_covered_bm25(
        path: &Path,
        payload_storage: &Arc<RwLock<LogPayloadStorage>>,
        stored: StoredSnapshot,
    ) -> Result<Arc<Bm25Index>> {
        let log_end = payload_storage.read().wal_position();
        let vouched = load_coverage(path).filter(|coverage| {
            coverage.snapshot == stored.fingerprint && coverage.payloads_from <= log_end
        });
        let Some(coverage) = vouched else {
            return Self::rebuild_covered_bm25(path, payload_storage);
        };
        let index = Arc::new(stored.index);
        let Replay::Named(changed) = wal_replay(
            &mut appender_for(path, WalKind::Bm25).lock(),
            &wal_path_for_bm25(path),
        )?
        else {
            return Self::rebuild_covered_bm25(path, payload_storage);
        };
        let from = coverage.payloads_from;
        let caught_up = catch_up(&index, &payload_storage.read(), changed, from)?;
        tracing::debug!(
            "BM25 restored from its snapshot, {caught_up} documents caught up on the payloads \
             ({} docs)",
            index.len()
        );
        Ok(index)
    }

    /// Rebuilds the BM25 full-text index from persisted payloads.
    pub(super) fn rebuild_bm25_index(
        payload_storage: &Arc<RwLock<LogPayloadStorage>>,
        text_index: &Arc<Bm25Index>,
    ) -> Result<()> {
        let storage = payload_storage.read();
        let ids = storage.ids();
        for id in ids {
            if let Some(payload) = payload_to_index(&storage, id)? {
                let text = Self::extract_text_from_payload(&payload);
                if !text.is_empty() {
                    text_index.add_document(id, &text);
                }
            }
        }
        drop(storage);
        Ok(())
    }

    /// Rebuilds the BM25 index from the payload store and persists it with
    /// its marker, the WAL emptied first (module doc).
    fn rebuild_covered_bm25(
        path: &Path,
        payload_storage: &Arc<RwLock<LogPayloadStorage>>,
    ) -> Result<Arc<Bm25Index>> {
        let payloads_from = payload_storage.read().wal_position();
        let index = Arc::new(Bm25Index::new());
        Self::rebuild_bm25_index(payload_storage, &index)?;
        wal_truncate(
            &mut appender_for(path, WalKind::Bm25).lock(),
            &wal_path_for_bm25(path),
        )?;
        Self::save_covered_bm25(path, &index, payloads_from)?;
        tracing::info!(
            "BM25 snapshot not vouched for by a coverage marker; rebuilt from payload storage \
             ({} docs)",
            index.len()
        );
        Ok(index)
    }

    /// Saves the BM25 snapshot, then the marker vouching for it:
    /// `payloads_from` is the payload log position read before `index` was
    /// serialized, so every payload write the snapshot may miss is at or
    /// after it, or in the WAL — `flush_full` calls this holding `text_wal`
    /// exclusively through the WAL truncate, and an open before the
    /// collection serves any write.
    pub(super) fn save_covered_bm25(
        path: &Path,
        index: &Bm25Index,
        payloads_from: u64,
    ) -> Result<()> {
        let snapshot = save_snapshot(path, index)?;
        save_coverage(path, &Bm25Coverage::new(snapshot, payloads_from))
    }
}

/// Indexes again, from what is stored, the ids of `changed` and those of
/// every payload written to the log at or after `from`, and drops every
/// document whose payload is gone; returns how many documents it looked at
/// again. A payload without text drops the document its id had.
fn catch_up(
    index: &Bm25Index,
    payloads: &LogPayloadStorage,
    changed: Vec<u64>,
    from: u64,
) -> Result<usize> {
    let mut ids = changed;
    ids.extend(payloads.ids_written_since(from));
    ids.extend(index.ids_where(|id| !payloads.contains(id)));
    ids.sort_unstable();
    ids.dedup();
    for &id in &ids {
        index.remove_document(id);
        let text = payload_to_index(payloads, id)?
            .map(|payload| Collection::extract_text_from_payload(&payload))
            .unwrap_or_default();
        if !text.is_empty() {
            index.add_document(id, &text);
        }
    }
    Ok(ids.len())
}
