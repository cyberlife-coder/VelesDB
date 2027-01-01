//! Shared helpers for agent memory subsystems (EPIC-010).
//!
//! Extracts common patterns used by `SemanticMemory`, `EpisodicMemory`, and
//! `ProceduralMemory` to avoid code duplication across the three modules. All
//! three have adopted these helpers for their relation, TTL, and
//! serialization plumbing; tests here cover the helpers directly, and the
//! per-kind `*_tests.rs` suites cover them again through each public API.

use crate::collection::{Collection, RowSelection};
use crate::observer::QueryOperationKind;
use crate::{Database, DistanceMetric, Error, Point};
use parking_lot::RwLock;
use std::collections::HashSet;

use super::error::AgentMemoryError;

/// Canonical durable TTL payload key — re-exported from [`crate::collection::expiry`].
///
/// Written by the `*_with_ttl` store paths so a TTL survives a process
/// restart: the in-memory [`MemoryTtl`](super::ttl::MemoryTtl) map is just a
/// cache rebuilt from this field at subsystem construction. Payloads without
/// this key (or with a non-u64 value) have no TTL.
///
/// The key is namespaced (`_veles_` prefix) so a user metadata field named
/// `expires_at` — a common business field — is never interpreted as a TTL.
pub(super) use crate::collection::expiry::EXPIRES_AT_KEY;

/// Looks up a `Collection` by name, returning an `AgentMemoryError` if absent.
pub(super) fn get_collection(db: &Database, name: &str) -> Result<Collection, AgentMemoryError> {
    db.get_vector_collection(name)
        .map(|vc| vc.inner)
        .or_else(|| db.get_graph_collection(name).map(|gc| gc.inner))
        .or_else(|| db.get_metadata_collection(name).map(|mc| mc.inner))
        .ok_or_else(|| AgentMemoryError::CollectionError("Collection not found".to_string()))
}

/// Consults the database's read gate for `collection_name` before a memory
/// read that cannot carry a scope filter: a denial fails the call, and a
/// scope filter refuses it rather than run unscoped — the same fail-closed
/// answer every other uncomposable read gives. `operation` is the read's
/// kind (`VectorSearch` for similarity recalls, `Select` for scans and
/// exports); with no observer this is a single `Option` check.
pub(super) fn authorize_memory_read(
    db: &Database,
    collection_name: &str,
    operation: QueryOperationKind,
    context: &str,
) -> Result<(), AgentMemoryError> {
    let scope = db
        .authorize_read(collection_name, operation, None, None)
        .map_err(AgentMemoryError::DatabaseError)?;
    if scope.is_some() {
        return Err(AgentMemoryError::DatabaseError(Error::Config(format!(
            "scope narrowing is not supported for {context}"
        ))));
    }
    Ok(())
}

/// Validates that `actual` matches the `expected` embedding dimension.
pub(super) fn validate_dimension(expected: usize, actual: usize) -> Result<(), AgentMemoryError> {
    if actual != expected {
        return Err(AgentMemoryError::DimensionMismatch { expected, actual });
    }
    Ok(())
}

/// What opening a memory collection does when the collection is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OnMissing {
    /// Create it, with cosine distance: the write path.
    Create,
    /// Refuse with [`AgentMemoryError::NotFound`]: the read path, which must
    /// not write (`AgentMemory::open_existing`).
    Refuse,
}

/// Opens an existing collection, verifying that its dimension matches and
/// returning it; an absent one is created with `dimension` and cosine
/// distance, or refused, as `on_missing` says.
pub(super) fn open_collection(
    db: &Database,
    collection_name: &str,
    dimension: usize,
    on_missing: OnMissing,
) -> Result<usize, AgentMemoryError> {
    match (db.find_vector_collection(collection_name), on_missing) {
        (Ok(collection), _) => {
            let expected = collection.config().dimension;
            if expected == dimension {
                return Ok(dimension);
            }
            let actual = dimension;
            Err(AgentMemoryError::DimensionMismatch { expected, actual })
        }
        (Err(Error::CollectionNotFound(_)), OnMissing::Create) => {
            db.create_collection(collection_name, dimension, DistanceMetric::Cosine)?;
            Ok(dimension)
        }
        (Err(Error::CollectionNotFound(name)), OnMissing::Refuse) => {
            let absent = format!("memory collection '{name}'");
            Err(AgentMemoryError::NotFound(absent))
        }
        (Err(in_use), _) => Err(in_use.into()),
    }
}

