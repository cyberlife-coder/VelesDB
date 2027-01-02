//! Reads of stored rows and payloads, and what a payload that cannot be read
//! reads as.
//!
//! `retrieve` answers `None` for an id that holds no payload, and an error
//! for one whose payload is there and cannot be read. The two are kept apart
//! wherever the answer feeds a write or something derived from the payloads
//! (an index, the statistics, the payload mirror): taken for absent, a
//! payload that could not be read leaves its row out of an index queries
//! trust, or leaves the entries of an overwritten payload in one.
//!
//! - [`payload_to_index`], and [`old_payloads`] and [`held_payloads`] over a
//!   batch, return the system's error, so the caller stops before it changed
//!   anything. A payload whose bytes do not decode reads as absent there: no
//!   index holds it, and it can still be overwritten and deleted.
//! - An answer returns every error (`storage::answer_reads`): a read by id,
//!   a query, a count. So does a write that selects its rows by what they
//!   hold (`row_changes.rs`): on a payload taken for absent, `x IS NULL`
//!   holds of a field the row has. For a write under a row scope a row that
//!   cannot be read is not there ([`UnreadRow`]).
//!
//! The rows of an id are what its collection's kind says ([`RowUniverse`]).

use std::collections::HashSet;
use std::io;

use serde_json::Value;

use super::held_rows::HeldRows;
use super::row_changes::READ_AT_ONCE;
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::expiry::{is_expired, now_unix_secs};
use crate::point::Point;
use crate::storage::answer_reads::{unread, vector_of};
use crate::storage::presence::is_system_failure;
use crate::storage::{LogPayloadStorage, PayloadStorage};

/// The payload of `id`, for an index built from the payloads, or for a write
/// that replaces it. `None` for one whose bytes do not decode, logged: no
/// index can hold it.
///
/// # Errors
///
/// The I/O error of a payload the system cannot read. It may be whole, and
/// an index built without it would be saved without it.
pub(crate) fn payload_to_index(payloads: &LogPayloadStorage, id: u64) -> io::Result<Option<Value>> {
    match payloads.retrieve(id) {
        Err(error) if !is_system_failure(&error) => {
            tracing::warn!(id, %error, "a payload that cannot be read is in no index");
            Ok(None)
        }
        read => read,
    }
}

/// The payload each of `ids` holds.
///
/// # Errors
///
/// As [`payload_to_index`].
pub(super) fn held_payloads(
    ids: &[u64],
    payloads: &LogPayloadStorage,
) -> io::Result<Vec<Option<Value>>> {
    ids.iter()
        .map(|&id| payload_to_index(payloads, id))
        .collect()
}

/// The payload each of `ids`, the ids of a batch in order, held before it:
/// read once per id. A repeat reads `None`: what it replaces is the batch's
/// own previous occurrence (`Collection::payload_changes`).
///
/// # Errors
///
/// As [`payload_to_index`].
pub(super) fn old_payloads(
    ids: impl ExactSizeIterator<Item = u64>,
    payloads: &LogPayloadStorage,
) -> io::Result<Vec<Option<Value>>> {
    let mut seen = HashSet::with_capacity(ids.len());
    ids.map(|id| {
        if seen.insert(id) {
            payload_to_index(payloads, id)
        } else {
            Ok(None)
        }
    })
    .collect()
}

/// What a row whose payload cannot be read is to a statement that writes the
/// rows it selects. The caller's scope decides, and only the read gate knows
/// it (`Database::unread_written_row`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnreadRow {
    /// One of the statement's rows, which cannot be written back whole: the
    /// statement fails.
    Fails,
    /// No row of the caller's: a scope cannot be shown to keep it. The
    /// statement does not see it, and the log names it.
    IsAbsent,
}

impl UnreadRow {
    /// Whether the row `id`, whose payload could not be read, is no row to
    /// the caller. The log names it: the error does not, and a caller the row
    /// is hidden from is told of none.
    pub(super) fn hides(self, id: u64, error: &io::Error) -> bool {
        let hidden = self == Self::IsAbsent;
        tracing::warn!(
            id,
            %error,
            hidden,
            "a write selects its rows by what they hold, and a payload cannot be read"
        );
        hidden
    }
}

impl Collection {
    /// Retrieves points by their IDs: the rows of `ids`, read as every SELECT
    /// reads them. A graph's are its stored nodes — an embedding, a payload or
    /// both, a node without an embedding read with an empty `vector`; a vector
    /// collection's are its vectors; a metadata collection's its payloads. An
    /// id that is no row reads `None`.
    ///
    /// TTL-expired points (payload `_veles_expires_at <= now`) are returned
    /// as `None`, like deleted points: expired-but-not-yet-swept entries are
    /// invisible on every read surface. Internal maintenance paths that must
    /// see them (snapshots, PQ training) use `get_raw` and its kin.
    ///
    /// Each point carries all it stores, its sparse vectors included: to
    /// upsert it again changes nothing. (A search hit or a row of a query
    /// carries no sparse vector.)
    ///
    /// # Errors
    ///
    /// That of a row that is there and cannot be read
    /// (`storage::answer_reads`): it is not `None`, which says that there is
    /// no such row.
    pub fn get(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        let held = HeldRows::of(self, self.row_universe());
        Ok(live(held.read_whole(ids)?))
    }

