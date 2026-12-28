//! A row write is stored whole, or nothing of it is.
//!
//! A row is in several logs: `payloads.log`, `vectors.wal`, the WAL of each
//! sparse index. Each takes its part of a write whole or refuses it, but one
//! may refuse what an earlier one accepted. [`Collection::write_rows_whole`]
//! is the one rule for that, for every write that stores rows: refused by any
//! of them, the write is taken back from those that accepted it, under the
//! node locks it still holds, before its error returns. No read finds a row
//! of a write that failed, nor the text, the labels or the properties of one.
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

use super::row_reads::payload_to_index;
use super::rows::{carries_sparse, AbsentFields};
use super::size::{distinct, RowStores, StoreEffect};
use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::point::Point;
use crate::storage::{LogPayloadStorage, LogPlace, VectorStorage};

/// What the stores held of a write's ids before it.
struct RowsBefore {
    /// Where the payload of each id was in its log.
    payloads: Vec<(u64, Option<u64>)>,
    /// The vector of each id, read only for a write a log may refuse once
    /// the vector store accepted it.
    vectors: Vec<(u64, Option<Vec<f32>>)>,
}

impl Collection {
    /// [`Self::write_rows`] for a write that stores rows, whole or not at
    /// all (module doc). `write` stores the payloads, then the vectors, then
    /// — where `sparse` says it changes them — the sparse vectors, and
    /// returns at the first refusal.
    ///
    /// # Errors
    ///
    /// `write`'s error, with nothing of the write stored; or that of reading
    /// what it would replace, before it starts.
    ///
    /// LOCK ORDER: as [`Self::write_rows`]; `vector_storage`(2) and
    /// `payload_storage`(3) are each taken and released before `write`, and
    /// again to take it back.
    pub(super) fn write_rows_whole<T>(
        &self,
        ids: &[u64],
        sparse: bool,
        write: impl FnOnce(&RowStores<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut put_back = Vec::new();
        let written = self.write_rows(self.row_universe(), ids, |stores| {
            let before = self.rows_before(&distinct(ids), sparse)?;
            write(stores).inspect_err(|_| {
                if !stores.vectors_appended().is_empty() {
                    put_back = distinct(ids);
                }
                if let Err(error) = self.take_back(stores, &before) {
                    tracing::error!(
                        %error,
                        "a refused row write is not taken back whole yet: until its log \
                         accepts a write, a flush or its close, an open may show a \
                         part of it"
                    );
                }
            })
        });
        if written.is_err() {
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
    /// one of them carries a sparse vector, or may lose one it has.
    pub(super) fn changes_sparse<'p>(
        &self,
        mut rows: impl Iterator<Item = &'p Point>,
        absent: AbsentFields,
    ) -> bool {
        let may_drop = !absent.keeps_sparse() && !self.query.sparse_indexes.read().is_empty();
        may_drop || rows.any(carries_sparse)
    }

    /// What the stores hold of `ids`, each named once. The vectors are read
    /// where the write may be refused once they are stored: by a sparse WAL,
    /// or, without a vector log, by the sync of the data file.
    fn rows_before(&self, ids: &[u64], sparse: bool) -> Result<RowsBefore> {
        let store = self.storage.vector_storage.read();
        let vectors = if sparse || !store.is_logged() {
            let read = |&id| Ok((id, store.retrieve(id)?));
            ids.iter().map(read).collect::<Result<_>>()?
        } else {
            Vec::new()
        };
        drop(store);
        let payloads = self.storage.payload_storage.read().positions(ids);
        Ok(RowsBefore { payloads, vectors })
    }

    /// Puts back what the stores held, as far as the write changed it.
    fn take_back(&self, stores: &RowStores<'_>, before: &RowsBefore) -> Result<()> {
        let appended = stores.vectors_appended();
        let vectors = if appended.is_empty() {
            Ok(())
        } else {
            let ids: Vec<u64> = before.vectors.iter().map(|&(id, _)| id).collect();
            stores.vectors(&ids, |store| store.put_back(&before.vectors, &appended))
        };
        let appended = stores.payloads_appended();
        if !appended.is_empty() {
            self.take_payloads_back(stores, before, &appended)?;
        }
        vectors.map_err(Error::from)
    }

    /// The payload half of [`Self::take_back`]: the store, then the
    /// secondary, label and range indexes, under its guard, as a write of
    /// payloads updates them. The store is put back even where a payload
    /// cannot be read: that id's entries stay as the write made them until
    /// the next open, which builds these indexes again, and the log says so.
    fn take_payloads_back(
        &self,
        stores: &RowStores<'_>,
        before: &RowsBefore,
        appended: &[std::ops::Range<LogPlace>],
    ) -> Result<()> {
        let ids: Vec<u64> = before.payloads.iter().map(|&(id, _)| id).collect();
        stores.payloads(&ids, StoreEffect::StoresOrRemoves, |store| {
            let read = |store: &LogPayloadStorage| {
                let payload = |&id: &u64| {
                    payload_to_index(store, id).unwrap_or_else(|error| {
                        tracing::error!(
                            id,
                            %error,
                            "a payload cannot be read to index it again once a write of it \
                             was refused: until the next open, an index may answer for the \
                             refused one"
                        );
                        None
                    })
                };
                ids.iter().map(payload).collect::<Vec<_>>()
            };
            let written = read(store);
            let put_back = store.put_back(&before.payloads, appended);
            let held = read(store);
            let writes = ids.iter().copied().zip(held.iter().map(Option::as_ref));
            self.index_payload_writes(writes, &written);
            Ok(put_back?)
        })
    }
}