/// Loads all IDs from an existing collection into a `HashSet`.
pub(super) fn load_stored_ids(db: &Database, collection_name: &str) -> HashSet<u64> {
    db.get_vector_collection(collection_name)
        .map(|c| c.all_ids().into_iter().collect())
        .unwrap_or_default()
}

/// Removes all existing points from a collection.
pub(super) fn clear_collection(collection: &Collection) -> Result<(), AgentMemoryError> {
    // Every stored id, so nothing is left behind (`all_ids` lists rows only).
    let existing_ids = collection.stored_ids();
    if !existing_ids.is_empty() {
        collection_result(collection.delete(&existing_ids))?;
    }
    Ok(())
}

/// Clears and rebuilds `stored_ids` from a set of deserialized points.
pub(super) fn rebuild_stored_ids(stored_ids: &RwLock<HashSet<u64>>, points: &[Point]) {
    let mut ids = stored_ids.write();
    ids.clear();
    for point in points {
        ids.insert(point.id);
    }
}

/// Snapshot payload: memory points plus the relation edges between them.
///
/// Older snapshots were a bare `Vec<Point>` JSON array; `deserialize` keeps
/// reading those (no edges). New snapshots serialize this envelope so
/// relations survive a serialize → restore round-trip.
#[derive(serde::Serialize, serde::Deserialize)]
struct MemorySnapshot {
    points: Vec<Point>,
    #[serde(default)]
    edges: Vec<crate::collection::graph::GraphEdge>,
}

/// Serializes points (and the relation edges connecting them) from a
/// collection using the given ID set.
pub(super) fn serialize_points(
    collection: &Collection,
    ids: &[u64],
) -> Result<Vec<u8>, AgentMemoryError> {
    // Expired-but-not-yet-swept points too, so a restore + auto_expire can
    // still reclaim them; whole, since a restore writes them back.
    let points = collection_result(collection.try_get_raw(ids))?;
    let points: Vec<_> = points.into_iter().flatten().collect();
    let id_set: HashSet<u64> = points.iter().map(|p| p.id).collect();
    // Only edges whose BOTH endpoints are part of the snapshot are
    // meaningful after a restore.
    let edges: Vec<_> = collection
        .get_all_edges()
        .into_iter()
        .filter(|e| id_set.contains(&e.source()) && id_set.contains(&e.target()))
        .collect();
    serde_json::to_vec(&MemorySnapshot { points, edges })
        .map_err(|e| AgentMemoryError::IoError(e.to_string()))
}

/// Deserializes a snapshot and replaces the collection contents — points AND
/// relation edges (the clear's delete-cascade removes the previous edges).
///
/// Returns the deserialized points so callers can rebuild their own indexes.
pub(super) fn deserialize_into_collection(
    data: &[u8],
    collection: &Collection,
) -> Result<Option<Vec<Point>>, AgentMemoryError> {
    if data.is_empty() {
        return Ok(None);
    }

    let snapshot: MemorySnapshot = serde_json::from_slice(data)
        .or_else(|_| {
            // Backward compatibility: pre-graph snapshots are a bare array.
            serde_json::from_slice::<Vec<Point>>(data).map(|points| MemorySnapshot {
                points,
                edges: Vec::new(),
            })
        })
        .map_err(|e| AgentMemoryError::IoError(e.to_string()))?;

    clear_collection(collection)?;
    upsert_points(collection, snapshot.points.clone())?;
    if !snapshot.edges.is_empty() {
        collection_result(collection.add_edges_batch(snapshot.edges))?;
    }

    Ok(Some(snapshot.points))
}

/// Deletes points by ID from a collection.
pub(super) fn delete_from_collection(
    collection: &Collection,
    ids: &[u64],
) -> Result<(), AgentMemoryError> {
    collection_result(collection.delete(ids))
}

/// Upserts points into a collection.
pub(super) fn upsert_points(
    collection: &Collection,
    points: Vec<Point>,
) -> Result<(), AgentMemoryError> {
    collection_result(collection.upsert(points))
}

/// A collection's answer, its refusal reported as the memory API reports it.
pub(super) fn collection_result<T>(result: crate::Result<T>) -> Result<T, AgentMemoryError> {
    result.map_err(|error| AgentMemoryError::CollectionError(error.to_string()))
}

/// Searches a collection by vector similarity at `quality`; `None` keeps the
/// collection's own runtime quality.
pub(super) fn search_collection(
    collection: &Collection,
    query: &[f32],
    k: usize,
    quality: Option<crate::SearchQuality>,
) -> Result<Vec<crate::SearchResult>, AgentMemoryError> {
    collection_result(match quality {
        Some(quality) => collection.search_with_quality(query, k, quality),
        None => collection.search(query, k),
    })
}

