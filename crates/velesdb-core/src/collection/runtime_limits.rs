//! The limits a `Database` pushes into each of its collections from the
//! live configuration, and the checks a collection runs against them.

use rustc_hash::FxHashSet;

use super::search::query::row_universe::RowUniverse;
use super::types::Collection;
use crate::error::{Error, GuardRailKind, Result};

/// Runtime guard-rail limits threaded into a `Collection` from the live
/// [`VelesConfig::limits`](crate::config::LimitsConfig).
///
/// These three fields are the subset of `LimitsConfig` enforced at the
/// `Collection` ingest/search boundary (the other two — `max_dimensions`
/// and `max_collections` — are enforced at `Database` collection-creation
/// time). They are **not** persisted to `config.json`: each `Database`
/// re-pushes the live values after every open, so the source of truth stays
/// the runtime `VelesConfig`.
///
/// `Copy` so the field adds no allocation and `Collection: Clone` stays cheap.
/// The default mirrors [`LimitsConfig::default`](crate::config::LimitsConfig)
/// so direct `Collection::create`/`open` callers (and tests) that never set
/// it are permissive by construction.
#[derive(Debug, Clone, Copy)]
// Field names intentionally mirror `LimitsConfig` so the mapping in
// `from_config` is a 1:1 transcription; the shared `max_` prefix is the
// established convention there.
#[allow(clippy::struct_field_names)]
pub(crate) struct RuntimeLimits {
    /// Maximum vectors a single collection may hold.
    pub(crate) max_vectors_per_collection: usize,
    /// Maximum serialized payload size (bytes) for a single point.
    pub(crate) max_payload_size: usize,
    /// Maximum collection size for which Perfect (brute-force) search is allowed.
    pub(crate) max_perfect_mode_vectors: usize,
}

impl RuntimeLimits {
    /// Extracts the three enforced fields from a [`LimitsConfig`](crate::config::LimitsConfig).
    ///
    /// Single mapping point reused by both [`Default`] and the `Database`
    /// registration push, so the field correspondence never drifts.
    #[must_use]
    pub(crate) fn from_config(limits: &crate::config::LimitsConfig) -> Self {
        Self {
            max_vectors_per_collection: limits.max_vectors_per_collection,
            max_payload_size: limits.max_payload_size,
            max_perfect_mode_vectors: limits.max_perfect_mode_vectors,
        }
    }
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self::from_config(&crate::config::LimitsConfig::default())
    }
}

impl Collection {
    /// Overwrites the runtime ingest/search limits (parity item E).
    ///
    /// Called by the `Database` registration paths to push the live
    /// [`VelesConfig::limits`](crate::config::LimitsConfig) into the
    /// collection. The value is **not** persisted — each open re-pushes it.
    pub(crate) fn set_runtime_limits(&self, limits: RuntimeLimits) {
        *self.runtime.runtime_limits.write() = limits;
    }

    /// Returns the current runtime limits snapshot (`Copy`, no lock retained).
    pub(crate) fn runtime_limits(&self) -> RuntimeLimits {
        *self.runtime.runtime_limits.read()
    }

    /// Overwrites the quality an unqualified `search()` resolves to (#2087).
    ///
    /// Same contract as [`Self::set_runtime_limits`]: pushed by the `Database`
    /// registration paths from the live config, never persisted.
    pub(crate) fn set_runtime_search_quality(&self, quality: crate::SearchQuality) {
        *self.runtime.runtime_search_quality.write() = quality;
    }

    /// Returns the configured default quality (`Copy`, no lock retained).
    pub(crate) fn runtime_search_quality(&self) -> crate::SearchQuality {
        *self.runtime.runtime_search_quality.read()
    }

    /// Overwrites the per-query result ceiling (#2591).
    ///
    /// Same contract as [`Self::set_runtime_limits`]: pushed by the `Database`
    /// registration paths from the live config, never persisted.
    pub(crate) fn set_runtime_max_results(&self, cap: usize) {
        *self.runtime.runtime_max_results.write() = Some(cap);
    }

    /// The configured per-query result ceiling; `usize::MAX` when nothing was
    /// pushed (a direct `Collection::create`/`open`), which has no ceiling.
    pub(crate) fn runtime_max_results(&self) -> usize {
        self.runtime
            .runtime_max_results
            .read()
            .unwrap_or(usize::MAX)
    }

    /// Enforces the runtime ingest limits at the cold upsert boundary
    /// (parity item E): the `max_vectors_per_collection` cap once for the
    /// whole batch ([`Self::enforce_vector_count`]), then `max_payload_size`
    /// per point.
    ///
    /// Shared by [`Self::upsert`](crate::collection::Collection) and
    /// `upsert_bulk` so both ingest paths apply identical limits with
    /// no duplicated logic. Runs before any storage lock or WAL write, so a
    /// violation rejects the batch without leaving partial state.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GuardRail`] when the batch would push the collection
    /// past `max_vectors_per_collection`, or when any point's serialized
    /// payload exceeds `max_payload_size`, and [`Error::SchemaValidation`]
    /// when a payload nests deeper than
    /// [`MAX_VALUE_DEPTH`](crate::validation::MAX_VALUE_DEPTH).
    pub(crate) fn enforce_upsert_limits(
        &self,
        points: &[crate::point::Point],
    ) -> crate::error::Result<()> {
        self.enforce_vector_count(points.iter().map(|point| point.id))?;
        self.enforce_payload_sizes(points)
    }

