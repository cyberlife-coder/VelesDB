//! Semantic Memory - Long-term knowledge storage (US-002)
//!
//! Stores facts and knowledge as vectors with similarity search.
//! Each fact has an ID, content text, embedding vector, and optional metadata.

use serde_json::{Map, Value};
use std::sync::Arc;

use super::error::AgentMemoryError;
use super::memory_store::{
    attach_expiry, collection_result, expiry_after, MemoryStore, OnMissing, Page,
};
use crate::collection::{Collection, Untold};
use crate::expiry::EXPIRES_AT_KEY;
use crate::observer::QueryOperationKind;
use crate::{Database, Point, SearchQuality, SearchResult};

#[path = "semantic_memory_relations.rs"]
mod semantic_memory_relations;

/// Long-term semantic memory for storing knowledge facts with vector similarity search.
///
/// Each fact is stored as an embedding vector with associated text content.
/// Supports TTL-based expiration and snapshot serialization.
///
/// A fact is a row of the collection [`Self::collection_name`], and its
/// expiry a field of that row: two views of one database, or a `VelesQL`
/// statement over the collection, see the same facts.
pub struct SemanticMemory {
    pub(super) store: MemoryStore,
}

/// A query's answer: each fact's id, its score and its content.
type Facts = Vec<(u64, f32, String)>;

impl SemanticMemory {
    pub(super) const COLLECTION_NAME: &'static str = "_semantic_memory";

    /// Creates or opens semantic memory.
    ///
    /// # Errors
    ///
    /// Returns an error when collection creation/opening fails or dimensions mismatch.
    pub fn new_from_db(db: Arc<Database>, dimension: usize) -> Result<Self, AgentMemoryError> {
        Self::open(db, dimension, OnMissing::Create)
    }

    /// Opens the collection, creating or refusing it when absent as
    /// `on_missing` says.
    pub(super) fn open(
        db: Arc<Database>,
        dimension: usize,
        on_missing: OnMissing,
    ) -> Result<Self, AgentMemoryError> {
        let store = MemoryStore::open(db, Self::COLLECTION_NAME, dimension, on_missing, &[])?;
        Ok(Self { store })
    }

    /// Returns the name of the underlying `VelesDB` collection.
    #[must_use]
    pub fn collection_name(&self) -> &str {
        self.store.name()
    }