/// Deletes a point by ID, removes it from the `stored_ids` tracking set, and
/// clears its TTL entry.
///
/// This is the common delete pattern shared by `SemanticMemory` and
/// `ProceduralMemory`. `EpisodicMemory` has additional temporal-index cleanup.
pub(super) fn delete_tracked_point(
    db: &Database,
    collection_name: &str,
    id: u64,
    stored_ids: &RwLock<HashSet<u64>>,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
) -> Result<(), AgentMemoryError> {
    let collection = get_collection(db, collection_name)?;
    delete_from_collection(&collection, &[id])?;
    stored_ids.write().remove(&id);
    ttl.remove(kind, id);
    Ok(())
}

/// Serializes all tracked points from a collection using the `stored_ids` set.
///
/// Shared by `SemanticMemory` and `ProceduralMemory`.
/// `EpisodicMemory` uses temporal-index IDs instead.
pub(super) fn serialize_tracked_points(
    db: &Database,
    collection_name: &str,
    stored_ids: &RwLock<HashSet<u64>>,
) -> Result<Vec<u8>, AgentMemoryError> {
    authorize_memory_read(
        db,
        collection_name,
        QueryOperationKind::Select,
        "memory serialization",
    )?;
    let collection = get_collection(db, collection_name)?;
    let all_ids: Vec<u64> = stored_ids.read().iter().copied().collect();
    serialize_points(&collection, &all_ids)
}

/// Replaces collection contents from serialized bytes and rebuilds the
/// `stored_ids` tracking set.
///
/// Shared by `SemanticMemory` and `ProceduralMemory`.
/// `EpisodicMemory` rebuilds its temporal index instead.
pub(super) fn deserialize_tracked_points(
    db: &Database,
    collection_name: &str,
    data: &[u8],
    stored_ids: &RwLock<HashSet<u64>>,
) -> Result<(), AgentMemoryError> {
    let collection = get_collection(db, collection_name)?;
    if let Some(points) = deserialize_into_collection(data, &collection)? {
        rebuild_stored_ids(stored_ids, &points);
    }
    Ok(())
}

/// Asks the read gate, validates the query embedding, searches the
/// collection, and filters out expired results.
///
/// This is the common search preamble shared by `SemanticMemory::query`,
/// `EpisodicMemory::recall_similar`, and `ProceduralMemory::recall`. Each
/// caller then maps the returned `SearchResult` items into its own return
/// type.
pub(super) fn search_filtered(
    db: &Database,
    collection_name: &str,
    dimension: usize,
    query_embedding: &[f32],
    k: usize,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
) -> Result<Vec<crate::SearchResult>, AgentMemoryError> {
    authorize_memory_read(
        db,
        collection_name,
        QueryOperationKind::VectorSearch,
        "memory similarity recalls",
    )?;
    validate_dimension(dimension, query_embedding.len())?;
    let collection = super::result_ceiling::admitted(db, collection_name, k)?;
    search_live(&collection, query_embedding, k, ttl, kind, None)
}

/// The top `k` live points of `collection` at `quality` (`None` keeps the
/// collection's runtime quality). The caller has already validated the
/// dimension.
pub(super) fn search_live(
    collection: &Collection,
    query_embedding: &[f32],
    k: usize,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
    quality: Option<crate::SearchQuality>,
) -> Result<Vec<crate::SearchResult>, AgentMemoryError> {
    // Over-fetch so that expired-but-not-yet-deleted points evicted by the
    // post-search TTL filter do not shrink the result set below `k`. Expired
    // ids occupy at most `expired_count` of the top-k slots, so fetching
    // `k + expired_count` and then filtering guarantees up to `k` live results.
    // Scoped to `kind` so another subsystem's expired entries do not inflate
    // the over-fetch.
    let fetch_k = k.saturating_add(ttl.expired_count(kind));
    let results = search_collection(collection, query_embedding, fetch_k, quality)?;
    Ok(results
        .into_iter()
        .filter(|r| !ttl.is_expired(kind, r.point.id))
        .take(k)
        .collect())
}