    /// `max_payload_size`, for each of `points`.
    ///
    /// # Errors
    ///
    /// Those of a payload in [`Self::enforce_upsert_limits`].
    pub(crate) fn enforce_payload_sizes(
        &self,
        points: &[crate::point::Point],
    ) -> crate::error::Result<()> {
        let most = self.runtime_limits().max_payload_size;
        for point in points {
            if let Some(payload) = point.payload.as_ref() {
                Self::enforce_payload_limits(point.id, payload, most)?;
            }
        }
        Ok(())
    }

    /// Refuses a write of the rows `ids` that would take the collection past
    /// `max_vectors_per_collection`: the vectors it stores, or the rows of a
    /// metadata collection, which stores none; so a graph's nodes without an
    /// embedding do not count. A row that is there already takes no room.
    ///
    /// The stored ones and `ids` are added up first. Each id is looked up only
    /// when that is over the cap, so a write far from it pays for no look.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GuardRail`] of kind [`GuardRailKind::Capacity`].
    ///
    /// LOCK ORDER: payload_storage(3), read, for a metadata collection's
    /// look-ups; the caller holds no lock.
    pub(crate) fn enforce_vector_count(
        &self,
        ids: impl Iterator<Item = u64> + Clone,
    ) -> Result<()> {
        let cap = self.runtime_limits().max_vectors_per_collection;
        let of_payloads = self.row_universe() == RowUniverse::Payloads;
        let stored = if of_payloads {
            self.len()
        } else {
            self.vector_count()
        };
        if stored.saturating_add(ids.clone().count()) <= cap {
            return Ok(());
        }
        let new: FxHashSet<u64> = if of_payloads {
            let payloads = self.storage.payload_storage.read();
            ids.filter(|&id| !payloads.holds(id)).collect()
        } else {
            let vectors = &self.storage.held_vector_ids;
            ids.filter(|&id| !vectors.contains(id)).collect()
        };
        if new.is_empty() {
            return Ok(());
        }
        self.enforce_size(stored.saturating_add(new.len()))
    }

    /// Refuses a collection of `size` vectors, or rows
    /// ([`Self::enforce_vector_count`]), when it is past the cap.
    ///
    /// # Errors
    ///
    /// As [`Self::enforce_vector_count`].
    pub(crate) fn enforce_size(&self, size: usize) -> Result<()> {
        let cap = self.runtime_limits().max_vectors_per_collection;
        if size <= cap {
            return Ok(());
        }
        Err(Error::GuardRail {
            kind: GuardRailKind::Capacity,
            message: format!(
                "upsert would raise collection size to {size}, exceeding \
                 max_vectors_per_collection cap of {cap}; raise \
                 `limits.max_vectors_per_collection` in VelesConfig"
            ),
        })
    }

    /// Rejects a JSON payload that nests deeper than
    /// [`MAX_VALUE_DEPTH`](crate::validation::MAX_VALUE_DEPTH), which
    /// could not be read back from storage, whose expiry is no number
    /// ([`check_expiry`](crate::expiry::check_expiry)), or whose serialized
    /// size exceeds the cap.
    ///
    /// The single shared payload gate, reused by every ingest path
    /// (`Point` upsert, raw bulk, and graph node writes). Measures the
    /// serialized length with a bounded counting writer that stops as soon
    /// as the running total passes `cap`, so it never materializes a throwaway
    /// `Vec` and never serializes more than `cap + 1` bytes. Payloads that
    /// fail to serialize (the JSON value is in-memory and infallible in
    /// practice) are accepted.
    pub(crate) fn enforce_payload_limits(
        id: u64,
        payload: &serde_json::Value,
        cap: usize,
    ) -> crate::error::Result<()> {
        crate::expiry::check_expiry(id, payload)?;
        Self::enforce_payload_shape(id, payload, cap)
    }

    /// [`Self::enforce_payload_limits`], whatever the payload's expiry.
    pub(crate) fn enforce_payload_shape(
        id: u64,
        payload: &serde_json::Value,
        cap: usize,
    ) -> crate::error::Result<()> {
        crate::validation::validate_payload_depth(id, payload)?;
        let mut counter = crate::collection::payload_size::BoundedCounter::new(cap);
        if serde_json::to_writer(&mut counter, payload).is_err() && !counter.exceeded() {
            // A real I/O error from the counter only ever signals "over cap"
            // (see `BoundedCounter`); any other serde error is treated as
            // unserializable and accepted, matching prior behavior.
            return Ok(());
        }
        if counter.exceeded() {
            return Err(crate::error::Error::GuardRail {
                kind: crate::error::GuardRailKind::Capacity,
                message: format!(
                    "point {id} payload exceeds max_payload_size cap of {cap} bytes; \
                 raise `limits.max_payload_size` in VelesConfig"
                ),
            });
        }
        Ok(())
    }
}
