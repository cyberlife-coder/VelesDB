//! Rows read under one hold of the stores, with the index their ids come from.
//!
//! A write brings the secondary indexes in line with the payloads under the
//! payload store's write guard, and one that a store refuses is taken back
//! before that guard is released. So an id read from an index under the read
//! guard is that of a payload some write left stored; and while the same hold
//! lasts, the row it names still has the value it is indexed by. An order an
//! index gives is true of the rows only if both are read in one hold.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ops::Range;

use serde_json::Value;

use super::row_reads::{live, readable};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::expiry::{is_expired, now_unix_secs};
use crate::filter::Filter;
use crate::lock_audit::ReadGuard;
use crate::point::Point;
use crate::sparse_index::SparseVector;
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage, VectorStorage};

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

    /// The live rows of `ids`, as a SELECT returns them: without their
    /// sparse vectors.
    pub(crate) fn get(&self, ids: &[u64]) -> Vec<Option<Point>> {
        live(readable(|payload_of| self.read(ids, payload_of)))
    }

    /// The first `limit` live rows of `ids` that `filter` keeps, whole.
    pub(super) fn first_whole(
        &self,
        ids: &[u64],
        limit: usize,
        filter: Option<&Filter>,
    ) -> Vec<Point> {
        let now_secs = now_unix_secs();
        // A payload that cannot be read is none, as for `Collection::get`.
        let payload_of = |payloads: &LogPayloadStorage, id| -> Result<_, Infallible> {
            Ok(payloads.retrieve(id).ok().flatten())
        };
        let is_kept = |point: &Point| {
            let payload = point.payload.as_ref();
            !is_expired(payload, now_secs)
                && filter.is_none_or(|f| f.matches_point(point.id, payload))
        };
        // Grows with the rows found, not with `limit`: it is the caller's,
        // and `usize::MAX` would abort the process.
        let mut rows: Vec<Point> = ids
            .iter()
            .filter_map(|&id| {
                let Ok(row) = self.row(id, payload_of);
                row
            })
            .filter(is_kept)
            .take(limit)
            .collect();
        self.add_sparse(rows.iter_mut());
        rows
    }

    /// Reads `ids` whole: [`Self::read`], and the sparse vectors each row
    /// stores. A write changes a row's sparse vectors under the guards held
    /// here, so they are those stored with its payload and its vector.
    ///
    /// LOCK ORDER: as [`Self::add_sparse`].
    pub(super) fn read_whole<E>(
        &self,
        ids: &[u64],
        payload_of: impl Fn(&LogPayloadStorage, u64) -> Result<Option<Value>, E>,
    ) -> Result<Vec<Option<Point>>, E> {
        let mut rows = self.read::<E, Result<Vec<_>, E>>(ids, payload_of)?;
        self.add_sparse(rows.iter_mut().flatten());
        Ok(rows)
    }

    /// Gives each of `rows` the sparse vectors it stores, by name; none where
    /// it stores none.
    ///
    /// LOCK ORDER: under the guards held, sparse_indexes(9), read, released.
    fn add_sparse<'p>(&self, rows: impl Iterator<Item = &'p mut Point>) {
        let indexes = self.collection.query.sparse_indexes.read();
        if indexes.is_empty() {
            return;
        }
        for point in rows {
            let stored: BTreeMap<String, SparseVector> = indexes
                .iter()
                .filter_map(|(name, index)| Some((name.clone(), index.vector_of(point.id)?)))
                .collect();
            point.sparse_vectors = (!stored.is_empty()).then_some(stored);
        }
        drop(indexes);
    }

    /// Reads `ids`, each payload by `payload_of`; `None` for an id that is no
    /// row. The sparse vectors are left out: [`Self::read_whole`] has them.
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
