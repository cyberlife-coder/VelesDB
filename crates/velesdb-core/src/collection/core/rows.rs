//! A collection's rows: which ids are rows, how a row is read, and how a
//! graph's row is written back — the one rule every SELECT scan, JOIN side
//! and DML statement reads and writes rows by.
//!
//! Which ids are rows is [`RowUniverse`]'s rule (a vector collection's
//! vectors, a metadata collection's payloads, a graph's stored nodes). A row
//! is hydrated with what its id stores ([`Collection::get`]): a graph node
//! without an embedding reads back an empty `vector`, as a metadata row
//! does. A row without a vector cannot answer a `NEAR`, so a vector ranking
//! reads only the rows that store one ([`RowScope::Embedded`](crate::collection::search::query::row_universe::RowScope)).
//!
//! A graph's row is written by what it stores: one with a vector through the
//! vector upsert (its dimension checked), one without through the node
//! payload write, which never touches the vector store — a zero-length vector
//! must not reach storage or the HNSW index of a graph without embeddings.
//! Both writes run the same payload effects (BM25, histograms:
//! `Collection::apply_payload_histograms`), and both store the sparse vectors a
//! row carries, which are independent of its dense one. Every write entry
//! point of a graph — `upsert`, `write_back`, `upsert_bulk`,
//! `upsert_bulk_from_raw`, `upsert_metadata`, streaming (which drains through
//! `upsert`) and their `AnyCollection` forms — goes through these rules. A
//! metadata collection's rows are written by the payload half of the same
//! rule ([`Collection::write_payload_rows`]), by each of those entry points.

use super::crud::{payload_writes, PayloadWrite};
use super::graph_api_node_payload::{empty_payload, store_node_payloads_in, NodePayloads};
use super::size::HasVector;
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::Report;
use crate::error::Result;
use crate::filter::Filter;
use crate::point::Point;
use crate::quantization::StorageMode;

use rustc_hash::FxHashSet;
use std::collections::HashMap;

impl Collection {
    /// Which ids are this collection's rows ([`RowUniverse::of`]). Reads
    /// `config` (rank 1): call it before taking a storage guard.
    pub(crate) fn row_universe(&self) -> RowUniverse {
        RowUniverse::of(&self.storage.config.read())
    }

    /// Every row id, in no order ([`RowUniverse::ids`]).
    ///
    /// LOCK ORDER: config(1), released, then vector_storage(2) before
    /// payload_storage(3).
    pub(crate) fn row_ids(&self) -> Vec<u64> {
        let rows = self.row_universe();
        let vector_storage = self.storage.vector_storage.read();
        let payload_storage = self.storage.payload_storage.read();
        rows.ids(&vector_storage, &payload_storage)
    }

