//! Rows written from what they hold.
//!
//! An `UPDATE`, a `DELETE` with a `WHERE`, a TTL, a metadata merge and a
//! reinforcement read a row, decide what becomes of it, and write it. Another
//! write may land in between. Written as first decided, the row would lose
//! what that other write stored, or a row the `WHERE` no longer keeps would
//! be removed.
//!
//! So what such a write stores is decided under the node locks of its rows
//! ([`Collection::write_rows_whole`]), which every write of a row takes, and
//! from what the store holds then. The rows are read, and their new payloads
//! computed, before: under the locks a row is only compared, by the version
//! of its payload ([`PayloadVersion`]), and nothing is computed again for one
//! that no write touched. What a row that changed becomes depends on whose
//! code computes it:
//!
//! - core's ([`Collection::change_rows`], [`Collection::delete_selected`]):
//!   the row is read again, judged by the whole selection again and computed
//!   again, under the locks. One pass: nothing can change it any more.
//! - a caller's ([`Collection::replace_seen`]): it must not run under a lock,
//!   so nothing is written and the caller is told, to start from the row as
//!   it now is.
//!
//! A row deleted, expired or no longer selected meanwhile is left as it is
//! and not counted. One that starts to match once the rows were selected is
//! not one of them: the statement ran before that change.
//!
//! A change that gives its rows no vector writes their payloads alone: the
//! vector store, its log, the quantized codes and the vector index are not
//! touched, and neither are the sparse vectors.

use serde_json::{Map, Value};
use std::io;

use super::crud::payload_writes;
use super::crud_read_delete::Removal;
use super::graph_api_node_payload::PayloadRules;
use super::row_reads::{payload_to_index, UnreadRow};
use super::rows::AbsentFields;
use super::size::RowStores;
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::{Report, Untold};
use crate::error::{Error, Result};
use crate::expiry::{is_expired, now_unix_secs, EXPIRES_AT_KEY};
use crate::filter::Filter;
use crate::point::Point;
use crate::storage::{LogPayloadStorage, PayloadStorage, PayloadVersion, StoredPayload};

/// Whether a selection keeps the row of this id, by the payload it holds.
type Keeps<'a> = dyn Fn(u64, Option<&Value>) -> bool + 'a;

/// The rows a write takes by what they hold: those of `ids` that are live
/// rows, or that are expired ones, and that `keeps` keeps.
pub(crate) struct RowSelection<'a> {
    /// Each id once.
    ids: Vec<u64>,
    keeps: Box<Keeps<'a>>,
    unread: UnreadRow,
    /// Whether the rows taken are those a TTL expired, which no statement
    /// sees, and not the live ones.
    expired: bool,
}

impl<'a> RowSelection<'a> {
    /// The rows of `ids`, each named once, whose payload `keeps` keeps; one
    /// whose payload cannot be read is what `unread` says.
    pub(crate) fn among(
        ids: Vec<u64>,
        keeps: impl Fn(u64, Option<&Value>) -> bool + 'a,
        unread: UnreadRow,
    ) -> Self {
        Self {
            ids,
            keeps: Box::new(keeps),
            unread,
            expired: false,
        }
    }

    /// The rows of `ids`, each named once, that a TTL expired. One whose
    /// payload cannot be read is not known to be expired: it stays.
    pub(crate) fn expired_among(ids: Vec<u64>) -> Self {
        Self {
            expired: true,
            ..Self::among(ids, |_, _| true, UnreadRow::IsAbsent)
        }
    }

    /// The row `id`, whatever it holds.
    pub(crate) fn one(id: u64) -> Self {
        Self::one_within(id, None)
    }

    /// The row `id` when `scope`, if any, keeps it. One that cannot be read
    /// is not shown to be in the scope, so it is not there.
    pub(crate) fn one_within(id: u64, scope: Option<&'a Filter>) -> Self {
        let Some(scope) = scope else {
            return Self::among(vec![id], kept_by(None), UnreadRow::Fails);
        };
        Self::named_within(vec![id], scope)
    }

    /// The rows of `ids` that `scope` keeps, an id named twice taken once.
    /// One that cannot be read is not there ([`Self::one_within`]).
    pub(crate) fn named_within(mut ids: Vec<u64>, scope: &'a Filter) -> Self {
        ids.sort_unstable();
        ids.dedup();
        Self::among(ids, kept_by(Some(scope)), UnreadRow::IsAbsent)
    }
}