    /// Returns the embedding dimension for this collection.
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.store.dimension()
    }

    /// Ensures a secondary index exists on `field` so filtered recall takes the
    /// indexed bitmap prefilter instead of a linear post-filter scan.
    ///
    /// Idempotent and cheap to call on every filtered query: when the index is
    /// already present this is a single `has_secondary_index` read. The first
    /// call backfills existing payloads and records `field` in the persisted
    /// `indexed_fields` authority (so the index is rebuilt on the next `open`,
    /// not silently lost); subsequent upserts maintain it incrementally.
    ///
    /// # Errors
    ///
    /// Returns an error when the collection is missing or persisting the index
    /// authority fails.
    pub fn ensure_index(&self, field: &str) -> Result<(), AgentMemoryError> {
        let collection = self.store.collection()?;
        if !collection.has_secondary_index(field) {
            collection_result(collection.create_index(field))?;
        }
        Ok(())
    }

    /// Stores a semantic memory point.
    ///
    /// # Errors
    ///
    /// Returns an error when embedding dimension is invalid, collection access fails,
    /// or persistence fails.
    pub fn store(&self, id: u64, content: &str, embedding: &[f32]) -> Result<(), AgentMemoryError> {
        self.store_internal(id, content, embedding, None, None)
    }

    /// Stores a semantic memory point with additional metadata fields.
    ///
    /// `content` always wins: if `metadata` contains a `"content"` key, it is
    /// overwritten by the `content` parameter. The reserved system key
    /// `_veles_expires_at` (durable TTL, see [`Self::store_with_ttl`]) is
    /// likewise stripped from `metadata`; a plain `expires_at` key is ordinary
    /// business metadata and is stored verbatim.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::store`].
    pub fn store_with_metadata(
        &self,
        id: u64,
        content: &str,
        embedding: &[f32],
        metadata: &Map<String, Value>,
    ) -> Result<(), AgentMemoryError> {
        self.store_internal(id, content, embedding, Some(metadata), None)
    }

    /// Updates payload fields of an existing fact without changing its embedding.
    ///
    /// Any key in
    /// `updates` is merged into the existing payload; `content` may be updated
    /// through this method, but the vector is left untouched. The reserved
    /// system key `_veles_expires_at` (durable TTL) is ignored in `updates`
    /// and preserved from the existing payload, as is every key another
    /// write sets in it meanwhile.
    ///
    /// # Errors
    ///
    /// Returns [`AgentMemoryError::NotFound`] when the id is unknown or expired.
    /// Returns other errors when collection access or persistence fails.
    pub fn update_metadata(
        &self,
        id: u64,
        updates: &Map<String, Value>,
    ) -> Result<(), AgentMemoryError> {
        let mut fields = updates.clone();
        fields.remove(EXPIRES_AT_KEY);
        self.store.set_fields(id, &fields)
    }

    /// Shared store path. The expiry travels through the dedicated
    /// `expires_at` parameter (written under the reserved
    /// [`EXPIRES_AT_KEY`]), never through user `metadata`.
    fn store_internal(
        &self,
        id: u64,
        content: &str,
        embedding: &[f32],
        metadata: Option<&Map<String, Value>>,
        expires_at: Option<u64>,
    ) -> Result<(), AgentMemoryError> {
        self.store.check_dimension(embedding)?;
        let collection = self.store.collection()?;
        let mut stated = build_payload(content, metadata);
        attach_expiry(&mut stated, expires_at);
        let payload = |prior: Option<&Value>| {
            let mut payload = stated.clone();
            carry_forward_reserved_keys(prior, &mut payload);
            payload
        };
        collection_result(collection.upsert_over(id, embedding, &payload))
    }

    /// Stores a fact under `preferred_id`, or under a freshly allocated id when
    /// `preferred_id` is already taken, and returns the id actually used.
    ///
    /// [`Self::store`] upserts, so reusing an id silently overwrites the
    /// existing fact. Consolidation (which reuses the *episodic* id as the
    /// semantic id) must never clobber an unrelated semantic fact, so it relies
    /// on this collision-avoiding path instead. Of several calls made at once,
    /// through one memory or several, each gets an id of its own.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::store`].
    pub fn store_unique(
        &self,
        preferred_id: u64,
        content: &str,
        embedding: &[f32],
    ) -> Result<u64, AgentMemoryError> {
        self.store.check_dimension(embedding)?;
        let collection = self.store.collection()?;
        let fact = NewFact {
            content,
            embedding,
            expires_at: None,
        };
        let stored = store_free(&collection, preferred_id, &fact, &mut FreeIds::default());
        let (untold, stored) = collection_result(stored)?;
        untold.tell();
        Ok(stored.id)
    }

    /// Stores a semantic memory point and assigns a TTL.
    ///
    /// A `ttl_seconds` of `0` means "expire immediately": rather than persisting
    /// a live point that then occupies an index slot until the next
    /// `auto_expire`, the point is eagerly removed (and any pre-existing point
    /// for `id` deleted). The embedding is still dimension-validated so callers
    /// get the same error contract as a real store.
    ///
    /// The expiry is stored in the fact, under the reserved
    /// `_veles_expires_at` payload field (epoch seconds).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::store`].
    pub fn store_with_ttl(
        &self,
        id: u64,
        content: &str,
        embedding: &[f32],
        ttl_seconds: u64,
    ) -> Result<(), AgentMemoryError> {
        if ttl_seconds == 0 {
            self.store.check_dimension(embedding)?;
            return self.delete(id);
        }
        let expires_at = Some(expiry_after(ttl_seconds));
        self.store_internal(id, content, embedding, None, expires_at)
    }

    /// Sets when a fact expires: `ttl_seconds` from now, whatever it was. 0
    /// expires it at once.
    ///
    /// The expiry is stored in the fact, under the reserved
    /// `_veles_expires_at` payload field, and nothing else of it changes.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when no live fact has this `id`, or
    /// `CollectionError` when the write fails.
    pub fn set_ttl(&self, id: u64, ttl_seconds: u64) -> Result<(), AgentMemoryError> {
        self.store.set_ttl(id, ttl_seconds)
    }

    /// Relates two live facts with a typed, durable graph edge
    /// (`MATCH (a)-[:REL_TYPE]->(b)` becomes executable over this memory).
    ///
    /// Returns the allocated edge id. Edges are WAL-persisted and cascade
    /// away when either endpoint memory is deleted.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when either endpoint is missing or expired, or
    /// `CollectionError` when the edge write fails.
    pub fn relate(
        &self,
        from_id: u64,
        to_id: u64,
        rel_type: &str,
        properties: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<u64, AgentMemoryError> {
        self.store.relate(from_id, to_id, rel_type, properties)
    }

    /// Removes a relation edge created by [`Self::relate`].
    ///
    /// Returns `true` when the edge existed and was removed.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn unrelate(&self, edge_id: u64) -> Result<bool, AgentMemoryError> {
        self.store.unrelate(edge_id)
    }

    /// Queries semantic memory by vector similarity.
    ///
    /// # Errors
    ///
    /// Returns an error when embedding dimension is invalid, collection access fails,
    /// or vector search fails, and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when `k`
    /// is above the `Database`'s `search.max_results`.
    pub fn query(
        &self,
        query_embedding: &[f32],
        k: usize,
    ) -> Result<Vec<(u64, f32, String)>, AgentMemoryError> {
        self.store.search(query_embedding, k, None).map(facts)
    }

    /// [`Self::query`] at an explicit [`SearchQuality`]
    /// instead of the collection's runtime quality.
    ///
    /// # Errors
    ///
    /// Returns an error when embedding dimension is invalid, collection access
    /// fails, or vector search fails (for example `Perfect` over a collection
    /// larger than the exhaustive-scan guard), and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when `k`
    /// is above the `Database`'s `search.max_results`.
    pub fn query_with_quality(
        &self,
        query_embedding: &[f32],
        k: usize,
        quality: SearchQuality,
    ) -> Result<Vec<(u64, f32, String)>, AgentMemoryError> {
        let found = self.store.search(query_embedding, k, Some(quality));
        found.map(facts)
    }

    /// Queries semantic memory with a payload filter and optional offset pagination.
    ///
    /// Results are ranked by vector similarity among the live facts that hold
    /// every key-value pair of `filter`, and the first `offset` of them are
    /// skipped. Fewer than `k` come back only when no more match. An index on
    /// a field of `filter` ([`Self::ensure_index`]) narrows the search.
    ///
    /// # Errors
    ///
    /// Returns an error when embedding dimension is invalid or collection access fails,
    /// and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when `k`
    /// is above the `Database`'s `search.max_results`.
    pub fn query_filtered(
        &self,
        query_embedding: &[f32],
        k: usize,
        filter: &Map<String, Value>,
        offset: usize,
    ) -> Result<Vec<(u64, f32, String)>, AgentMemoryError> {
        self.query_among(query_embedding, Page { k, offset }, None, filter, true)
    }

    /// [`Self::query_filtered`] at an explicit
    /// [`SearchQuality`] instead of the collection's
    /// runtime quality.
    ///
    /// # Errors
    ///
    /// As [`Self::query_with_quality`].
    pub fn query_filtered_with_quality(
        &self,
        query_embedding: &[f32],
        k: usize,
        filter: &Map<String, Value>,
        offset: usize,
        quality: SearchQuality,
    ) -> Result<Vec<(u64, f32, String)>, AgentMemoryError> {
        self.query_among(
            query_embedding,
            Page { k, offset },
            Some(quality),
            filter,
            true,
        )
    }

    fn query_among(
        &self,
        query: &[f32],
        page: Page,
        quality: Option<SearchQuality>,
        fields: &Map<String, Value>,
        holding: bool,
    ) -> Result<Facts, AgentMemoryError> {
        let found = self
            .store
            .search_among(query, page, quality, fields, holding)?;
        Ok(facts(found))
    }

    /// Queries semantic memory, dropping points whose payload matches `exclude`.
    ///
    /// A point is excluded when it matches *all* key-value pairs in `exclude`
    /// (the negative counterpart of [`Self::query_filtered`]); an empty `exclude`
    /// drops nothing. Ranked by vector similarity, TTL-expired points removed.
    ///
    /// However many of the nearest facts are excluded (every internal hub, for
    /// one), the search goes on until it has `k` others or no fact is left.
    ///
    /// # Errors
    ///
    /// Returns an error when embedding dimension is invalid or collection access fails,
    /// and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when `k`
    /// is above the `Database`'s `search.max_results`.
    pub fn query_excluding(
        &self,
        query_embedding: &[f32],
        k: usize,
        exclude: &Map<String, Value>,
    ) -> Result<Vec<(u64, f32, String)>, AgentMemoryError> {
        self.query_among(query_embedding, Page { k, offset: 0 }, None, exclude, false)
    }

    /// [`Self::query_excluding`] at an explicit
    /// [`SearchQuality`] instead of the collection's
    /// runtime quality.
    ///
    /// # Errors
    ///
    /// As [`Self::query_with_quality`].
    pub fn query_excluding_with_quality(
        &self,
        query_embedding: &[f32],
        k: usize,
        exclude: &Map<String, Value>,
        quality: SearchQuality,
    ) -> Result<Vec<(u64, f32, String)>, AgentMemoryError> {
        self.query_among(
            query_embedding,
            Page { k, offset: 0 },
            Some(quality),
            exclude,
            false,
        )
    }

    /// Stores multiple semantic memory points in one batch.
    ///
    /// Each tuple is `(id, content, embedding)`. All embeddings are
    /// dimension-validated before any write occurs.
    ///
    /// # Errors
    ///
    /// Returns an error when any embedding dimension is invalid, collection
    /// access fails, or persistence fails.
    pub fn store_batch(&self, facts: &[(u64, &str, &[f32])]) -> Result<(), AgentMemoryError> {
        let mut points = Vec::with_capacity(facts.len());
        for (id, content, embedding) in facts {
            self.store.check_dimension(embedding)?;
            points.push(Point::new(
                *id,
                embedding.to_vec(),
                Some(build_payload(content, None)),
            ));
        }

        collection_result(self.store.collection()?.upsert(points))
    }

    /// Retrieves a fact's content and embedding by id.
    ///
    /// Returns `None` when the id is unknown or has expired.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access fails.
    pub fn get(&self, id: u64) -> Result<Option<(String, Vec<f32>)>, AgentMemoryError> {
        let collection = self.store.select("get")?;
        let read = collection_result(collection.get(&[id]))?;
        let point = read.into_iter().flatten().next();
        Ok(point.map(|point| (content_of(point.payload.as_ref()), point.vector)))
    }

    /// Retrieves a fact's raw payload as a metadata map, or `None` when the id
    /// is unknown, expired, or carries no payload. Unlike [`Self::get`], this
    /// does not read the embedding, so a caller that only needs to inspect a
    /// fact's tags (e.g. to distinguish internal scaffolding from user data)
    /// doesn't pay for a vector copy.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access fails.
    pub fn get_metadata(&self, id: u64) -> Result<Option<Map<String, Value>>, AgentMemoryError> {
        let collection = self.store.select("get_metadata")?;
        let row = collection_result(collection.live_payloads(&[id]))?.pop();
        Ok(row.and_then(|(_, payload)| fields_of(payload)))
    }

    /// Batched [`Self::get_metadata`]: fetches every id in `ids` with a
    /// single collection lookup, returning results in the same order and
    /// length as `ids` (an unknown or expired id maps to `None`) — avoids
    /// the N individual round trips a per-id loop over `get_metadata` would
    /// cost when a caller needs metadata for a whole batch of hits (e.g.
    /// `velesdb-memory`'s `recall`/`recall_fused`).
    ///
    /// # Errors
    ///
    /// Returns an error when collection access fails.
    pub fn get_metadata_batch(
        &self,
        ids: &[u64],
    ) -> Result<Vec<Option<Map<String, Value>>>, AgentMemoryError> {
        let collection = self.store.select("semantic memory get_metadata_batch")?;
        // The live ones, in the order of `ids`.
        let rows = collection_result(collection.live_payloads(ids))?;
        let mut rows = rows.into_iter().peekable();
        let of_id = |id: &u64| {
            let row = rows.next_if(|(live, _)| live == id);
            row.and_then(|(_, payload)| fields_of(payload))
        };
        Ok(ids.iter().map(of_id).collect())
    }

    /// Lists all live (non-expired) facts as `(id, content)` pairs, by id.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access fails.
    pub fn list_all(&self) -> Result<Vec<(u64, String)>, AgentMemoryError> {
        let collection = self.store.select("semantic memory list_all")?;
        let rows = collection_result(collection.live_payloads(&collection.all_ids()))?;
        let fact = |(id, payload): (u64, Option<Value>)| (id, content_of(payload.as_ref()));
        Ok(rows.into_iter().map(fact).collect())
    }

    /// Returns how many facts are live: those [`Self::list_all`] lists.
    ///
    /// A collection read the gate decides like every other metadata read.
    ///
    /// # Errors
    ///
    /// Returns an error when the read gate denies the read or returns a
    /// scope a cardinality cannot honour.
    pub fn count(&self) -> Result<usize, AgentMemoryError> {
        let collection = self.store.select("semantic memory count")?;
        collection_result(collection.live_size())
    }

    /// Returns `true` when no fact is live, through the same gate as
    /// [`Self::count`] (emptiness derives from the same cardinality).
    ///
    /// # Errors
    ///
    /// Returns an error when the read gate denies the read or returns a scope.
    pub fn is_empty(&self) -> Result<bool, AgentMemoryError> {
        Ok(self.count()? == 0)
    }

    /// Returns the total number of graph edges in this memory's collection,
    /// without materializing them.
    ///
    /// The observable difference between a memory whose `why()` can walk
    /// somewhere and one where it degrades to plain similarity search: zero
    /// edges means nothing ever wired the graph.
    ///
    /// # Errors
    ///
    /// Returns an error when the collection cannot be accessed or the read
    /// gate denies the read (or returns a scope a count cannot honour).
    pub fn edge_count(&self) -> Result<usize, AgentMemoryError> {
        self.store.gate(
            QueryOperationKind::GraphTraversal,
            "semantic memory edge_count",
        )?;
        Ok(self.store.collection()?.edge_count())
    }

    /// Removes all facts, the expired ones no sweep removed yet included.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or deletion fails.
    pub fn clear(&self) -> Result<(), AgentMemoryError> {
        let collection = self.store.collection()?;
        collection_result(collection.delete(&collection.stored_ids()))
    }

    /// Deletes a semantic memory point by id.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or deletion fails.
    pub fn delete(&self, id: u64) -> Result<(), AgentMemoryError> {
        self.store.delete(id)
    }

    /// Serializes the facts, each with its expiry, and their relations.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or JSON encoding fails.
    pub fn serialize(&self) -> Result<Vec<u8>, AgentMemoryError> {
        self.store.serialize()
    }

    /// Replaces the facts and their relations with those [`Self::serialize`]
    /// wrote.
    ///
    /// Data that cannot be read, or an entry the collection refuses, changes
    /// nothing. A disk that fails while the entries are written may leave some
    /// of them beside the earlier ones: restoring again finishes.
    ///
    /// # Errors
    ///
    /// Returns an error when JSON decoding fails, collection access fails,
    /// or persistence operations fail.
    pub fn deserialize(&self, data: &[u8]) -> Result<(), AgentMemoryError> {
        self.store.restore(data)
    }
}

