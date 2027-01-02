//! Point preparation helpers for the migration pipeline.
//!
//! Extracted from `pipeline.rs` to keep module size under 500 NLOC.
//!
//! # A third, deliberately distinct string→u64 ID semantics (issue #1542)
//!
//! [`stable_point_id`] is **not** a plain FNV-1a derivation like
//! `velesdb_core::hash_id` (core's canonical string→u64 hash, which
//! `velesdb-migrate`'s own non-numeric fallback now delegates to via
//! `velesdb_core::hash_id_bytes`), nor `velesdb_common.stable_hash_id`'s
//! SHA-256 default used by the Python integrations. It layers a **numeric
//! fast-path** on top: a source ID that already parses as `u64` (e.g.
//! `"12345"`, common when re-migrating from a store that already used
//! integer point IDs) is preserved verbatim instead of being hashed, so
//! round-tripping a numerically-keyed source through `velesdb-migrate`
//! doesn't gratuitously re-key every point. Only non-numeric strings fall
//! through to the FNV-1a hash.
//!
//! This is a legitimate, intentional migration feature — not a bug to
//! unify away — documented as the third assumed semantics alongside core's
//! FNV-1a and the Python integrations' SHA-256 in
//! `docs/reference/KNOWN_LIMITATIONS.md` #12.

use std::collections::BTreeMap;

use tracing::warn;
use velesdb_core::sparse_index::SparseVector;

use crate::connectors::ExtractedPoint;
use crate::error::{Error, Result};
use crate::pipeline::MigrationStats;

/// Maps string IDs to deterministic u64 point IDs.
///
/// **Strategy:** Numeric strings (`"12345"`) are parsed directly to u64.
/// Non-numeric strings (UUIDs, slugs, etc.) are hashed via FNV-1a
/// (delegating to `velesdb_core::hash_id_bytes` — see
/// [`fnv1a64`](super::pipeline::fnv1a64)) to a deterministic u64. Hash
/// collisions are statistically rare (< 0.0001% for 1 M IDs) but are
/// non-zero; monitor debug logs for the hashed-ID messages to detect unusual
/// ID patterns that could increase collision risk.
///
/// This numeric-preserve + FNV-1a-fallback combination is a **third,
/// deliberately distinct** string→u64 semantics — see the module docs above
/// and `docs/reference/KNOWN_LIMITATIONS.md` #12. It is neither core's plain
/// `hash_id` nor the Python integrations' SHA-256 `stable_hash_id` default.
///
/// # Cross-version stability guarantee
///
/// Changing this function would silently corrupt checkpoint-resumed migrations
/// because IDs would no longer match previously-inserted points.
pub(crate) fn stable_point_id(id: &str) -> u64 {
    match id.parse::<u64>() {
        Ok(n) => n,
        Err(_) => {
            let hashed = super::pipeline::fnv1a64(id.as_bytes());
            tracing::debug!(
                source_id = id,
                point_id = hashed,
                "non-numeric ID mapped via FNV-1a hash"
            );
            hashed
        }
    }
}

/// Prepares extracted points for insertion, optionally using parallel workers.
pub(crate) fn prepare_points(
    points: Vec<ExtractedPoint>,
    workers: usize,
    continue_on_error: bool,
    stats: &mut MigrationStats,
) -> Result<Vec<velesdb_core::Point>> {
    if points.is_empty() {
        return Ok(Vec::new());
    }

    let prepared = if workers <= 1 || points.len() == 1 {
        points
            .into_iter()
            .map(build_point)
            .collect::<Vec<Result<velesdb_core::Point>>>()
    } else {
        let chunk_size = points.len().div_ceil(workers);
        let mut chunks = Vec::new();
        let mut iter = points.into_iter();

        loop {
            let chunk: Vec<ExtractedPoint> = iter.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            chunks.push(chunk);
        }

        std::thread::scope(|scope| {
            let handles: Vec<_> = chunks
                .into_iter()
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .into_iter()
                            .map(build_point)
                            .collect::<Vec<Result<velesdb_core::Point>>>()
                    })
                })
                .collect();

            handles
                .into_iter()
                .flat_map(|handle| {
                    handle.join().unwrap_or_else(|_| {
                        vec![Err(Error::Transformation(
                            "Worker thread panicked while preparing points".to_string(),
                        ))]
                    })
                })
                .collect()
        })
    };

    let mut valid_points = Vec::with_capacity(prepared.len());
    for result in prepared {
        match result {
            Ok(point) => valid_points.push(point),
            Err(error) => {
                if !continue_on_error {
                    return Err(error);
                }
                stats.failed += 1;
                warn!("Skipping point during preparation: {}", error);
            }
        }
    }

    Ok(valid_points)
}