/// What a change makes of each row it takes.
pub(crate) struct RowChange<'a> {
    /// The vector every row gets; `None` leaves each the one it stores.
    pub(crate) vector: Option<&'a [f32]>,
    /// A row's payload, from the one it holds. It may run under the node
    /// locks, so it takes no lock and calls no code but core's.
    pub(crate) payload: &'a dyn Fn(u64, Option<&Value>) -> Result<Value>,
}

/// A row as it was read, with what tells whether it was written since.
pub(crate) struct SeenRow {
    id: u64,
    payload: Option<Value>,
    version: PayloadVersion,
}

impl SeenRow {
    /// The payload the row held.
    pub(crate) const fn payload(&self) -> Option<&Value> {
        self.payload.as_ref()
    }

    fn becomes(self, new: Value) -> Replaced {
        Replaced {
            id: self.id,
            old: self.payload,
            new,
        }
    }
}

/// How many payloads a selection reads in one hold of the payload store: what a
/// write waits for, once the rows are listed.
pub(super) const READ_AT_ONCE: usize = 256;

/// A selection read against one collection.
struct Selecting<'c> {
    collection: &'c Collection,
    /// Read from `config` (rank 1) before any other lock.
    universe: RowUniverse,
    rows: &'c RowSelection<'c>,
}

/// A change of the rows of a selection, and what each new payload passes.
struct Changing<'c> {
    selecting: Selecting<'c>,
    change: &'c RowChange<'c>,
    rules: PayloadRules,
}

/// A row whose payload a write replaces.
struct Replaced {
    id: u64,
    old: Option<Value>,
    new: Value,
}

/// The rows a write stored, each with the payload it replaced.
struct StoredOver {
    points: Vec<Point>,
    old_payloads: Vec<Option<Value>>,
}

impl<'c> Selecting<'c> {
    fn of(collection: &'c Collection, rows: &'c RowSelection<'c>) -> Self {
        Self {
            collection,
            universe: collection.row_universe(),
            rows,
        }
    }

    /// The selected rows as they were when the call began, in the order of
    /// their ids in the selection. A row's payload is read once, and dropped
    /// at once when the selection leaves the row out.
    ///
    /// Every write of a payload or of a vector holds the payload store's
    /// write guard, so the rows listed in one hold are those some write left
    /// stored. Their payloads are read after it, [`READ_AT_ONCE`] per hold:
    /// the log still has them, whatever is written in between. They are
    /// decoded and judged with no lock.
    ///
    /// LOCK ORDER: payload_storage(3), read, released; several times.
    fn read(&self) -> Result<Vec<SeenRow>> {
        let mut seen = Vec::new();
        for listed in self.listed().chunks(READ_AT_ONCE) {
            for (&(id, version), stored) in listed.iter().zip(self.stored(listed)) {
                let payload = stored.and_then(|stored| stored.map(|it| it.decoded()).transpose());
                seen.extend(self.judged(id, version, payload)?);
            }
        }
        Ok(seen)
    }

    /// The ids of the selection that are rows, with the payload each holds.
    fn listed(&self) -> Vec<(u64, PayloadVersion)> {
        let payloads = self.collection.storage.payload_storage.read();
        let versions = self
            .rows
            .ids
            .iter()
            .map(|&id| (id, payloads.version_of(id)));
        versions
            .filter(|&(id, version)| self.is_row(id, version))
            .collect()
    }

    /// The payload of each of `listed`, not decoded yet.
    fn stored(&self, listed: &[(u64, PayloadVersion)]) -> Vec<io::Result<Option<StoredPayload>>> {
        let payloads = self.collection.storage.payload_storage.read();
        let stored = |&(id, version): &(u64, PayloadVersion)| payloads.stored_version(id, version);
        listed.iter().map(stored).collect()
    }

    /// Row `id` as it is now, when it is one of the selection's.
    fn row(&self, payloads: &LogPayloadStorage, id: u64) -> Result<Option<SeenRow>> {
        let version = payloads.version_of(id);
        if !self.is_row(id, version) {
            return Ok(None);
        }
        self.judged(id, version, payloads.retrieve(id))
    }