/// Validates a count-prefixed binary buffer and returns the entry count.
///
/// The expected format is `[count: u64 LE][entries: count * entry_size bytes]`.
/// Returns `None` if the buffer is too small, the count cannot be read, or the
/// total length does not match the declared count.
///
/// Used by `TemporalIndex::deserialize` (16-byte entries) and
/// `MemoryTtl::deserialize` (25-byte entries).
pub(super) fn validate_binary_header(data: &[u8], entry_size: usize) -> Option<usize> {
    if data.len() < 8 {
        return None;
    }
    // Checked, not `as`: on a 32-bit target (wasm32) a forged count such as
    // `(1 << 32) + 1` would truncate to `1` before any bound below ran, and a
    // one-entry payload would then be accepted under a header that lies.
    let count = usize::try_from(u64::from_le_bytes(data[0..8].try_into().ok()?)).ok()?;
    let payload = data.len() - 8;
    // Untrusted `count`: bound it against the actual payload first so the
    // `count * entry_size` below cannot wrap on a 32-bit target and produce a
    // total that spuriously equals `data.len()`.
    if entry_size == 0 || count > payload / entry_size {
        return None;
    }
    let total = 8usize.checked_add(count.checked_mul(entry_size)?)?;
    if data.len() != total {
        return None;
    }
    Some(count)
}

/// Initializes the common fields shared by `SemanticMemory` and `ProceduralMemory`.
///
/// Opens or creates the backing collection, resolves the actual dimension,
/// and loads the set of stored point IDs. Returns a tuple of
/// `(collection_name, actual_dimension, stored_ids)` ready for struct
/// construction.
pub(super) fn init_tracked_memory(
    db: &Database,
    collection_name: &str,
    dimension: usize,
    on_missing: OnMissing,
) -> Result<(String, usize, RwLock<HashSet<u64>>), AgentMemoryError> {
    let name = collection_name.to_string();
    let actual_dimension = open_collection(db, &name, dimension, on_missing)?;
    let stored_ids = RwLock::new(load_stored_ids(db, &name));
    Ok((name, actual_dimension, stored_ids))
}

/// Validates an optional embedding dimension and returns a concrete vector.
///
/// If `embedding` is `Some`, validates that its length matches `dimension`
/// and returns a clone. If `None`, returns a zero-vector of the given
/// dimension. This is the common setup shared by `EpisodicMemory::record`
/// and `ProceduralMemory::learn`.
pub(super) fn resolve_embedding(
    dimension: usize,
    embedding: Option<&[f32]>,
) -> Result<Vec<f32>, AgentMemoryError> {
    if let Some(emb) = embedding {
        validate_dimension(dimension, emb.len())?;
    }
    Ok(embedding.map_or_else(|| vec![0.0; dimension], <[f32]>::to_vec))
}

/// Inserts the durable [`EXPIRES_AT_KEY`] into a JSON object payload.
///
/// No-op when `expires_at` is `None` or the payload is not a JSON object
/// (the `*_with_ttl` callers always build object payloads).
pub(super) fn attach_expiry(payload: &mut serde_json::Value, expires_at: Option<u64>) {
    if let (Some(expiry), Some(obj)) = (expires_at, payload.as_object_mut()) {
        obj.insert(EXPIRES_AT_KEY.to_string(), serde_json::Value::from(expiry));
    }
}

/// Verifies that a memory id refers to a live (non-expired, existing) point.
///
/// Expired-but-not-yet-swept entries are invisible on every read surface;
/// write surfaces (TTL refresh, relate) must reject them the same way.
fn ensure_live(
    collection: &Collection,
    subsystem: &MemorySubsystem<'_>,
    id: u64,
) -> Result<(), AgentMemoryError> {
    subsystem.refuse_expired(id)?;
    let read = collection_result(collection.try_get(&[id]))?;
    if read.iter().flatten().next().is_none() {
        return Err(subsystem.not_found(id));
    }
    Ok(())
}

/// Decides what an edge already sitting on the derived id MEANS.
///
/// Two cases, and they must not be confused. The same triple is this call's
/// idempotent answer — return the id that is already there. A different triple
/// is a 64-bit FNV-1a collision, and it is REPORTED rather than absorbed:
/// returning the colliding edge's id would answer a relation nobody asked for,
/// and dropping the write would lose one. A named failure beats both.
fn resolve_existing_edge(
    existing: &crate::collection::graph::GraphEdge,
    edge_id: u64,
    endpoints: (u64, u64),
    rel_type: &str,
) -> Result<u64, AgentMemoryError> {
    let (from_id, to_id) = endpoints;
    if existing.source() == from_id && existing.target() == to_id && existing.label() == rel_type {
        return Ok(edge_id);
    }
    Err(AgentMemoryError::CollectionError(format!(
        "edge id {edge_id} derived from ({from_id}, {rel_type}, {to_id}) is already held by \
         ({}, {}, {}) — a hash collision, not a duplicate relation",
        existing.source(),
        existing.label(),
        existing.target(),
    )))
}

