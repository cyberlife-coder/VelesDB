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
//! - [`Collection::try_get`] returns every error: what a caller reads to
//!   write it back is the whole row. [`Collection::rows_to_write`] selects
//!   the rows of an `UPDATE` or a `DELETE` by it: on a payload taken for
//!   absent, `x IS NULL` holds of a field the row has. For a statement under
//!   a row scope a row that cannot be read is not there ([`UnreadRow`]).
//! - [`Collection::get`] answers a reader, and has no error to give: a row
//!   whose payload cannot be read reads without one. So does
//!   [`Collection::rows_where`], the rows a JOIN side reads.
//!
//! The rows of an id are what its collection's kind says ([`RowUniverse`]).

use std::collections::HashSet;
use std::convert::Infallible;
use std::io;

use serde_json::Value;

use crate::collection::any_collection::AnyCollection;
use crate::collection::expiry::{is_payload_expired, now_unix_secs};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::Point;
use crate::storage::presence::is_system_failure;
use crate::storage::{LogPayloadStorage, PayloadStorage, VectorStorage};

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

/// The payload of `id`, for a row to be written back or written down. The
/// error does not name the row, and a caller may have asked for all of them:
/// the log does.
///
/// # Errors
///
/// The storage error of a payload that is there and cannot be read.
fn payload_to_write(payloads: &LogPayloadStorage, id: u64) -> io::Result<Option<Value>> {
    payloads.retrieve(id).inspect_err(|error| {
        tracing::warn!(id, %error, "a payload that cannot be read is not written back");
    })
}