    /// Row `id`, which held `payload`, when the selection keeps it.
    fn judged(
        &self,
        id: u64,
        version: PayloadVersion,
        payload: io::Result<Option<Value>>,
    ) -> Result<Option<SeenRow>> {
        let payload = match payload {
            Ok(payload) => payload,
            Err(error) if self.rows.unread.hides(id, &error) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let taken = self.rows.expired == has_expired(payload.as_ref())
            && (self.rows.keeps)(id, payload.as_ref());
        Ok(taken.then_some(SeenRow {
            id,
            payload,
            version,
        }))
    }

    /// Whether `seen` is still the row that was read: no write replaced its
    /// payload, it is still stored, and a live one has not expired. Asked
    /// under its node locks, the answer holds until they are released.
    fn is_as_seen(&self, payloads: &LogPayloadStorage, seen: &SeenRow) -> bool {
        let version = payloads.version_of(seen.id);
        version == seen.version
            && self.is_row(seen.id, version)
            && self.rows.expired == has_expired(seen.payload.as_ref())
    }

    fn is_row(&self, id: u64, version: PayloadVersion) -> bool {
        let has_vector = self.collection.storage.held_vector_ids.contains(id);
        self.universe.admits(has_vector, version.is_stored())
    }

    /// What to remove of the rows `seen`, under their node locks: each still
    /// as it was read, or changed and still selected.
    fn removal(&self, payloads: &LogPayloadStorage, seen: Vec<SeenRow>) -> Result<Removal> {
        let now = |row: SeenRow| {
            if self.is_as_seen(payloads, &row) {
                Ok(Some(row))
            } else {
                self.row(payloads, row.id)
            }
        };
        let rows: Vec<SeenRow> = seen
            .into_iter()
            .filter_map(|row| now(row).transpose())
            .collect::<Result<_>>()?;
        Ok(removal_of(rows))
    }
}

impl Changing<'_> {
    /// The payload the change gives `row`.
    fn payload_of(&self, row: &SeenRow) -> Result<Value> {
        let payload = (self.change.payload)(row.id, row.payload())?;
        self.rules.check_change(row.id, row.payload(), &payload)?;
        Ok(payload)
    }

    /// The rows `seen`, each with its new payload, computed with no lock.
    fn planned(&self, seen: Vec<SeenRow>) -> Result<Vec<(SeenRow, Value)>> {
        let plan = |row: SeenRow| self.payload_of(&row).map(|payload| (row, payload));
        seen.into_iter().map(plan).collect()
    }

    /// What to store of the rows `planned`, under their node locks.
    fn settled(
        &self,
        payloads: &LogPayloadStorage,
        planned: Vec<(SeenRow, Value)>,
    ) -> Result<Vec<Replaced>> {
        let settle = |(row, payload)| self.settle(payloads, row, payload).transpose();
        planned.into_iter().filter_map(settle).collect()
    }

    /// `row` with its planned `payload` if no write touched it; else the row
    /// as it is now with the payload computed from that, when it is still
    /// selected.
    fn settle(
        &self,
        payloads: &LogPayloadStorage,
        row: SeenRow,
        payload: Value,
    ) -> Result<Option<Replaced>> {
        if self.selecting.is_as_seen(payloads, &row) {
            return Ok(Some(row.becomes(payload)));
        }
        let Some(row) = self.selecting.row(payloads, row.id)? else {
            return Ok(None);
        };
        let payload = self.payload_of(&row)?;
        Ok(Some(row.becomes(payload)))
    }
}