/// Adds a relation edge between two memory points, deriving its id from the
/// triple with [`crate::wire::hash_edge_id`] — the derivation `VelesQL` DML
/// (`database/dml_executor.rs`) and the WASM engine (`graph_store.rs`) already
/// use, so one logical edge carries one id in every `VelesDB` engine.
///
/// **That derivation IS the idempotence `relate` publishes.** The same
/// `(from, relation, to)` computes the same id, and the edge store already
/// refuses a duplicate id inside the `edge_ids` write guard it holds across
/// its whole check-and-insert. So there is no scan of the source node's
/// out-edges, no second index to maintain, and — decisively — no window
/// between a lookup and the write: the atomicity is the one the store already
/// guarantees. A per-call scan could not have been made atomic here at all,
/// since nothing in this module can hold the store's locks.
///
/// # Errors
///
/// Returns `NotFound` when an endpoint was deleted concurrently, and
/// `CollectionError` when the derived id is already held by a DIFFERENT
/// triple — see [`resolve_existing_edge`].
pub(super) fn add_relation_edge(
    collection: &Collection,
    endpoints: (u64, u64),
    rel_type: &str,
    properties: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<u64, AgentMemoryError> {
    let (from_id, to_id) = endpoints;
    let edge_id = crate::wire::hash_edge_id(from_id, to_id, rel_type);
    // Already there: answer with the same id and write nothing — not even a
    // WAL entry for an edge the store would refuse a line later.
    if let Some(existing) = collection.get_edge(edge_id) {
        return resolve_existing_edge(&existing, edge_id, endpoints, rel_type);
    }
    let mut edge = collection_result(crate::collection::graph::GraphEdge::new(
        edge_id, from_id, to_id, rel_type,
    ))?;
    if let Some(props) = properties {
        let map: std::collections::HashMap<String, serde_json::Value> =
            props.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        edge = edge.with_properties(map);
    }
    match collection.add_edge(edge) {
        Ok(()) => Ok(edge_id),
        // A concurrent writer won the insert between the read above and this
        // one. Whoever won holds the SAME derived id, so re-read and let the
        // triple decide — that is what makes two simultaneous identical
        // `relate` calls both answer the one edge instead of writing two.
        Err(crate::error::Error::EdgeExists(_)) => collection.get_edge(edge_id).map_or_else(
            // Removed again between the refusal and this read: nothing was
            // written and nothing survives, the same outcome as an endpoint
            // deleted mid-write.
            || {
                Err(AgentMemoryError::NotFound(format!(
                    "the relation ({from_id}, {rel_type}, {to_id}) was removed while being written"
                )))
            },
            |existing| resolve_existing_edge(&existing, edge_id, endpoints, rel_type),
        ),
        // The endpoint was deleted between `ensure_live` and this write
        // (the same check-then-add race `verify_relation_endpoints`
        // compensates for after a successful write) — surface the same
        // `NotFound` contract, not a generic `CollectionError`/Internal.
        Err(crate::error::Error::NodeNotFound(id)) => Err(AgentMemoryError::NotFound(format!(
            "a relation endpoint ({id}) was deleted concurrently"
        ))),
        Err(e) => Err(AgentMemoryError::CollectionError(e.to_string())),
    }
}

/// Compensates the `relate()` check-then-add window: when an endpoint was
/// deleted between `ensure_live` and the edge write, the cascade may have
/// already run — remove the freshly written edge instead of leaving it
/// dangling forever.
pub(super) fn verify_relation_endpoints(
    collection: &Collection,
    edge_id: u64,
    endpoints: (u64, u64),
) -> Result<(), AgentMemoryError> {
    let (from_id, to_id) = endpoints;
    let alive = collection.get(&[from_id, to_id]);
    if alive.iter().flatten().count() == 2 {
        return Ok(());
    }
    if let Err(e) = collection.try_remove_edge(edge_id) {
        tracing::warn!("edge {edge_id} is left without one of its endpoints: {e}");
    }
    Err(AgentMemoryError::NotFound(format!(
        "a relation endpoint ({from_id} or {to_id}) was deleted concurrently"
    )))
}

/// Durably sets (or refreshes) the TTL of an existing memory point.
///
/// Unlike `MemoryTtl::set_ttl` (in-memory map only, lost on restart), this
/// persists the expiry as the reserved [`EXPIRES_AT_KEY`] payload field and
/// then updates the in-memory map, so the TTL survives a restart (it is
/// rebuilt by [`rebuild_ttl_from_payloads`]). Every other field of the
/// payload stays as the last write left it, and the vector is not rewritten.
///
/// A `ttl_seconds` of 0 expires the entry immediately; its storage is
/// reclaimed by the next `auto_expire` sweep. Expired entries are invisible
/// on every read surface and cannot be resurrected here: refreshing an
/// already-expired id returns `NotFound`, mirroring `update_metadata`.
///
/// # Errors
///
/// As [`MemorySubsystem::set_fields`].
pub(super) fn set_ttl_durable(
    db: &Database,
    collection_name: &str,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
    id: u64,
    ttl_seconds: u64,
) -> Result<(), AgentMemoryError> {
    let subsystem = MemorySubsystem {
        db,
        collection_name,
        ttl,
        kind,
    };
    let expires_at = super::ttl::MemoryTtl::now().saturating_add(ttl_seconds);
    let expiry = (EXPIRES_AT_KEY.to_string(), expires_at.into());
    subsystem.set_fields(id, &serde_json::Map::from_iter([expiry]))?;
    ttl.set_expiry(kind, id, expires_at);
    Ok(())
}

/// Rebuilds the in-memory TTL map for `kind` from persisted point payloads.
///
/// Called eagerly at subsystem construction (same pattern and cost class as
/// the episodic temporal-index rebuild) so that after a restart, `is_expired`,
/// `expired_count`, and `auto_expire` all see the durable TTLs again. Points
/// without an [`EXPIRES_AT_KEY`] payload field have no TTL.
///
/// # Errors
///
/// Returns an error when the collection cannot be resolved, or a payload
/// cannot be read: its point's TTL would be lost.
pub(super) fn rebuild_ttl_from_payloads(
    db: &Database,
    collection_name: &str,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
) -> Result<(), AgentMemoryError> {
    let collection = get_collection(db, collection_name)?;
    let all_ids = collection.all_ids();
    let points = collection_result(collection.rows_to_index(&all_ids))?;
    for point in points.into_iter().flatten() {
        let expiry = point
            .payload
            .as_ref()
            .and_then(|p| p.get(EXPIRES_AT_KEY))
            .and_then(serde_json::Value::as_u64);
        if let Some(expires_at) = expiry {
            ttl.set_expiry(kind, point.id, expires_at);
        }
    }
    Ok(())
}

/// Executes a `VelesQL` query string against a named collection.
///
/// Resolves the collection from the database by name, delegates to
/// `Collection::execute_query_str`, then filters out TTL-expired points so the
/// `VelesQL` bridge has the same read semantics as the native query APIs
/// (expired-but-not-yet-deleted entries are invisible on every read surface).
///
/// # Errors
///
/// Returns `AgentMemoryError::CollectionError` if the collection is not found,
/// or `AgentMemoryError::DatabaseError` if the query fails to parse or execute.
pub(super) fn execute_velesql(
    db: &Database,
    collection_name: &str,
    sql: &str,
    params: &std::collections::HashMap<String, serde_json::Value>,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
) -> Result<Vec<crate::SearchResult>, AgentMemoryError> {
    authorize_memory_read(
        db,
        collection_name,
        QueryOperationKind::Select,
        "memory VelesQL reads",
    )?;
    let collection = get_collection(db, collection_name)?;
    let results = collection
        .execute_query_str(sql, params)
        .map_err(AgentMemoryError::DatabaseError)?;
    Ok(results
        .into_iter()
        .filter(|r| !ttl.is_expired(kind, r.point.id))
        .collect())
}

/// Borrowed handle to a memory subsystem's storage and TTL state.
///
/// Bundles the per-subsystem context — database, collection name, TTL map,
/// [`MemoryKind`](super::ttl::MemoryKind), and edge-ID allocator — so the
/// relation helpers keep small signatures.
pub(super) struct MemorySubsystem<'a> {
    pub db: &'a Database,
    pub collection_name: &'a str,
    pub ttl: &'a super::ttl::MemoryTtl,
    pub kind: super::ttl::MemoryKind,
}

