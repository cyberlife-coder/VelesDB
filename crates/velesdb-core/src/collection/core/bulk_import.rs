//! Raw bulk CRUD operations for Collection (`upsert_bulk_from_raw`).
//!
//! Extracted from `crud_bulk.rs` to keep each file under 500 NLOC.
//! These methods accept flat contiguous slices (zero-copy from numpy / FFI)
//! instead of `Point` structs, avoiding per-row `Vec<f32>` allocation.

use super::crud::PayloadWrite;
use super::rows::{AbsentFields, NodeRows};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::Report;
use crate::error::{Error, Result};
use crate::validation::{validate_dimension_match, validate_vector_is_finite};

impl Collection {
    /// Bulk insert from contiguous flat slices (zero-copy from numpy / FFI).
    ///
    /// Accepts a flat `f32` slice of shape `(n, dimension)` in row-major order
    /// plus a matching `u64` ID slice of length `n`. This avoids per-row
    /// `Vec<f32>` allocation that `upsert_bulk` requires through `Point`.
    ///
    /// # Performance
    ///
    /// Eliminates `n * dimension * 4` bytes of intermediate copies compared
    /// to the `Point`-based `upsert_bulk` path. For 100K vectors at 768D
    /// this saves ~293 MB of heap allocations.
    ///
    /// # Errors
    ///
    /// - Returns [`crate::error::Error::InvalidVector`] if `vectors.len() != ids.len() * dimension`.
    /// - Returns [`crate::error::Error::InvalidVector`] if any vector component is NaN or infinite
    ///   (same gate as the `Point` path — a stored NaN corrupts HNSW ordering persistently).
    /// - Returns [`crate::error::Error::DimensionMismatch`] if `dimension` does not match a
    ///   collection that stores vectors.
    /// - Returns [`crate::error::Error::VectorNotAllowed`] if the buffer holds vectors for a
    ///   collection that stores none (a metadata collection, a graph without embeddings).
    ///
    /// The buffer says nothing of a row's sparse vectors, nor of its payload
    /// where `payloads` is `None`: those of a row its id already stores are
    /// kept. With `payloads`, each row has the payload given, and a `None`
    /// among them deletes the one it stores.
    ///
    /// A graph and a metadata collection write the rows by their own rule,
    /// as [`Self::upsert_bulk`] does — which takes points, so their rows are
    /// copied out of the flat buffer once, and handed to that write by value.
    /// Only a vector collection stores the buffer's rows without a copy.
    pub fn upsert_bulk_from_raw(
        &self,
        vectors: &[f32],
        ids: &[u64],
        dimension: usize,
        payloads: Option<&[Option<serde_json::Value>]>,
    ) -> Result<usize> {
        self.run_write(|| self.upsert_raw_rows(vectors, ids, dimension, payloads))
    }

    /// The write of [`Self::upsert_bulk_from_raw`].
    fn upsert_raw_rows(
        &self,
        vectors: &[f32],
        ids: &[u64],
        dimension: usize,
        payloads: Option<&[Option<serde_json::Value>]>,
    ) -> Result<(Report, usize)> {
        // LOCK ORDER: config(1, read) → store_vectors_and_payloads (see its
        //   doc: the storage locks, then the indexes derived from payloads) →
        //   HNSW index (internal).
        let n = ids.len();
        if n == 0 {
            return Ok((Report::Upserted(0), 0));
        }

        validate_raw_shape(vectors, ids, dimension, payloads)?;
        if let Some(written) = self.upsert_raw_rows_elsewhere(vectors, ids, dimension, payloads) {
            return written;
        }
        // Validate inputs and enforce the runtime ingest limits (parity item E)
        // BEFORE any state mutation, so the caps are not bypassable on this
        // zero-copy path (the dominant Python/REST bulk upsert surface).
        self.validate_raw_inputs(vectors, ids, dimension, payloads)?;
        let vector_refs = raw_vector_refs(vectors, ids, dimension);
        let writes = raw_payload_writes(ids, payloads);
        // Named until the index holds them, or a queue every search reads.
        let storing = self.storage.storing.begin(ids.iter().copied());
        self.store_vectors_and_payloads(
            &vector_refs,
            &writes,
            &[],
            &NodeRows::of(&[]),
            raw_rule(payloads),
        )?;

        let inserted = self.bulk_index_or_defer(&vector_refs, storing);
        self.note_written_rows(payloads.is_some());
        Ok((Report::Upserted(inserted), inserted))
    }

    /// The rows of the flat buffer written by a collection that does not
    /// store them as vectors — a graph's nodes, a metadata collection's
    /// payloads — handed over by value; `None` for a vector collection.
    fn upsert_raw_rows_elsewhere(
        &self,
        vectors: &[f32],
        ids: &[u64],
        dimension: usize,
        payloads: Option<&[Option<serde_json::Value>]>,
    ) -> Option<Result<(Report, usize)>> {
        let rows = || raw_points(vectors, ids, dimension, payloads);
        let absent = raw_rule(payloads);
        match self.row_universe() {
            RowUniverse::StoredNodes => Some(self.upsert_bulk_graph_rows(rows(), absent)),
            RowUniverse::Payloads => Some(self.upsert_bulk_payload_rows(rows(), absent)),
            RowUniverse::Vectors => None,
        }
    }