impl Collection {
    /// The rows a metadata `filter` keeps, every row without one: those a
    /// `SELECT` with that filter reads.
    pub(crate) fn rows_matching<'f>(
        &self,
        filter: Option<&'f Filter>,
        unread: UnreadRow,
    ) -> RowSelection<'f> {
        RowSelection::among(self.candidate_ids(filter), kept_by(filter), unread)
    }

    /// Changes the selected rows, whole or not at all, and returns the ids
    /// of those it changed (module doc). A refusal by a limit, a schema or a
    /// log leaves every row as it was.
    ///
    /// # Errors
    ///
    /// That of a payload that cannot be read, under [`UnreadRow::Fails`];
    /// `change`'s; the refusal of a vector or a payload an upsert refuses;
    /// that of a log.
    pub(crate) fn change_rows(
        &self,
        rows: &RowSelection<'_>,
        change: &RowChange<'_>,
    ) -> Result<Vec<u64>> {
        let selecting = Selecting::of(self, rows);
        let seen = selecting.read()?;
        if seen.is_empty() {
            return Ok(Vec::new());
        }
        self.check_row_vector(change.vector, seen.len())?;
        let ids: Vec<u64> = seen.iter().map(|row| row.id).collect();
        let rules = self.payload_rules();
        let changing = Changing {
            selecting,
            change,
            rules,
        };
        let planned = changing.planned(seen)?;
        self.run_write(|| {
            self.write_over(&ids, change.vector, AbsentFields::KeepSparse, |payloads| {
                changing.settled(payloads, planned)
            })
        })
    }

    /// Sets `fields` in the payload of `row`, one row, which keeps its
    /// others, its vector and its sparse vectors; `false` when there is no
    /// such live row.
    ///
    /// # Errors
    ///
    /// [`Error::SchemaValidation`] for a payload that is no object; those of
    /// [`Self::change_rows`].
    pub(crate) fn set_row_fields(
        &self,
        row: &RowSelection<'_>,
        fields: &Map<String, Value>,
    ) -> Result<bool> {
        let payload = |id, stored: Option<&Value>| {
            let mut payload = fields_of(id, stored)?;
            payload.extend(fields.clone());
            Ok(Value::Object(payload))
        };
        let change = RowChange {
            vector: None,
            payload: &payload,
        };
        let changed = self.change_rows(row, &change)?;
        Ok(!changed.is_empty())
    }

    /// Sets when `row` expires, in epoch seconds, and nothing else of it
    /// ([`Self::set_row_fields`]); `false` when there is no such live row.
    ///
    /// # Errors
    ///
    /// Those of [`Self::set_row_fields`].
    pub(crate) fn expire_row_at(&self, row: &RowSelection<'_>, expires_at: u64) -> Result<bool> {
        let expiry = (EXPIRES_AT_KEY.to_owned(), Value::from(expires_at));
        self.set_row_fields(row, &Map::from_iter([expiry]))
    }

    /// Row `id` as it is now, for a caller that computes its payload with
    /// code that is not core's, then gives it to [`Self::replace_seen`];
    /// `None` when there is no such live row.
    ///
    /// # Errors
    ///
    /// The storage error of a payload that is there and cannot be read.
    pub(crate) fn see_row(&self, id: u64) -> Result<Option<SeenRow>> {
        let rows = RowSelection::one(id);
        Ok(Selecting::of(self, &rows).read()?.pop())
    }

    /// Gives the row `seen` this `payload` if it still is what was read, and
    /// says whether it did. `false`: another write changed or removed the
    /// row, or it expired, and nothing is written. The payload was computed
    /// from a row that is gone, by code no lock may be held for, so the
    /// caller reads the row and computes again.
    ///
    /// # Errors
    ///
    /// The refusal of a payload an upsert refuses, or of the log.
    pub(crate) fn replace_seen(&self, seen: SeenRow, payload: Value) -> Result<bool> {
        self.payload_rules()
            .check_change(seen.id, seen.payload(), &payload)?;
        let (id, rows) = (seen.id, RowSelection::one(seen.id));
        let selecting = Selecting::of(self, &rows);
        let replaced = self.run_write(|| {
            self.write_over(&[id], None, AbsentFields::KeepSparse, |payloads| {
                let as_seen = selecting.is_as_seen(payloads, &seen);
                Ok(as_seen.then(|| seen.becomes(payload)).into_iter().collect())
            })
        })?;
        Ok(!replaced.is_empty())
    }

    /// Upserts row `id` with `vector` and the payload `payload` makes of the
    /// one its live row holds, `None` without one. That payload is read under
    /// the locks the row is written under, so what it carries over is never
    /// older than the row it replaces. One whose bytes do not decode carries
    /// nothing over.
    ///
    /// # Errors
    ///
    /// As [`Self::upsert`]; the I/O error of a payload the system cannot
    /// read, with nothing written.
    pub(crate) fn upsert_over(
        &self,
        id: u64,
        vector: &[f32],
        payload: &dyn Fn(Option<&Value>) -> Value,
    ) -> Result<()> {
        self.check_row_vector(Some(vector), 1)?;
        let (rules, universe) = (self.payload_rules(), self.row_universe());
        let upserted = self.run_write(|| {
            self.write_over(&[id], Some(vector), AbsentFields::Replace, |payloads| {
                let old = payload_to_index(payloads, id)?;
                let has_vector = self.storage.held_vector_ids.contains(id);
                let is_live =
                    universe.admits(has_vector, old.is_some()) && !has_expired(old.as_ref());
                let new = payload(old.as_ref().filter(|_| is_live));
                rules.check(id, &new)?;
                Ok(vec![Replaced { id, old, new }])
            })
        });
        upserted.map(drop)
    }

    /// Stores row `id` with `vector` and `payload` if nothing is stored under
    /// that id, an expired row no sweep removed included, and says whether it
    /// did. Asked and written under the same locks: of two calls made at once
    /// for one id, one stores its row. The observer is left for the caller to
    /// tell.
    ///
    /// # Errors
    ///
    /// As [`Self::upsert`].
    pub(crate) fn insert_row(
        &self,
        id: u64,
        vector: &[f32],
        payload: Value,
    ) -> Result<(Untold, bool)> {
        self.check_row_vector(Some(vector), 1)?;
        self.payload_rules().check(id, &payload)?;
        let (untold, inserted) = self.run_untold(|| {
            self.write_over(&[id], Some(vector), AbsentFields::Replace, |payloads| {
                let taken = payloads.holds(id) || self.storage.held_vector_ids.contains(id);
                let row = Replaced {
                    id,
                    old: None,
                    new: payload,
                };
                Ok((!taken).then_some(row).into_iter().collect())
            })
        })?;
        Ok((untold, !inserted.is_empty()))
    }

    /// Deletes the selected rows, as [`Self::delete`] deletes the ids it is
    /// given, and returns the ids of those it deleted (module doc).
    ///
    /// # Errors
    ///
    /// That of a payload that cannot be read, under [`UnreadRow::Fails`],
    /// with nothing removed; those of [`Self::delete`].
    pub(crate) fn delete_selected(&self, rows: &RowSelection<'_>) -> Result<Vec<u64>> {
        let selecting = Selecting::of(self, rows);
        let seen = selecting.read()?;
        if seen.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<u64> = seen.iter().map(|row| row.id).collect();
        let deleted = self.run_write(|| {
            self.delete_decided(&ids, |payloads| selecting.removal(payloads, seen))
        })?;
        deleted.map(|removed| removed.ids)
    }

    /// Deletes the row `seen` if it still is what was read, and says whether
    /// it did: [`Self::replace_seen`], for a row that goes. The error beside
    /// the observer's news is that of a store or an index that did not follow
    /// a row that is gone. The observer is left for the caller to tell.
    ///
    /// # Errors
    ///
    /// The refusal of the first store: the row stays.
    pub(crate) fn delete_seen(&self, seen: SeenRow) -> Result<(Untold, Result<bool>)> {
        let (id, rows) = (seen.id, RowSelection::one(seen.id));
        let selecting = Selecting::of(self, &rows);
        let (untold, deleted) = self.run_untold(|| {
            self.delete_decided(&[id], |payloads| {
                let as_seen = selecting.is_as_seen(payloads, &seen);
                Ok(removal_of(as_seen.then_some(seen)))
            })
        })?;
        Ok((untold, deleted.map(|removed| !removed.ids.is_empty())))
    }

    /// What a vector given to `rows` rows passes, as an upsert of it does:
    /// the dimension of the collection's vectors, or the refusal of one where
    /// none is stored; finite components; the cap on stored vectors.
    fn check_row_vector(&self, vector: Option<&[f32]>, rows: usize) -> Result<()> {
        let Some(vector) = vector else {
            return Ok(());
        };
        let config = self.config();
        config.vector_column().check_write(vector.len())?;
        crate::validation::validate_vector_is_finite(vector)?;
        self.enforce_vector_count(rows, self.runtime_limits().max_vectors_per_collection)
    }

    /// Writes the payloads `decide` gives, and `vector` with each when there
    /// is one, in one row write of `ids` ([`Self::write_rows_whole`]), and
    /// returns the ids written. `decide` runs under the node locks of `ids`
    /// and the write guard of the payload store; the ids it gives are among
    /// `ids`, each once, with the payload the store holds for it.
    ///
    /// LOCK ORDER: as [`Self::write_rows_whole`].
    fn write_over(
        &self,
        ids: &[u64],
        vector: Option<&[f32]>,
        absent: AbsentFields,
        decide: impl FnOnce(&LogPayloadStorage) -> Result<Vec<Replaced>>,
    ) -> Result<(Report, Vec<u64>)> {
        let storage_mode = self.storage.config.read().storage_mode;
        // Named until the index holds them, or a queue every search reads.
        let storing = vector.map(|_| self.storage.storing.begin(ids.iter().copied()));
        let sparse = || self.changes_sparse(std::iter::empty(), absent);
        let stored = self.write_rows_whole(ids, sparse, |stores| {
            let stored = self.store_over(stores, vector, absent, decide)?;
            self.apply_payload_text(
                &payload_writes(&stored.points),
                &stored.old_payloads,
                |adds, removes| stores.change_text_index(adds, removes),
            );
            Ok(stored)
        })?;
        #[cfg(test)]
        super::write_hooks::after_row_write();
        let StoredOver {
            points,
            old_payloads,
        } = &stored;
        self.apply_payload_histograms(&payload_writes(points), old_payloads);
        if let Some(storing) = storing {
            self.index_written_vectors(points, storage_mode, storing);
        }
        self.note_written_rows(true);
        let written = points.iter().map(|point| point.id).collect();
        Ok((Report::Upserted(points.len()), written))
    }

    /// The stores' half of [`Self::write_over`]: the payloads alone, or both
    /// stores in one hold, and the sparse vectors under it.
    fn store_over(
        &self,
        stores: &RowStores<'_>,
        vector: Option<&[f32]>,
        absent: AbsentFields,
        decide: impl FnOnce(&LogPayloadStorage) -> Result<Vec<Replaced>>,
    ) -> Result<StoredOver> {
        if let Some(vector) = vector {
            return self.store_over_with_vector(stores, vector, absent, decide);
        }
        stores.payloads(
            |_, payloads| {
                let written = StoredOver::store(decide(payloads)?, &[], payloads)?;
                self.write_row_sparse(written.points.iter(), absent)?;
                Ok(written)
            },
            |written| self.index_replaced(written),
        )
    }

    /// [`Self::store_over`] of a statement that assigns the vector.
    fn store_over_with_vector(
        &self,
        stores: &RowStores<'_>,
        vector: &[f32],
        absent: AbsentFields,
        decide: impl FnOnce(&LogPayloadStorage) -> Result<Vec<Replaced>>,
    ) -> Result<StoredOver> {
        stores.both(
            |vectors, payloads| {
                let written = StoredOver::store(decide(payloads)?, vector, payloads)?;
                #[cfg(test)]
                super::write_hooks::between_row_stores();
                let rows = written.points.iter().map(|point| (point.id, vector));
                vectors.store_rows(&rows.collect::<Vec<_>>())?;
                self.write_row_sparse(written.points.iter(), absent)?;
                Ok(written)
            },
            |written| self.index_replaced(written),
        )
    }

    /// The change a statement makes to what is derived from the payloads it
    /// replaced, under the guard it stored them under.
    fn index_replaced(&self, written: &StoredOver) {
        let writes = payload_writes(&written.points);
        self.index_payload_writes(writes.into_iter(), &written.old_payloads);
    }
}