    /// The live rows of `ids` as a query returns them: [`Self::get`] without
    /// a look at the sparse indexes.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub(crate) fn query_rows(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        self.hold_rows().get(ids)
    }

    /// Retrieves points by their IDs **without** the TTL-expiry filter: the
    /// ones with a vector, or on a metadata collection with a payload. A
    /// memory snapshot holds the points a TTL expired and no sweep removed
    /// yet, so that a restore can still reclaim them.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub(crate) fn get_raw(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        HeldRows::of(self, self.raw_universe()).read_whole(ids)
    }

    /// The vectors of `ids`, `at_most` of them, an expired row's included: no
    /// payload is read.
    ///
    /// # Errors
    ///
    /// That of a vector that is there and cannot be read.
    ///
    /// LOCK ORDER: vector_storage(2), read, released, once per
    /// [`READ_AT_ONCE`] ids.
    pub(crate) fn vectors_of(&self, ids: &[u64], at_most: usize) -> Result<Vec<Vec<f32>>> {
        let mut read = Vec::new();
        for ids in ids.chunks(READ_AT_ONCE) {
            let vectors = self.storage.vector_storage.read();
            for &id in ids {
                if read.len() == at_most {
                    return Ok(read);
                }
                read.extend(vector_of(&*vectors, id)?.filter(|vector| !vector.is_empty()));
            }
            drop(vectors);
        }
        Ok(read)
    }

    /// Those of `ids` that are live rows, in that order, each with the
    /// payload it holds: [`Self::get`] without a read of the vectors.
    ///
    /// The payloads are read [`READ_AT_ONCE`] per hold of the store, and
    /// decoded with no lock: a write waits for one hold, however many rows
    /// are read.
    ///
    /// # Errors
    ///
    /// That of a payload that is there and cannot be read.
    ///
    /// LOCK ORDER: config(1), released; payload_storage(3), read, released,
    /// several times.
    pub(crate) fn live_payloads(&self, ids: &[u64]) -> Result<Vec<(u64, Option<Value>)>> {
        let (universe, now_secs) = (self.row_universe(), now_unix_secs());
        let is_row = |id, has_payload| {
            let has_vector = self.storage.held_vector_ids.contains(id);
            universe.admits(has_vector, has_payload)
        };
        let mut rows = Vec::with_capacity(ids.len());
        self.each_payload(ids, is_row, |id, payload| {
            if !is_expired(payload.as_ref(), now_secs) {
                rows.push((id, payload));
            }
        })?;
        Ok(rows)
    }

    /// Gives `with` the payload of each of `ids` that `keeps` keeps, told
    /// whether the id holds one, as [`Self::live_payloads`] reads them.
    ///
    /// # Errors
    ///
    /// As [`Self::live_payloads`].
    pub(super) fn each_payload(
        &self,
        ids: &[u64],
        keeps: impl Fn(u64, bool) -> bool,
        mut with: impl FnMut(u64, Option<Value>),
    ) -> Result<()> {
        for ids in ids.chunks(READ_AT_ONCE) {
            let payloads = self.storage.payload_storage.read();
            let held = ids.iter().filter_map(|&id| {
                let version = payloads.version_of(id);
                keeps(id, version.is_stored()).then(|| (id, payloads.stored_version(id, version)))
            });
            let held: Vec<_> = held.collect();
            drop(payloads);
            for (id, stored) in held {
                let decoded = stored.and_then(|it| it.map(|it| it.decoded()).transpose());
                with(id, decoded.map_err(|error| unread("payload", id, &error))?);
            }
        }
        Ok(())
    }

    /// The rows internal maintenance reads: a graph's too are the ones with
    /// a vector.
    fn raw_universe(&self) -> RowUniverse {
        match self.row_universe() {
            RowUniverse::Payloads => RowUniverse::Payloads,
            RowUniverse::Vectors | RowUniverse::StoredNodes => RowUniverse::Vectors,
        }
    }
}

/// `rows` without those a TTL expired.
pub(super) fn live(rows: Vec<Option<Point>>) -> Vec<Option<Point>> {
    let now_secs = now_unix_secs();
    rows.into_iter()
        .map(|row| row.filter(|row| !is_expired(row.payload.as_ref(), now_secs)))
        .collect()
}