/// A fact to store, which expires at `expires_at` (epoch seconds) if given.
pub(super) struct NewFact<'a> {
    pub content: &'a str,
    pub embedding: &'a [f32],
    pub expires_at: Option<u64>,
}

/// A fact as it was stored.
pub(super) struct StoredFact {
    id: u64,
    payload: Value,
}

/// Ids no fact of a collection has, one after the other. The ids stored are
/// listed once, whatever the number asked for.
#[derive(Default)]
pub(super) struct FreeIds {
    next: Option<u64>,
}

impl FreeIds {
    /// An id above every one stored; the lowest free one once there is none.
    /// It may be taken by the time it is used: the store then asks again.
    fn next(&mut self, collection: &Collection) -> u64 {
        let id = self.next.unwrap_or_else(|| {
            let stored = collection.stored_ids();
            let above = stored.last().map_or(Some(0), |last| last.checked_add(1));
            above.unwrap_or_else(|| {
                let gap = (0..).zip(&stored).find(|(id, stored)| id != *stored);
                gap.map_or(0, |(id, _)| id)
            })
        });
        self.next = id.checked_add(1);
        id
    }
}

/// Stores `fact` under `preferred_id` if nothing is, else under the next of
/// `free` that is. The observer is left for the caller to tell.
pub(super) fn store_free(
    facts: &Collection,
    preferred_id: u64,
    fact: &NewFact<'_>,
    free: &mut FreeIds,
) -> crate::Result<(Untold, StoredFact)> {
    let mut payload = build_payload(fact.content, None);
    attach_expiry(&mut payload, fact.expires_at);
    let mut id = preferred_id;
    loop {
        let (untold, stored) = facts.insert_row(id, fact.embedding, payload.clone())?;
        if stored {
            return Ok((untold, StoredFact { id, payload }));
        }
        id = free.next(facts);
    }
}