impl StoredOver {
    /// Stores the new payloads of `rows`, each with `vector`, under one
    /// barrier.
    fn store(rows: Vec<Replaced>, vector: &[f32], storage: &mut LogPayloadStorage) -> Result<Self> {
        let (mut points, mut old_payloads) = (Vec::new(), Vec::new());
        for row in rows {
            points.push(Point::new(row.id, vector.to_vec(), Some(row.new)));
            old_payloads.push(row.old);
        }
        let entries = points
            .iter()
            .filter_map(|p| Some((p.id, p.payload.as_ref()?)));
        storage.write_rows(&entries.collect::<Vec<_>>(), &[])?;
        Ok(Self {
            points,
            old_payloads,
        })
    }
}

/// The removal of `rows`.
fn removal_of(rows: impl IntoIterator<Item = SeenRow>) -> Removal {
    let removed = rows.into_iter().map(|row| (row.id, row.payload));
    let (ids, old_payloads) = removed.unzip();
    Removal { ids, old_payloads }
}

/// Whether a TTL expired the row holding `payload`.
fn has_expired(payload: Option<&Value>) -> bool {
    is_expired(payload, now_unix_secs())
}

/// Whether a metadata `filter` keeps a row; every row without one.
fn kept_by(filter: Option<&Filter>) -> impl Fn(u64, Option<&Value>) -> bool + '_ {
    move |id, payload| filter.is_none_or(|filter| filter.matches_point(id, payload))
}

/// The fields of the payload row `id` holds, none without one.
fn fields_of(id: u64, stored: Option<&Value>) -> Result<Map<String, Value>> {
    match stored {
        None => Ok(Map::new()),
        Some(Value::Object(fields)) => Ok(fields.clone()),
        Some(_) => Err(Error::SchemaValidation(format!(
            "the payload of point {id} is not an object: no field can be set in it"
        ))),
    }
}

#[cfg(test)]
#[path = "row_changes_tests.rs"]
mod tests;