    /// The rows a metadata `filter` keeps — every row without one — by
    /// ascending id, for a reader: the rows a JOIN side reads, the same rows
    /// a SELECT with that filter sees.
    ///
    /// Each candidate ([`Self::candidate_ids`]) is hydrated as a row and
    /// checked against the whole filter.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub(crate) fn rows_where(&self, filter: Option<&Filter>) -> Result<Vec<Point>> {
        let rows = self.query_rows(&self.candidate_ids(filter))?;
        Ok(kept_by(filter, rows))
    }

    /// The ids of the rows `filter` may keep: those it narrows its matches to
    /// ([`Self::filter_candidate_ids`]), else every row id.
    pub(super) fn candidate_ids(&self, filter: Option<&Filter>) -> Vec<u64> {
        filter
            .and_then(|f| self.filter_candidate_ids(f))
            .unwrap_or_else(|| self.all_point_ids())
    }

    /// The ids `filter` narrows its matches to without a scan, when it can:
    /// the ids it names (`id = n`, `id IN (...)`), else its secondary-index
    /// bitmap — a superset of its matches, `None` for any predicate it cannot
    /// resolve completely.
    fn filter_candidate_ids(&self, filter: &Filter) -> Option<Vec<u64>> {
        filter.condition.point_ids().or_else(|| {
            self.build_prefilter_bitmap(filter)
                .map(|bitmap| bitmap.iter().map(u64::from).collect())
        })
    }

    /// Writes a graph's rows by what each stores (see the module doc): the
    /// rows with a vector through the vector pipeline, the rest beside them
    /// as [`Self::write_payload_rows`] writes them, in one row write: all of
    /// them are stored, or none. A repeated id is folded first
    /// ([`split_graph_rows`]), and the observer hears of the batch once.
    ///
    /// The caller has checked the batch
    /// ([`validate_points_for_upsert`](Self::validate_points_for_upsert)).
    pub(super) fn upsert_graph_rows(
        &self,
        points: Vec<Point>,
        storage_mode: StorageMode,
        absent: AbsentFields,
    ) -> Result<(Report, ())> {
        let count = points.len();
        let (embedded, payload_only) = split_graph_rows(points, absent);
        if embedded.is_empty() {
            self.write_payload_rows(&payload_only, absent)?;
        } else {
            self.write_vector_rows(&embedded, &payload_only, storage_mode, absent)?;
        }
        Ok((Report::Upserted(count), ()))
    }

    /// [`Self::upsert_bulk`] on a graph, taking its rows by value: the
    /// graph's checks, then its rows written by what each stores — the rows
    /// with a vector through the bulk vector write, the rest beside them, in
    /// one row write — what a row does not carry treated as `absent` says.
    /// Returns how many rows it wrote, the count the observer hears: a row
    /// that leaves a stored node as it was is not one.
    pub(super) fn upsert_bulk_graph_rows(
        &self,
        points: Vec<Point>,
        absent: AbsentFields,
    ) -> Result<(Report, usize)> {
        self.validate_graph_rows(&points)?;
        let (embedded, payload_only) = split_graph_rows(points, absent);
        let count = if embedded.is_empty() {
            self.write_payload_rows(&payload_only, absent)?
        } else {
            self.write_bulk_vector_rows(&embedded, &payload_only, absent)?
        };
        Ok((Report::Upserted(count), count))
    }

    /// Writes rows without a vector, each id once, as one row write
    /// ([`Self::write_rows_whole`]): their payloads through the node-payload
    /// write ([`store_node_payloads_in`]), which leaves the vector
    /// store — and an embedding the node already has — alone, and their
    /// sparse vectors as `absent` says ([`Self::write_row_sparse`]):
    /// replaced, as an upsert replaces a point's, or added, as a write-back
    /// adds them. Both under the row write's node locks, so
    /// a delete or another write of one of the ids lands wholly before or
    /// after them. A graph's payload-only rows and every row of a metadata
    /// collection are written by this rule, so the two kinds store a row the
    /// same way, sparse vectors included.
    ///
    /// A row carrying no payload keeps the stored one (`Keep`; under the
    /// other rules every row carries one, [`AbsentFields::normalize`]); where
    /// its id stores no row it creates one with an empty payload, as an
    /// upsert of it would — so a row carrying only sparse vectors is a row.
    /// Returns how many rows wrote something: a payload, sparse vectors, or
    /// the row they created.
    pub(super) fn write_payload_rows(&self, rows: &[Point], absent: AbsentFields) -> Result<usize> {
        if rows.is_empty() {
            return Ok(0);
        }
        let nodes = NodeRows::of(rows);
        let ids: Vec<u64> = rows.iter().map(|row| row.id).collect();
        let sparse = || self.changes_sparse(rows.iter(), absent);
        let written = self.write_rows_whole(&ids, sparse, |stores| {
            let written = stores.payloads(
                |has_vector, storage| {
                    let written = nodes.store(has_vector, storage)?;
                    self.write_row_sparse(rows.iter(), absent)?;
                    Ok(written)
                },
                |written| self.index_node_payloads(written),
            )?;
            self.change_node_text(stores, &written);
            Ok(written)
        })?;
        #[cfg(test)]
        super::write_hooks::after_row_write();
        let created = self.finish_node_payloads(&written);
        self.note_written_rows(nodes.carry_payloads());
        Ok(nodes.count_written(&created))
    }

    /// Drops what a row write leaves out of date, and moves the write
    /// generation. The payload mirror has followed the payloads stored
    /// ([`Self::index_payload_writes`]); it is dropped unless
    /// `carry_payloads` — every row carried its payload — since a row that
    /// carried none may be a new one, which the mirror lacks.
    pub(super) fn note_written_rows(&self, carry_payloads: bool) {
        if carry_payloads {
            self.invalidate_stats_and_bump_generation();
        } else {
            self.invalidate_caches_and_bump_generation();
        }
    }

    /// The sparse vectors of written rows, as `absent` says: each row left
    /// with exactly the ones it carries, or those added, by name, to the
    /// ones it stores. Every row write calls it last in the hold of its
    /// stores ([`RowStores`](super::size::RowStores)), whichever its vector or
    /// its payload went to: the kinds of collection cannot disagree on what a
    /// write does to a row's sparse vectors, and no read finds a row between
    /// its payload and its sparse vectors.
    ///
    /// # Errors
    ///
    /// The refusal of one of the sparse WALs, with no sparse index changed.
    ///
    /// LOCK ORDER: payload_storage(3, held by the caller) →
    /// sparse_indexes(9) → sparse_wal(9a).
    pub(super) fn write_row_sparse<'p>(
        &self,
        rows: impl Iterator<Item = &'p Point>,
        absent: AbsentFields,
    ) -> Result<()> {
        if absent.keeps_sparse() {
            self.apply_sparse_batch_bulk(&Self::collect_sparse_batch(rows)?)
        } else {
            self.apply_sparse_batch_upsert(rows)
        }
    }
}