fn build_point(point: ExtractedPoint) -> Result<velesdb_core::Point> {
    if point.vector.iter().any(|value| !value.is_finite()) {
        return Err(Error::Transformation(format!(
            "Point '{}' contains non-finite vector values",
            point.id
        )));
    }

    let payload = if point.payload.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(
            point.payload.into_iter().collect(),
        ))
    };

    let mut sparse_vectors = BTreeMap::new();
    for (name, source) in point.sparse_vectors {
        let vector = SparseVector::try_from_parallel(&source.indices, &source.values);
        let vector = vector.map_err(|error| {
            Error::Transformation(format!(
                "Point '{}', sparse vector '{name}': {error}",
                point.id
            ))
        })?;
        sparse_vectors.insert(name, vector);
    }

    Ok(velesdb_core::Point::with_sparse(
        stable_point_id(&point.id),
        point.vector,
        payload,
        (!sparse_vectors.is_empty()).then_some(sparse_vectors),
    ))
}

/// Prepares and loads a single transformed batch into the destination
/// collection, flushing on success.
///
/// Returns `Ok(true)` when points were loaded (so the caller may checkpoint),
/// or `Ok(false)` when the batch produced no insertable points.
pub(crate) fn load_prepared_batch(
    db: &velesdb_core::Database,
    collection_name: &str,
    transformed: Vec<ExtractedPoint>,
    workers: usize,
    continue_on_error: bool,
    stats: &mut MigrationStats,
) -> Result<bool> {
    let collection = db
        .get_vector_collection(collection_name)
        .ok_or_else(|| Error::DestinationConnection("Collection not found".to_string()))?;

    let points = prepare_points(transformed, workers, continue_on_error, stats)?;
    if points.is_empty() {
        return Ok(false);
    }

    upsert_points(&collection, points, continue_on_error, stats)?;

    // Use flush_full to persist HNSW graph + vectors.idx
    // so checkpoint resume finds all previously loaded points.
    collection
        .flush_full()
        .map_err(|e| Error::Loading(e.to_string()))?;

    Ok(true)
}

/// Loads the prepared points, dispatching to the fail-fast or
/// continue-on-error strategy.
fn upsert_points(
    collection: &velesdb_core::VectorCollection,
    points: Vec<velesdb_core::Point>,
    continue_on_error: bool,
    stats: &mut MigrationStats,
) -> Result<()> {
    if continue_on_error {
        upsert_points_lenient(collection, points, stats);
        Ok(())
    } else {
        let inserted = collection
            .upsert_bulk(&points)
            .map_err(|e| Error::Loading(e.to_string()))?;
        stats.loaded += inserted as u64;
        Ok(())
    }
}

/// Loads points in continue-on-error mode: tries a bulk upsert first, and on
/// failure retries point-by-point, recording per-point successes and failures.
fn upsert_points_lenient(
    collection: &velesdb_core::VectorCollection,
    points: Vec<velesdb_core::Point>,
    stats: &mut MigrationStats,
) {
    match collection.upsert_bulk(&points) {
        Ok(inserted) => {
            stats.loaded += inserted as u64;
        }
        Err(error) => {
            warn!(
                "Bulk load failed for batch {}; falling back to point-by-point: {}",
                stats.batches, error
            );
            for point in points {
                match collection.upsert(std::iter::once(point)) {
                    Ok(()) => stats.loaded += 1,
                    Err(load_error) => {
                        stats.failed += 1;
                        warn!("Failed to load point in fallback path: {}", load_error);
                    }
                }
            }
        }
    }
}