/// The payload of `id`, for a scope to be decided on. A caller is not told of
/// one that cannot be read: the log is.
///
/// # Errors
///
/// As [`payload_to_write`].
fn payload_in_scope(payloads: &LogPayloadStorage, id: u64) -> io::Result<Option<Value>> {
    payloads.retrieve(id).inspect_err(|error| {
        tracing::warn!(
            id,
            %error,
            "a row whose payload cannot be read is left out of a statement under a row scope"
        );
    })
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
    /// see them (TTL rebuild, snapshots, PQ training) use
    /// `get_raw` and its kin.
    ///
    /// A point whose payload is there and cannot be read is returned without
    /// one. To write back what a read returned, use [`Self::try_get`].
    #[must_use]
    pub fn get(&self, ids: &[u64]) -> Vec<Option<Point>> {
        live(self.readable_rows(ids, self.row_universe()))
    }

    /// Retrieves points by their IDs **without** the TTL-expiry filter: the
    /// ones with a vector, or on a metadata collection with a payload.
    #[must_use]
    pub(crate) fn get_raw(&self, ids: &[u64]) -> Vec<Option<Point>> {
        self.readable_rows(ids, self.raw_universe())
    }

    /// [`Self::rows_by`] for a reader with no error to give: a payload that
    /// cannot be read reads as none.
    fn readable_rows(&self, ids: &[u64], rows: RowUniverse) -> Vec<Option<Point>> {
        let Ok(rows) = self.rows_by(ids, rows, |payloads, id| {
            Ok::<_, Infallible>(payloads.retrieve(id).ok().flatten())
        });
        rows
    }

    /// Retrieves points by their IDs, as [`Self::get`] does, for a caller
    /// that writes back what it read: a row whose payload cannot be read is
    /// an error, not a row without one.
    ///
    /// # Errors
    ///
    /// The storage error of a payload that is there and cannot be read.
    pub fn try_get(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        Ok(live(self.rows_by(
            ids,
            self.row_universe(),
            payload_to_write,
        )?))
    }

    /// The rows [`Self::try_get`] reads, one whose payload cannot be read
    /// being what `unread` says.
    ///
    /// # Errors
    ///
    /// As [`Self::try_get`], under [`UnreadRow::Fails`].
    pub(super) fn rows_or_unread(
        &self,
        ids: &[u64],
        unread: UnreadRow,
    ) -> Result<Vec<Option<Point>>> {
        if unread == UnreadRow::Fails {
            return self.try_get(ids);
        }
        let read: Vec<io::Result<Option<Point>>> =
            self.read_rows(ids, self.row_universe(), payload_in_scope);
        Ok(live(
            read.into_iter().map(|row| row.ok().flatten()).collect(),
        ))
    }

    /// The rows [`Self::get_raw`] reads, for a caller that writes them down:
    /// a memory snapshot holds the points a TTL expired and no sweep removed
    /// yet, so that a restore can still reclaim them.
    ///
    /// # Errors
    ///
    /// As [`Self::try_get`].
    pub(crate) fn try_get_raw(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        Ok(self.rows_by(ids, self.raw_universe(), payload_to_write)?)
    }

    /// The rows [`Self::get_raw`] reads, for something derived from their
    /// payloads: a payload whose bytes do not decode is in nothing derived.
    /// The agent memory's TTL map is rebuilt from it: read through
    /// [`Self::get`], an expired point no sweep removed yet would be missing
    /// from the map, and `auto_expire` would never reclaim it.
    ///
    /// # Errors
    ///
    /// As [`payload_to_index`].
    pub(crate) fn rows_to_index(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        Ok(self.rows_by(ids, self.raw_universe(), payload_to_index)?)
    }

    /// The rows [`Self::get`] reads, for something derived from their
    /// payloads.
    ///
    /// # Errors
    ///
    /// As [`payload_to_index`].
    pub(crate) fn live_rows_to_index(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        Ok(live(self.rows_by(
            ids,
            self.row_universe(),
            payload_to_index,
        )?))
    }

    /// The rows internal maintenance reads: a graph's too are the ones with
    /// a vector.
    fn raw_universe(&self) -> RowUniverse {
        match self.row_universe() {
            RowUniverse::Payloads => RowUniverse::Payloads,
            RowUniverse::Vectors | RowUniverse::StoredNodes => RowUniverse::Vectors,
        }
    }

    /// The rows [`Self::read_rows`] reads, or the first error of a payload.
    fn rows_by<E>(
        &self,
        ids: &[u64],
        rows: RowUniverse,
        payload_of: impl Fn(&LogPayloadStorage, u64) -> std::result::Result<Option<Value>, E>,
    ) -> std::result::Result<Vec<Option<Point>>, E> {
        self.read_rows(ids, rows, payload_of)
    }

    /// Reads `ids` as `rows` says which of them are rows, each payload by
    /// `payload_of`.
    ///
    /// LOCK ORDER: `vector_storage`(2) before `payload_storage`(3), as every
    /// search takes them: two readers that take the two in opposite orders,
    /// with a writer queued on either, wait for each other for ever
    /// (`tests/tokio_blocking_lock_contention_repro.rs`). A metadata
    /// collection's rows need no vector guard.
    fn read_rows<E, C: FromIterator<std::result::Result<Option<Point>, E>>>(
        &self,
        ids: &[u64],
        rows: RowUniverse,
        payload_of: impl Fn(&LogPayloadStorage, u64) -> std::result::Result<Option<Value>, E>,
    ) -> C {
        let vectors = (rows != RowUniverse::Payloads).then(|| self.storage.vector_storage.read());
        let payloads = self.storage.payload_storage.read();
        ids.iter()
            .map(|&id| {
                let vector = vectors
                    .as_ref()
                    .and_then(|store| store.retrieve(id).ok().flatten());
                if rows == RowUniverse::Vectors && vector.is_none() {
                    return Ok(None);
                }
                let payload = payload_of(&payloads, id)?;
                let is_row = vector.is_some() || payload.is_some();
                Ok(is_row.then(|| Point {
                    id,
                    vector: vector.unwrap_or_default(),
                    payload,
                    sparse_vectors: None,
                }))
            })
            .collect()
    }
}

impl AnyCollection {
    /// Retrieves points by IDs as [`Self::get`] does, for a caller that
    /// writes back what it read: `get` returns a point whose payload cannot
    /// be read without one.
    ///
    /// # Errors
    ///
    /// The storage error of a payload that is there and cannot be read.
    pub fn try_get(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        self.inner().try_get(ids)
    }
}

/// `rows` without those a TTL expired.
fn live(rows: Vec<Option<Point>>) -> Vec<Option<Point>> {
    let now_secs = now_unix_secs();
    rows.into_iter()
        .map(|row| row.filter(|row| !is_payload_expired(row.payload.as_ref(), now_secs)))
        .collect()
}