/// The rows among `rows` that `filter` keeps; every one without a filter.
fn kept_by(filter: Option<&Filter>, rows: Vec<Option<Point>>) -> Vec<Point> {
    rows.into_iter()
        .flatten()
        .filter(|point| filter.is_none_or(|f| f.matches_point(point.id, point.payload.as_ref())))
        .collect()
}

/// Rows without a vector, as their write takes them.
pub(super) struct NodeRows<'p> {
    rows: &'p [Point],
    /// The `(id, payload)` of each row carrying one.
    entries: Vec<(u64, &'p serde_json::Value)>,
    /// The ids of the rows carrying none.
    bare: Vec<u64>,
    /// The payload of a row a bare one creates.
    empty: serde_json::Value,
}

impl<'p> NodeRows<'p> {
    pub(super) fn of(rows: &'p [Point]) -> Self {
        let entry = |row: &'p Point| row.payload.as_ref().map(|payload| (row.id, payload));
        let bare = rows.iter().filter(|row| row.payload.is_none());
        Self {
            rows,
            entries: rows.iter().filter_map(entry).collect(),
            bare: bare.map(|row| row.id).collect(),
            empty: empty_payload(),
        }
    }

    /// Stores the rows' payloads ([`store_node_payloads_in`]);
    /// no row, nothing stored.
    pub(super) fn store(
        &self,
        has_vector: HasVector<'_>,
        storage: &mut crate::storage::LogPayloadStorage,
    ) -> Result<NodePayloads<'_>> {
        let (entries, bare) = (&self.entries, &self.bare);
        store_node_payloads_in(has_vector, storage, entries, bare, &self.empty)
    }

    /// How many rows wrote something: a payload, sparse vectors, or the row
    /// they created, `created` being those ids.
    pub(super) fn count_written(&self, created: &[u64]) -> usize {
        let created: FxHashSet<u64> = created.iter().copied().collect();
        let wrote = |row: &&Point| {
            row.payload.is_some() || carries_sparse(row) || created.contains(&row.id)
        };
        self.rows.iter().filter(wrote).count()
    }

    /// The rows.
    pub(super) fn rows(&self) -> &'p [Point] {
        self.rows
    }

    /// The rows' ids.
    pub(super) fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.rows.iter().map(|row| row.id)
    }

    /// Whether every row carries its payload.
    pub(super) fn carry_payloads(&self) -> bool {
        self.bare.is_empty()
    }
}

