//! Episodic Memory - Event timeline storage (US-003)
//!
//! Records events with timestamps and contextual information.
//! Supports temporal queries and similarity-based retrieval.
//! An event is found by its time through the collection's index on it.

use serde_json::{json, Value};
use std::ops::Bound;
use std::sync::Arc;

use super::error::AgentMemoryError;
use super::memory_store::{
    attach_expiry, collection_result, expiry_after, MemoryStore, OnMissing, Side,
};
use super::BoundedRelations;
use crate::collection::graph::GraphEdge;
use crate::collection::Collection;
use crate::{Database, Point};

/// Episodic memory for storing event timelines with temporal context.
///
/// Records events with timestamps, descriptions, and embeddings.
/// Supports similarity-based retrieval and time-range queries.
///
/// An event is a row of the collection [`Self::collection_name`], its time
/// and its expiry fields of that row: two views of one database, or a
/// `VelesQL` statement over the collection, see the same events.
pub struct EpisodicMemory {
    pub(super) store: MemoryStore,
}

/// An event: its id, its description and its timestamp.
type Event = (u64, String, i64);

/// The field an event's time is stored under.
const TIMESTAMP: &str = "timestamp";

/// The events to read: those of `times`, the first `limit` from one end.
struct EventRange {
    times: (Bound<i64>, Bound<i64>),
    latest_first: bool,
    limit: usize,
}

impl EpisodicMemory {
    pub(super) const COLLECTION_NAME: &'static str = "_episodic_memory";

