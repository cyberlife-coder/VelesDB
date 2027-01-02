//! A row write is stored whole, or nothing of it is.
//!
//! A row is in several logs: `payloads.log`, `vectors.wal`, the WAL of each
//! sparse index. Each takes its part of a write whole or refuses it, but one
//! may refuse what an earlier one accepted. [`Collection::write_rows_whole`]
//! is the one rule for that, for every write that stores rows: refused by any
//! of them, the write is taken back from those that accepted it, under the
//! node locks it still holds, before its error returns. Refused by a store,
//! it is taken back under the guards it was stored under
//! ([`RowStores::both`]): no read ever finds a part of it. Refused by a
//! sparse log, once those guards are released, a read may have found its
//! rows, whole but for their sparse vectors, until it is taken back.
//!
//! What is derived from the payloads takes no part in it. The BM25 index
//! changes once every log above has accepted the write, and a refusal of its
//! own WAL fails nothing: the index changes in memory, and an open that
//! follows a crash brings it in line with the payloads (`bm25_coverage.rs`).
//!
//! No record spans the logs: a crash between two of them can leave a part of
//! a write (`docs/CONCURRENCY_MODEL.md`, "What a row write is after a
//! crash"). A write taken back in memory and not on disk, its log refusing
//! that too, is taken back there before the log accepts anything more
//! (`storage::append_log`): a stop before that can leave a part of it.

use std::ops::Range;

use super::row_reads::payload_to_index;
use super::rows::{carries_sparse, AbsentFields};
use super::size::RowStores;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::Point;
use crate::storage::{LogPayloadStorage, LogPlace, MmapStorage, VectorStorage};

/// What taking a row write back needs: what the stores held of its ids
/// before it, and what it appended to their logs since.
pub(super) struct RowsUndo {
    /// Where the payload of each id was in its log.
    payloads: Vec<(u64, Option<u64>)>,
    /// The vector of each id, read only for a write a log may refuse once
    /// the vector store accepted it.
    vectors: Vec<(u64, Option<Vec<f32>>)>,
    /// What each hold of the payload store appended to its log, in order.
    payloads_appended: Vec<Range<LogPlace>>,
    /// The same for each hold that changed a vector, the range empty where
    /// the vectors have no log.
    vectors_appended: Vec<Range<LogPlace>>,
}

impl RowsUndo {
    /// What the stores of `collection` hold of `ids`, each named once, before
    /// a write of them. The vectors are read where the write may be refused
    /// once they are stored: by a sparse WAL, which `sparse` says it reaches,
    /// or, without a vector log, by the sync of the data file.
    pub(super) fn of(collection: &Collection, ids: &[u64], sparse: bool) -> Result<Self> {
        let store = collection.storage.vector_storage.read();
        let vectors = if sparse || !store.is_logged() {
            let read = |&id| Ok((id, store.retrieve(id)?));
            ids.iter().map(read).collect::<Result<_>>()?
        } else {
            Vec::new()
        };
        drop(store);
        Ok(Self {
            payloads: collection.storage.payload_storage.read().positions(ids),
            vectors,
            payloads_appended: Vec::new(),
            vectors_appended: Vec::new(),
        })
    }

    /// Notes what a hold of the payload store appended to its log.
    pub(super) fn payloads_appended(&mut self, appended: Range<LogPlace>) {
        if appended.start != appended.end {
            self.payloads_appended.push(appended);
        }
    }

    /// Notes what a hold that changed a vector appended to the vector log.
    pub(super) fn vectors_appended(&mut self, appended: Range<LogPlace>) {
        self.vectors_appended.push(appended);
    }

    /// Whether the stores hold nothing of the write.
    pub(super) fn is_empty(&self) -> bool {
        self.payloads_appended.is_empty() && self.vectors_appended.is_empty()
    }

    /// Puts back what the stores held, as far as the write changed it.
    pub(super) fn take_back(
        &mut self,
        collection: &Collection,
        vectors: &mut MmapStorage,
        payloads: &mut LogPayloadStorage,
    ) {
        let appended = std::mem::take(&mut self.vectors_appended);
        if !appended.is_empty() {
            log_unfinished(vectors.put_back(&self.vectors, &appended));
        }
        self.take_payloads_back(collection, payloads);
    }