impl MemorySubsystem<'_> {
    /// Sets `fields` in the payload of the live memory `id`. Its other fields
    /// stay as the last write left them, one that lands meanwhile included,
    /// and its vector is not rewritten (`Collection::set_row_fields`).
    ///
    /// # Errors
    ///
    /// `NotFound` when no live memory has this id, or `CollectionError` when
    /// the collection cannot be resolved, the stored payload is not a JSON
    /// object, or the write fails.
    pub fn set_fields(
        &self,
        id: u64,
        fields: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), AgentMemoryError> {
        let collection = get_collection(self.db, self.collection_name)?;
        self.refuse_expired(id)?;
        if collection_result(collection.set_row_fields(&RowSelection::one(id), fields))? {
            Ok(())
        } else {
            Err(self.not_found(id))
        }
    }

    /// Gives the live memory `id` the payload `compute` makes of the one it
    /// holds. `compute` may run the caller's code, so it runs with no lock
    /// held, and again, on the memory as it then is, each time another write
    /// changed it meanwhile: each round means that one such write was made,
    /// so there is no limit to them.
    ///
    /// # Errors
    ///
    /// As [`Self::set_fields`], and `compute`'s.
    pub fn recompute(
        &self,
        id: u64,
        compute: impl Fn(Option<&serde_json::Value>) -> Result<serde_json::Value, AgentMemoryError>,
    ) -> Result<(), AgentMemoryError> {
        let collection = get_collection(self.db, self.collection_name)?;
        loop {
            self.refuse_expired(id)?;
            let seen = collection_result(collection.see_row(id))?;
            let seen = seen.ok_or_else(|| self.not_found(id))?;
            let payload = compute(seen.payload())?;
            if collection_result(collection.replace_seen(seen, payload))? {
                return Ok(());
            }
        }
    }

    fn refuse_expired(&self, id: u64) -> Result<(), AgentMemoryError> {
        if self.ttl.is_expired(self.kind, id) {
            return Err(AgentMemoryError::NotFound(format!(
                "memory id {id} is expired in {}",
                self.collection_name
            )));
        }
        Ok(())
    }

    fn not_found(&self, id: u64) -> AgentMemoryError {
        let name = self.collection_name;
        AgentMemoryError::NotFound(format!("memory id {id} not found in {name}"))
    }
}