    /// Returns the embedding dimension for this collection.
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.store.dimension()
    }

    /// Creates or opens the episodic memory collection.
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
        let (name, ordered) = (Self::COLLECTION_NAME, &[TIMESTAMP]);
        let store = MemoryStore::open(db, name, dimension, on_missing, ordered)?;
        Ok(Self { store })
    }

    /// Returns the name of the underlying `VelesDB` collection.
    #[must_use]
    pub fn collection_name(&self) -> &str {
        self.store.name()
    }

    /// Stores an event in episodic memory.
    ///
    /// # Errors
    ///
    /// Returns an error when the embedding dimension is invalid, when the collection
    /// is unavailable, or when storage upsert fails.
    pub fn record(
        &self,
        event_id: u64,
        description: &str,
        timestamp: i64,
        embedding: Option<&[f32]>,
    ) -> Result<(), AgentMemoryError> {
        self.record_internal(event_id, description, timestamp, embedding, None)
    }

    /// Shared store path: stores the event, with its expiry (epoch seconds)
    /// when it has one.
    fn record_internal(
        &self,
        event_id: u64,
        description: &str,
        timestamp: i64,
        embedding: Option<&[f32]>,
        expires_at: Option<u64>,
    ) -> Result<(), AgentMemoryError> {
        let vector = self.store.vector_of(embedding)?;
        let mut payload = json!({ "description": description, TIMESTAMP: timestamp });
        attach_expiry(&mut payload, expires_at);
        let event = Point::new(event_id, vector, Some(payload));
        collection_result(self.store.collection()?.upsert([event]))
    }

    /// Stores an event and assigns a TTL for automatic expiration.
    ///
    /// A `ttl_seconds` of `0` means "expire immediately": rather than persisting
    /// a live point that lingers until the next `auto_expire`, the event is
    /// eagerly removed (and any pre-existing point for `event_id` deleted),
    /// harmonising the behaviour with `SemanticMemory::store_with_ttl`. The
    /// embedding is still dimension-validated so callers get the same error
    /// contract as a real record.
    ///
    /// The expiry is stored in the event, under the reserved
    /// `_veles_expires_at` payload field (epoch seconds).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::record`].
    pub fn record_with_ttl(
        &self,
        event_id: u64,
        description: &str,
        timestamp: i64,
        embedding: Option<&[f32]>,
        ttl_seconds: u64,
    ) -> Result<(), AgentMemoryError> {
        if ttl_seconds == 0 {
            self.store.vector_of(embedding)?;
            return self.delete(event_id);
        }
        let expires_at = Some(expiry_after(ttl_seconds));
        self.record_internal(event_id, description, timestamp, embedding, expires_at)
    }

    /// Sets when an event expires: `ttl_seconds` from now, whatever it was. 0
    /// expires it at once.
    ///
    /// The expiry is stored in the event, under the reserved
    /// `_veles_expires_at` payload field, and nothing else of it changes.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when no live event has this id, or
    /// `CollectionError` when the write fails.
    pub fn set_ttl(&self, event_id: u64, ttl_seconds: u64) -> Result<(), AgentMemoryError> {
        self.store.set_ttl(event_id, ttl_seconds)
    }

    /// Relates two live events with a typed, durable graph edge (e.g.
    /// `CAUSED`, `FOLLOWED`); see `SemanticMemory::relate` for semantics.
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

    /// Returns the outgoing relations of an event.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn relations(&self, id: u64) -> Result<Vec<GraphEdge>, AgentMemoryError> {
        self.store.relations(id, Side::Outgoing)
    }

    /// Returns the incoming relations of an event (edges pointing at it).
    ///
    /// The mirror of [`Self::relations`]: edges whose *source* is TTL-expired
    /// are filtered out.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn incoming_relations(&self, id: u64) -> Result<Vec<GraphEdge>, AgentMemoryError> {
        self.store.relations(id, Side::Incoming)
    }

    /// Returns at most `cap` outgoing relations of an event, plus whether its
    /// total degree exceeded the scan — work and transient allocation O(cap),
    /// never O(degree) (#1820).
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn relations_bounded(
        &self,
        id: u64,
        cap: usize,
    ) -> Result<BoundedRelations, AgentMemoryError> {
        self.store.relations_bounded(id, Side::Outgoing, cap)
    }

    /// Returns at most `cap` incoming relations of an event, plus whether its
    /// total incoming degree exceeded the scan — the mirror of
    /// [`Self::relations_bounded`].
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn incoming_relations_bounded(
        &self,
        id: u64,
        cap: usize,
    ) -> Result<BoundedRelations, AgentMemoryError> {
        self.store.relations_bounded(id, Side::Incoming, cap)
    }

    /// Removes a relation edge created by [`Self::relate`].
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn unrelate(&self, edge_id: u64) -> Result<bool, AgentMemoryError> {
        self.store.unrelate(edge_id)
    }

    /// Returns the latest events, the latest first, those after
    /// `since_timestamp` when it is given. Two of one time come in the
    /// reverse order of their ids.
    ///
    /// # Errors
    ///
    /// Returns an error when the collection is unavailable, and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when
    /// `limit` is above the `Database`'s `search.max_results`.
    pub fn recent(
        &self,
        limit: usize,
        since_timestamp: Option<i64>,
    ) -> Result<Vec<Event>, AgentMemoryError> {
        self.store.select("episodic memory recent")?;
        let collection = self.store.admitting(limit)?;
        let since = since_timestamp.map_or(Bound::Unbounded, Bound::Excluded);
        let range = EventRange {
            times: (since, Bound::Unbounded),
            latest_first: true,
            limit,
        };
        events(&collection, &range)
    }

    /// Returns events older than `timestamp`, the oldest first. Two of one
    /// time come in the order of their ids.
    ///
    /// # Errors
    ///
    /// Returns an error when the collection is unavailable, and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when
    /// `limit` is above the `Database`'s `search.max_results`.
    pub fn older_than(&self, timestamp: i64, limit: usize) -> Result<Vec<Event>, AgentMemoryError> {
        self.store.select("episodic memory older_than")?;
        let collection = self.store.admitting(limit)?;
        events(&collection, &EventRange::before(timestamp, limit))
    }

    /// [`Self::older_than`] without the ceiling: consolidation's own read of
    /// one cycle's events, which no caller receives.
    pub(super) fn older_than_unchecked(
        &self,
        timestamp: i64,
        limit: usize,
    ) -> Result<Vec<Event>, AgentMemoryError> {
        let collection = self.store.select("episodic memory older_than")?;
        events(&collection, &EventRange::before(timestamp, limit))
    }

    /// Retrieves the `k` most similar episodic events to a query embedding.
    ///
    /// # Errors
    ///
    /// Returns an error when the embedding dimension is invalid, when the collection
    /// is unavailable, or when vector search fails, and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when `k`
    /// is above the `Database`'s `search.max_results`.
    pub fn recall_similar(
        &self,
        query_embedding: &[f32],
        k: usize,
    ) -> Result<Vec<(u64, String, i64, f32)>, AgentMemoryError> {
        let results = self.store.search(query_embedding, k, None)?;

        Ok(results
            .into_iter()
            .filter_map(|r| {
                let (desc, ts) = event_fields(r.point.payload.as_ref())?;
                Some((r.point.id, desc, ts, r.score))
            })
            .collect())
    }

    /// Retrieves an event with its embedding payload.
    ///
    /// # Errors
    ///
    /// Returns an error when the collection is unavailable or the read gate
    /// denies the read (or returns a scope a point lookup cannot honour).
    pub fn get_with_embedding(
        &self,
        id: u64,
    ) -> Result<Option<(String, i64, Vec<f32>)>, AgentMemoryError> {
        let collection = self.store.select("episodic memory get_with_embedding")?;
        let point = collection.get(&[id]).into_iter().flatten().next();
        Ok(point.and_then(|point| {
            let payload = point.payload.as_ref()?;
            let text = payload.get("description").and_then(Value::as_str);
            let time = payload.get(TIMESTAMP).and_then(Value::as_i64);
            let description = text.unwrap_or_default().to_string();
            Some((description, time.unwrap_or(0), point.vector))
        }))
    }

    /// Deletes an episodic event by id.
    ///
    /// # Errors
    ///
    /// Returns an error when the collection is unavailable or delete fails.
    pub fn delete(&self, id: u64) -> Result<(), AgentMemoryError> {
        self.store.delete(id)
    }

    /// Serializes the events, each with its expiry, and their relations.
    ///
    /// # Errors
    ///
    /// Returns an error when the collection is unavailable or JSON encoding
    /// fails, and `RestoreUnderWay` while the memory is being restored.
    pub fn serialize(&self) -> Result<Vec<u8>, AgentMemoryError> {
        self.store.serialize()
    }

    /// Replaces the events and their relations with those
    /// [`Self::serialize`] wrote.
    ///
    /// Data that cannot be read, or an entry the collection refuses, changes
    /// nothing. A disk that fails while the entries are written may leave some
    /// of them beside the earlier ones: restoring again finishes.
    ///
    /// # Errors
    ///
    /// Returns an error when JSON decoding fails, collection access fails, or
    /// persistence operations fail, and `RestoreUnderWay` while another call
    /// restores the memory.
    pub fn deserialize(&self, data: &[u8]) -> Result<(), AgentMemoryError> {
        self.store.restore(data)
    }
}

