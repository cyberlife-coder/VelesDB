//! Rows read under one hold of the stores, with the index their ids come from.
//!
//! A write brings the secondary indexes in line with the payloads under the
//! payload store's write guard, and one that a store refuses is taken back
//! before that guard is released. So an id read from an index under the read
//! guard is that of a payload some write left stored; and while the same hold
//! lasts, the row it names still has the value it is indexed by. An order an
//! index gives is true of the rows only if both are read in one hold.

use std::ops::Range;

use serde_json::Value;

use super::row_reads::{live, readable};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::lock_audit::ReadGuard;
use crate::point::Point;
use crate::storage::{LogPayloadStorage, MmapStorage, VectorStorage};

/// The stores of a collection, held for one read. No other read guard of
/// them may be asked for meanwhile: a writer queued between the two would
/// hold both up for ever.
pub(crate) struct HeldRows<'c> {
    collection: &'c Collection,
    rows: RowUniverse,
    /// None for a metadata collection, whose rows need no vector.
    vectors: Option<ReadGuard<'c, MmapStorage>>,
    payloads: ReadGuard<'c, LogPayloadStorage>,
}

impl Collection {
    /// Holds the stores to read rows as every SELECT reads them.
    ///
    /// LOCK ORDER: config(1), released, then as [`HeldRows::of`].
    pub(crate) fn hold_rows(&self) -> HeldRows<'_> {
        HeldRows::of(self, self.row_universe())
    }
}

impl<'c> HeldRows<'c> {
    /// Holds the stores of `collection` to read `rows`.
    ///
    /// LOCK ORDER: `vector_storage`(2) before `payload_storage`(3), as every
    /// search takes them: two readers that take the two in opposite orders,
    /// with a writer queued on either, wait for each other for ever
    /// (`tests/tokio_blocking_lock_contention_repro.rs`).
    pub(super) fn of(collection: &'c Collection, rows: RowUniverse) -> Self {
        let needs_vectors = rows != RowUniverse::Payloads;
        Self {
            collection,
            rows,
            vectors: needs_vectors.then(|| collection.storage.vector_storage.read()),
            payloads: collection.storage.payload_storage.read(),
        }
    }

    /// The live rows of `ids`, as [`Collection::get`] returns them.
    pub(crate) fn get(&self, ids: &[u64]) -> Vec<Option<Point>> {
        live(readable(|payload_of| self.read(ids, payload_of)))
    }

    /// Reads `ids`, each payload by `payload_of`; `None` for an id that is no
    /// row.
    pub(super) fn read<E, C: FromIterator<Result<Option<Point>, E>>>(
        &self,
        ids: &[u64],
        payload_of: impl Fn(&LogPayloadStorage, u64) -> Result<Option<Value>, E>,
    ) -> C {
        ids.iter().map(|&id| self.row(id, &payload_of)).collect()
    }

    fn row<E>(
        &self,
        id: u64,
        payload_of: impl Fn(&LogPayloadStorage, u64) -> Result<Option<Value>, E>,
    ) -> Result<Option<Point>, E> {
        let stored = |store: &ReadGuard<'_, MmapStorage>| store.retrieve(id).ok().flatten();
        let vector = self.vectors.as_ref().and_then(stored);
        if self.rows == RowUniverse::Vectors && vector.is_none() {
            return Ok(None);
        }
        let payload = payload_of(&self.payloads, id)?;
        let is_row = vector.is_some() || payload.is_some();
        Ok(is_row.then(|| Point {
            id,
            vector: vector.unwrap_or_default(),
            payload,
            sparse_vectors: None,
        }))
    }

    /// The ids of the rows in the order of `field`'s index, through the end
    /// of `page`: those before its offset too, so that the caller can check
    /// their expiry, and none for a page that is empty or starts past the last
    /// row. `None` when no index on `field` covers every row.
    ///
    /// LOCK ORDER: under the guards held, secondary_indexes(6), released.
    pub(crate) fn ordered_ids(
        &self,
        field: &str,
        descending: bool,
        page: Range<usize>,
    ) -> Option<Vec<u64>> {
        let count = self.collection.size();
        let outside = page.is_empty() || page.start >= count;
        let wanted = if outside { 0 } else { page.end };
        let indexes = self.collection.query.secondary_indexes.read();
        indexes
            .get(field)?
            .ordered_ids_if_covered(descending, wanted, count)
    }

    /// The ids under the leading keys of `field`'s index, every row of a key
    /// or none, until they are `min_rows` at least: a caller sorts the rows
    /// of each key by the rest of its ORDER BY. `None` as for
    /// [`Self::ordered_ids`].
    ///
    /// LOCK ORDER: as [`Self::ordered_ids`].
    pub(crate) fn leading_ids(
        &self,
        field: &str,
        descending: bool,
        min_rows: usize,
    ) -> Option<Vec<u64>> {
        let count = self.collection.size();
        let indexes = self.collection.query.secondary_indexes.read();
        indexes
            .get(field)?
            .ordered_prefix_if_covered(descending, min_rows, count)
    }
}