/// Adds a durable relation edge between two live memory points.
///
/// This is the shared implementation for `SemanticMemory::relate`,
/// `EpisodicMemory::relate`, and `ProceduralMemory::relate`. The `kind`
/// parameter scopes liveness checks to the owning subsystem so an expired
/// semantic id never matches a live episodic id with the same number.
///
/// # Errors
///
/// Returns `NotFound` when either endpoint is missing or expired, or
/// `CollectionError` when the edge write fails.
pub(super) fn relate_memory_points(
    subsystem: &MemorySubsystem<'_>,
    from_id: u64,
    to_id: u64,
    rel_type: &str,
    properties: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<u64, AgentMemoryError> {
    let collection = get_collection(subsystem.db, subsystem.collection_name)?;
    for id in [from_id, to_id] {
        ensure_live(&collection, subsystem, id)?;
    }
    let edge_id = add_relation_edge(&collection, (from_id, to_id), rel_type, properties)?;
    // Close the check-then-add window: an endpoint deleted concurrently
    // (its cascade may have run before our edge landed) must not leave a
    // dangling, WAL-durable edge behind.
    verify_relation_endpoints(&collection, edge_id, (from_id, to_id))?;
    Ok(edge_id)
}

/// Drops edges whose far end — as picked out by `far_end` — is TTL-expired
/// in the given subsystem.
///
/// `far_end` is `GraphEdge::target` for an outgoing edge or `GraphEdge::source`
/// for an incoming one: the live endpoint is the one already known to the
/// caller, so the filter always guards the *other* side.
fn filter_live_far_end(
    edges: Vec<crate::collection::graph::GraphEdge>,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
    far_end: impl Fn(&crate::collection::graph::GraphEdge) -> u64,
) -> Vec<crate::collection::graph::GraphEdge> {
    edges
        .into_iter()
        .filter(|edge| !ttl.is_expired(kind, far_end(edge)))
        .collect()
}

/// Returns the outgoing relation edges of a memory point, filtering out edges
/// whose target is TTL-expired in the given subsystem.
///
/// Shared by `SemanticMemory::relations`, `EpisodicMemory::relations`, and
/// `ProceduralMemory::relations`.
///
/// # Errors
///
/// Returns `CollectionError` when the collection cannot be resolved.
pub(super) fn relations_of(
    db: &Database,
    collection_name: &str,
    id: u64,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
) -> Result<Vec<crate::collection::graph::GraphEdge>, AgentMemoryError> {
    authorize_memory_read(
        db,
        collection_name,
        QueryOperationKind::GraphTraversal,
        "memory relation reads",
    )?;
    let collection = get_collection(db, collection_name)?;
    Ok(filter_live_far_end(
        collection.get_outgoing_edges(id),
        ttl,
        kind,
        crate::collection::graph::GraphEdge::target,
    ))
}

/// Bounded twin of [`relations_of`] (#1820): resolves at most `cap` stored
/// edges — work and transient allocation O(cap), never O(degree) — and says
/// whether the point's total degree exceeded the scan.
///
/// The TTL filter runs on the scanned window only: an expired edge inside it
/// is dropped without scanning further, because the O(cap) bound is the
/// contract. `truncated` compares the TOTAL stored degree (read under the
/// same shard guard as the edges) against `cap`, so a caller can tell
/// "exactly `cap` edges" from "cut at `cap`" — the ambiguity the unbounded
/// accessor structurally cannot resolve.
///
/// # Errors
///
/// Returns `CollectionError` when the collection cannot be resolved.
pub(super) fn relations_of_bounded(
    db: &Database,
    collection_name: &str,
    id: u64,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
    cap: usize,
) -> Result<super::BoundedRelations, AgentMemoryError> {
    authorize_memory_read(
        db,
        collection_name,
        QueryOperationKind::GraphTraversal,
        "memory relation reads",
    )?;
    let collection = get_collection(db, collection_name)?;
    let (edges, total) = collection.get_outgoing_edges_bounded(id, cap);
    Ok(super::BoundedRelations {
        edges: filter_live_far_end(
            edges,
            ttl,
            kind,
            crate::collection::graph::GraphEdge::target,
        ),
        truncated: total > cap,
    })
}

/// Returns the incoming relation edges of a memory point, filtering out edges
/// whose source is TTL-expired in the given subsystem.
///
/// The mirror of [`relations_of`]: the queried endpoint is the live one, so
/// the TTL filter guards the *far* end — here `source()`, not `target()`.
/// Shared by `SemanticMemory::incoming_relations`,
/// `EpisodicMemory::incoming_relations`, and
/// `ProceduralMemory::incoming_relations`.
///
/// # Errors
///
/// Returns `CollectionError` when the collection cannot be resolved.
pub(super) fn incoming_relations_of(
    db: &Database,
    collection_name: &str,
    id: u64,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
) -> Result<Vec<crate::collection::graph::GraphEdge>, AgentMemoryError> {
    authorize_memory_read(
        db,
        collection_name,
        QueryOperationKind::GraphTraversal,
        "memory relation reads",
    )?;
    let collection = get_collection(db, collection_name)?;
    Ok(filter_live_far_end(
        collection.get_incoming_edges(id),
        ttl,
        kind,
        crate::collection::graph::GraphEdge::source,
    ))
}

/// Bounded twin of [`incoming_relations_of`] — the incoming mirror of
/// [`relations_of_bounded`], with the same O(cap) scan contract and the same
/// window-only TTL filtering (here on `source()`, the far end of an incoming
/// edge).
///
/// # Errors
///
/// Returns `CollectionError` when the collection cannot be resolved.
pub(super) fn incoming_relations_of_bounded(
    db: &Database,
    collection_name: &str,
    id: u64,
    ttl: &super::ttl::MemoryTtl,
    kind: super::ttl::MemoryKind,
    cap: usize,
) -> Result<super::BoundedRelations, AgentMemoryError> {
    authorize_memory_read(
        db,
        collection_name,
        QueryOperationKind::GraphTraversal,
        "memory relation reads",
    )?;
    let collection = get_collection(db, collection_name)?;
    let (edges, total) = collection.get_incoming_edges_bounded(id, cap);
    Ok(super::BoundedRelations {
        edges: filter_live_far_end(
            edges,
            ttl,
            kind,
            crate::collection::graph::GraphEdge::source,
        ),
        truncated: total > cap,
    })
}

/// Removes a relation edge from a memory collection.
///
/// Returns `true` when the edge existed and was removed. Shared by
/// `SemanticMemory::unrelate`, `EpisodicMemory::unrelate`, and
/// `ProceduralMemory::unrelate`.
///
/// # Errors
///
/// Returns `CollectionError` when the collection cannot be resolved or the
/// removal failed, which leaves the edge in place.
pub(super) fn unrelate_edge(
    db: &Database,
    collection_name: &str,
    edge_id: u64,
) -> Result<bool, AgentMemoryError> {
    let collection = get_collection(db, collection_name)?;
    collection
        .try_remove_edge(edge_id)
        .map_err(|e| AgentMemoryError::CollectionError(e.to_string()))
}

#[cfg(test)]
#[path = "memory_helpers_tests.rs"]
mod tests;