/// Whether `row` carries sparse vectors to store.
pub(super) fn carries_sparse(row: &Point) -> bool {
    row.sparse_vectors
        .as_ref()
        .is_some_and(|sparse| !sparse.is_empty())
}

/// What a row's absent payload and absent sparse vectors do to the stored
/// ones. An absent vector always keeps the stored one: an empty vector is
/// "no vector", and a node may carry none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AbsentFields {
    /// An upsert replaces the row: no payload deletes the stored one — a
    /// row without a vector then stores an empty one, the node it writes —
    /// and no sparse vectors drop the stored ones.
    Replace,
    /// A raw buffer of vectors says nothing of the rest of the row
    /// ([`Collection::upsert_bulk_from_raw`]): all of it is left as it is.
    Keep,
    /// A row read from the collection and written back
    /// ([`Collection::write_back`]) is replaced as an upsert replaces it,
    /// except for its sparse vectors: a search hit has none, so the ones the
    /// row does not carry are left as they are. So is a row of a raw buffer
    /// given with its payloads.
    KeepSparse,
}

impl AbsentFields {
    /// `point` as the node-payload write stores it under this rule: a row
    /// without a vector or a payload is an empty payload, unless this rule
    /// keeps the stored one (`Keep`).
    fn normalize(self, mut point: Point) -> Point {
        if !self.keeps_payload() && point.is_metadata_only() && point.payload.is_none() {
            point.payload = Some(serde_json::Value::Object(serde_json::Map::new()));
        }
        point
    }

    /// `later`, a write of an id `earlier` already wrote in the same batch,
    /// completed with what it leaves of `earlier`: its vector when `later`
    /// carries none, and where this rule keeps them, its payload and its
    /// sparse vectors (by name) where `later` carries none.
    fn carry(self, later: &mut Point, earlier: Point) {
        if later.is_metadata_only() {
            later.vector = earlier.vector;
        }
        if self.keeps_payload() && later.payload.is_none() {
            later.payload = earlier.payload;
        }
        if self.keeps_sparse() {
            later.sparse_vectors = match (earlier.sparse_vectors, later.sparse_vectors.take()) {
                (Some(mut kept), Some(written)) => {
                    kept.extend(written);
                    Some(kept)
                }
                (kept, written) => written.or(kept),
            };
        }
    }

    /// The payload writes of `rows` under this rule: one without a payload
    /// deletes the stored one, or makes none where this rule keeps it.
    pub(super) fn payload_writes(self, rows: &[Point]) -> Vec<PayloadWrite<'_>> {
        let mut writes = payload_writes(rows);
        if self.keeps_payload() {
            writes.retain(|(_, payload)| payload.is_some());
        }
        writes
    }

    /// Whether a row without a payload keeps the stored one.
    fn keeps_payload(self) -> bool {
        self == Self::Keep
    }

    /// Whether the sparse vectors a row does not carry are left as they are.
    pub(super) fn keeps_sparse(self) -> bool {
        self != Self::Replace
    }
}

/// A graph batch folded to one row per id, then split by what each row
/// stores, `(with a vector, without)`.
///
/// The fold leaves each id the row its writes, made one after the other,
/// leave: a later write overrides what it carries and keeps, through
/// [`AbsentFields::carry`], what it does not — a vector always, its payload
/// and sparse vectors where `absent` keeps them. So a batch writes what the same writes
/// made one by one do, whichever store each occurrence of an id reaches,
/// and the two writes cannot disagree on which one wins.
pub(super) fn split_graph_rows(
    points: Vec<Point>,
    absent: AbsentFields,
) -> (Vec<Point>, Vec<Point>) {
    let mut rows: Vec<Point> = Vec::with_capacity(points.len());
    let mut at: HashMap<u64, usize> = HashMap::with_capacity(points.len());
    for point in points {
        let point = absent.normalize(point);
        if let Some(&i) = at.get(&point.id) {
            let earlier = std::mem::replace(&mut rows[i], point);
            absent.carry(&mut rows[i], earlier);
        } else {
            at.insert(point.id, rows.len());
            rows.push(point);
        }
    }
    rows.into_iter().partition(|row| !row.is_metadata_only())
}