    /// The payload half of [`Self::take_back`]: the store, then the
    /// secondary, label and range indexes, under its guard, as a write of
    /// payloads updates them. The store is put back even where a payload
    /// cannot be read: the payload mirror, which would take the row for one
    /// without a payload, is then dropped, and the indexes miss the row until
    /// the next open, which builds them again. The log says so.
    fn take_payloads_back(&mut self, collection: &Collection, store: &mut LogPayloadStorage) {
        let appended = std::mem::take(&mut self.payloads_appended);
        if appended.is_empty() {
            return;
        }
        let ids: Vec<u64> = self.payloads.iter().map(|&(id, _)| id).collect();
        let (written, _) = payloads_to_index(store, &ids);
        log_unfinished(store.put_back(&self.payloads, &appended));
        let (held, all_read) = payloads_to_index(store, &ids);
        let writes = ids.iter().copied().zip(held.iter().map(Option::as_ref));
        collection.index_payload_writes(writes, &written);
        if !all_read {
            collection.storage.payload_mirror.invalidate();
        }
    }
}

/// The payload of each of `ids`, `None` for one that cannot be read, which
/// the log then names, and whether all were read.
fn payloads_to_index(
    store: &LogPayloadStorage,
    ids: &[u64],
) -> (Vec<Option<serde_json::Value>>, bool) {
    let mut all_read = true;
    let payload = |&id: &u64| {
        payload_to_index(store, id).unwrap_or_else(|error| {
            all_read = false;
            tracing::error!(
                id,
                %error,
                "a payload cannot be read to index it again once a write of it \
                 was refused: until the next open, an index may miss its row, or \
                 answer for the refused one"
            );
            None
        })
    };
    let payloads = ids.iter().map(payload).collect();
    (payloads, all_read)
}

/// Says in the log that a store could not undo a write on disk.
fn log_unfinished(undone: std::io::Result<()>) {
    if let Err(error) = undone {
        tracing::error!(
            %error,
            "a refused row write is not taken back whole yet: until its log \
             accepts a write, a flush or its close, an open may show a \
             part of it"
        );
    }
}

impl Collection {
    /// Runs `write`, which stores rows of `ids`, whole or not at all (module
    /// doc): how every row write stores — `upsert` and the bulk upserts, the
    /// streaming drain and the DML writes that run through them, and the
    /// writes of payloads alone — on every kind of collection. `write` stores
    /// the payloads and the vectors, then — where `sparse` says it changes
    /// them — the sparse vectors, then makes the BM25 change, and returns at
    /// the first refusal.
    ///
    /// # Errors
    ///
    /// `write`'s error, with nothing of the write stored; or that of reading
    /// what it would replace, before it starts.
    ///
    /// LOCK ORDER: as [`RowStores::of`], then under text_wal(1a) and
    /// node_locks(1c): vector_storage(2) → payload_storage(3), released →
    /// sparse_indexes(9) → sparse_wal(9a), released → the BM25 index's own
    /// locks (`docs/CONCURRENCY_MODEL.md`).
    pub(super) fn write_rows_whole<T>(
        &self,
        ids: &[u64],
        sparse: impl FnOnce() -> bool,
        write: impl FnOnce(&RowStores<'_>) -> Result<T>,
    ) -> Result<T> {
        let stores = RowStores::of(self, ids, sparse)?;
        let written = write(&stores);
        let taken_back = if written.is_ok() {
            drop(stores);
            None
        } else {
            stores.take_back()
        };
        if let Some(mut put_back) = taken_back {
            // Another write's end, or a merge, may have indexed what this one
            // had stored: the index follows what was put back.
            put_back.retain(|&id| self.storage.index.mappings.contains(id));
            self.index_as_stored(&put_back);
            // A read may have cached what the write had stored.
            self.invalidate_caches_and_bump_generation();
        }
        written
    }

    /// Whether writing `rows` as `absent` says may change a sparse index:
    /// one of them carries a sparse vector, or may lose one it has. Asked
    /// under the node locks of the rows ([`RowStores::of`]): before them,
    /// another write could still give one of the rows its sparse vector.
    ///
    /// LOCK ORDER: sparse_indexes(9), read, released.
    pub(super) fn changes_sparse<'p>(
        &self,
        mut rows: impl Iterator<Item = &'p Point>,
        absent: AbsentFields,
    ) -> bool {
        let may_drop = !absent.keeps_sparse() && !self.query.sparse_indexes.read().is_empty();
        may_drop || rows.any(carries_sparse)
    }
}