/// Deletes `fact` if it is as it was stored: another write may have changed
/// it, or given its id to another one. The observer is left for the caller to
/// tell.
pub(super) fn take_back(facts: &Collection, fact: &StoredFact) -> crate::Result<Option<Untold>> {
    let Some(row) = facts.see_row(fact.id)? else {
        return Ok(None);
    };
    if row.payload() != Some(&fact.payload) {
        return Ok(None);
    }
    let (untold, deleted) = facts.delete_seen(row)?;
    deleted.map(|_| Some(untold))
}

/// Builds the payload `Value` from `content` and optional extra metadata.
///
/// `content` is always inserted last so it wins over any `"content"` key
/// present in `metadata`. The reserved [`EXPIRES_AT_KEY`] is
/// stripped: the durable TTL is only ever written by the system store path.
fn build_payload(content: &str, metadata: Option<&Map<String, Value>>) -> Value {
    let mut map = metadata.cloned().unwrap_or_default();
    map.remove(EXPIRES_AT_KEY);
    map.insert("content".to_string(), Value::String(content.to_string()));
    Value::Object(map)
}

/// Copies the reserved system keys (`_veles_*`: RL confidence, entity
/// tags) of `prior`, the payload of the live prior version of a fact, into
/// `payload`, so a content re-store (`remember`) does not silently wipe
/// LEARNED state.
///
/// Only keys `payload` does not already carry are copied — that guard,
/// and it alone, is what keeps a carried-forward value from shadowing
/// something the caller meant.
///
/// # The durable TTL is deliberately NOT carried forward
///
/// [`EXPIRES_AT_KEY`] is excluded, and that exclusion is the whole point
/// of the distinction this function draws. An RL confidence and an entity
/// tag are state the SYSTEM learned; an expiry is an intent the CALLER
/// expressed. Only the properties the current call supplies are applied,
/// so a historical expiry is never inherited implicitly.
///
/// It used to be carried forward, which left no published way to promote
/// a TTL'd fact back to permanent: `remember` without `ttl_seconds` — the
/// exact call five binding surfaces document as "omit it for a permanent
/// memory" — quietly reinstated the old expiry, and the only escape was
/// `forget` plus a re-create, which mints a new id and breaks every edge
/// pointing at it.
///
/// That is the same betrayal of intent [`crate::agent`]'s zero-TTL refusal
/// was introduced to stop, read in the other direction: there, an explicit
/// `0` silently became permanent; here, an omitted TTL silently stayed
/// temporary. Both are the caller's stated intent being overridden without
/// a signal.
///
/// The ordering with `attach_expiry` is deliberately NOT part of the
/// argument: `attach_expiry` is a no-op on `None` and an unconditional
/// insert on `Some`, so running it before or after this pass gives the
/// same payload either way. An earlier revision of this comment claimed
/// the explicit expiry wins *because* it is attached afterwards; mutation
/// testing showed the two orderings are strictly equivalent, so the
/// reasoning was false even though the code was right. Justifying a
/// correct behaviour by the wrong mechanism is how the next reader ends
/// up preserving the mechanism instead of the behaviour.
///
/// An unknown or expired prior version contributes nothing, nor does one
/// whose bytes do not decode; one the system cannot read fails the write,
/// which would drop what it holds (`Collection::upsert_over`, which reads it
/// under the locks it writes under).
fn carry_forward_reserved_keys(prior: Option<&Value>, payload: &mut Value) {
    let (Some(Value::Object(prior)), Some(obj)) = (prior, payload.as_object_mut()) else {
        return;
    };
    // The expiry is a caller intent, not learned state: see this
    // function's docs. Excluding it here is what makes `remember`
    // without a TTL mean "permanent" on an existing fact, exactly as
    // every binding surface documents it.
    let learned = prior
        .iter()
        .filter(|(k, _)| k.starts_with("_veles_") && *k != EXPIRES_AT_KEY);
    for (k, v) in learned {
        obj.entry(k.clone()).or_insert_with(|| v.clone());
    }
}

/// The facts a search found.
fn facts(found: Vec<SearchResult>) -> Facts {
    let fact = |hit: SearchResult| {
        let content = content_of(hit.point.payload.as_ref());
        (hit.point.id, hit.score, content)
    };
    found.into_iter().map(fact).collect()
}

/// The `content` of a fact, `""` when it has none.
fn content_of(payload: Option<&Value>) -> String {
    let content = payload.and_then(|payload| payload.get("content")?.as_str());
    content.unwrap_or_default().to_string()
}

/// The fields of a payload that is an object.
fn fields_of(payload: Option<Value>) -> Option<Map<String, Value>> {
    match payload {
        Some(Value::Object(fields)) => Some(fields),
        _ => None,
    }
}