impl EventRange {
    fn before(timestamp: i64, limit: usize) -> Self {
        Self {
            times: (Bound::Unbounded, Bound::Excluded(timestamp)),
            latest_first: false,
            limit,
        }
    }

    /// The range of the index that holds the events: its keys are floats, and
    /// past 2^53 one key stands for several times, those of `times` and
    /// others.
    fn keys(&self) -> (Bound<f64>, Bound<f64>) {
        (key_bound(self.times.0), key_bound(self.times.1))
    }

    fn holds(&self, timestamp: i64) -> bool {
        std::ops::RangeBounds::contains(&self.times, &timestamp)
    }
}

/// `bound` on the keys of an index: one whose key other times share is let
/// in, and the events are judged by their time.
fn key_bound(bound: Bound<i64>) -> Bound<f64> {
    /// 2^53: under it, a time is a key of its own.
    const EXACT: u64 = 1 << 53;
    // Reason: a time that is rounded is one of those let in.
    #[allow(clippy::cast_precision_loss)]
    let key = |time: i64| time as f64;
    match bound {
        Bound::Excluded(time) if time.unsigned_abs() < EXACT => Bound::Excluded(key(time)),
        Bound::Excluded(time) | Bound::Included(time) => Bound::Included(key(time)),
        Bound::Unbounded => Bound::Unbounded,
    }
}

/// The events of `range`, in its order.
///
/// The index of their times gives the ids, as many as asked for, and their
/// rows are read. When some are no events of the range (expired, or changed
/// since), twice as many are asked for, until there are enough or no id is
/// left.
fn events(collection: &Collection, range: &EventRange) -> Result<Vec<Event>, AgentMemoryError> {
    let mut wanted = range.limit;
    while wanted > 0 {
        let ids = collection.ids_in_order(TIMESTAMP, range.keys(), range.latest_first, wanted);
        let ids = collection_result(ids)?;
        let rows = collection.live_payloads(&ids).into_iter();
        let mut events: Vec<Event> = rows
            .filter_map(|(id, payload)| {
                let (description, timestamp) = event_fields(payload.as_ref())?;
                range
                    .holds(timestamp)
                    .then_some((id, description, timestamp))
            })
            .collect();
        if events.len() >= range.limit || ids.len() < wanted {
            events.sort_unstable_by_key(|&(id, _, timestamp)| (timestamp, id));
            if range.latest_first {
                events.reverse();
            }
            events.truncate(range.limit);
            return Ok(events);
        }
        wanted = wanted.saturating_mul(2);
    }
    Ok(Vec::new())
}

/// The description and the time of an event; `None` for a payload that is no
/// event's.
fn event_fields(payload: Option<&Value>) -> Option<(String, i64)> {
    let payload = payload?;
    let description = payload.get("description")?.as_str()?.to_string();
    Some((description, payload.get(TIMESTAMP)?.as_i64()?))
}