    /// Enforces the runtime ingest limits (parity item E) for the raw bulk
    /// path, reusing the shared `Collection` gates so the slice-based and
    /// `Point`-based ingest paths apply identical caps.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::GuardRail`] when the batch would push the
    /// collection past `max_vectors_per_collection`, or when any payload
    /// exceeds `max_payload_size`.
    fn enforce_raw_upsert_limits(
        &self,
        ids: &[u64],
        payloads: Option<&[Option<serde_json::Value>]>,
    ) -> Result<()> {
        let limits = self.runtime_limits();
        self.enforce_vector_count(ids.len(), limits.max_vectors_per_collection)?;
        if let Some(ps) = payloads {
            for (i, opt) in ps.iter().enumerate() {
                if let Some(payload) = opt {
                    Self::enforce_payload_limits(ids[i], payload, limits.max_payload_size)?;
                }
            }
        }
        Ok(())
    }

    /// Validates raw bulk-insert inputs before any state mutation, once
    /// [`validate_raw_shape`] accepted their lengths.
    fn validate_raw_inputs(
        &self,
        vectors: &[f32],
        ids: &[u64],
        dimension: usize,
        payloads: Option<&[Option<serde_json::Value>]>,
    ) -> Result<()> {
        let collection_dim = self.storage.config.read().dimension;
        validate_dimension_match(collection_dim, dimension)?;
        self.enforce_raw_upsert_limits(ids, payloads)?;
        // Same finiteness gate as the `Point` path (`validate_vector_upsert_batch`):
        // a stored NaN makes HNSW ordering arbitrary for every later query, and
        // the raw FFI path must not trust its caller more than the typed path
        // does. Only a vector collection reaches this, and its dimension is
        // at least 1 (`validate_dimension`), so after `validate_dimension_match`
        // `dimension >= 1` here.
        for (row, chunk) in vectors.chunks_exact(dimension).enumerate() {
            validate_vector_is_finite(chunk).map_err(|e| match e {
                Error::InvalidVector(msg) => Error::InvalidVector(format!("row {row}: {msg}")),
                other => other,
            })?;
        }
        Ok(())
    }
}

/// Refuses flat inputs whose lengths disagree: `vectors` must hold
/// `ids.len()` rows of `dimension`, and `payloads`, when given, one entry
/// per id.
fn validate_raw_shape(
    vectors: &[f32],
    ids: &[u64],
    dimension: usize,
    payloads: Option<&[Option<serde_json::Value>]>,
) -> Result<()> {
    let n = ids.len();
    let expected_len = n.checked_mul(dimension).ok_or_else(|| {
        Error::InvalidVector(format!(
            "overflow computing {n} * {dimension} for flat vector length"
        ))
    })?;
    if vectors.len() != expected_len {
        return Err(Error::InvalidVector(format!(
            "flat vectors length {} != ids.len() ({n}) * dimension ({dimension}) = {expected_len}",
            vectors.len()
        )));
    }
    if let Some(ps) = payloads {
        if ps.len() != n {
            return Err(Error::InvalidVector(format!(
                "payloads length ({}) must match ids length ({n})",
                ps.len()
            )));
        }
    }
    Ok(())
}

/// The points flat inputs of matching lengths ([`validate_raw_shape`])
/// describe: row `i` of `vectors` — empty when `dimension` is 0 — with
/// payload `i`, if any.
fn raw_points(
    vectors: &[f32],
    ids: &[u64],
    dimension: usize,
    payloads: Option<&[Option<serde_json::Value>]>,
) -> Vec<crate::point::Point> {
    ids.iter()
        .enumerate()
        .map(|(i, &id)| {
            let vector = vectors
                .get(i * dimension..(i + 1) * dimension)
                .map(<[f32]>::to_vec)
                .unwrap_or_default();
            let payload = payloads.and_then(|ps| ps.get(i).cloned().flatten());
            crate::point::Point::new(id, vector, payload)
        })
        .collect()
}

/// `(id, vector)` pairs sliced out of the flat buffer — zero copy.
fn raw_vector_refs<'a>(vectors: &'a [f32], ids: &[u64], dimension: usize) -> Vec<(u64, &'a [f32])> {
    ids.iter()
        .enumerate()
        .map(|(i, &id)| (id, &vectors[i * dimension..(i + 1) * dimension]))
        .collect()
}

/// What a raw buffer leaves of a row its id stores: its sparse vectors, and
/// its payload when no payloads are given.
fn raw_rule(payloads: Option<&[Option<serde_json::Value>]>) -> AbsentFields {
    match payloads {
        Some(_) => AbsentFields::KeepSparse,
        None => AbsentFields::Keep,
    }
}

/// The payload write of each id: none at all without payloads.
fn raw_payload_writes<'a>(
    ids: &[u64],
    payloads: Option<&'a [Option<serde_json::Value>]>,
) -> Vec<PayloadWrite<'a>> {
    let payloads = payloads.unwrap_or_default().iter();
    ids.iter()
        .copied()
        .zip(payloads.map(Option::as_ref))
        .collect()
}
