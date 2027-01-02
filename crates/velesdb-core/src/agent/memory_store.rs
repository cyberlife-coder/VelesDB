//! What the three memories have in common: a vector collection of the
//! database, read behind its read gate, whose rows are the memories.
//!
//! A memory keeps nothing beside its collection. When a memory expires, when
//! an event happened and which ids are taken are what the rows say, so every
//! view of one database, and a statement that writes the collection without
//! going through this API, give the same answers.

use serde_json::{Map, Value};
use std::sync::Arc;

use super::error::AgentMemoryError;
use super::moves::EventMoves;
use crate::collection::{Collection, RowSelection};
use crate::expiry::{now_unix_secs, EXPIRES_AT_KEY};
use crate::observer::QueryOperationKind;
use crate::{Database, DistanceMetric, Error, SearchQuality, SearchResult};

#[path = "memory_store_relations.rs"]
mod relations;
#[path = "memory_store_snapshot.rs"]
mod snapshot;

pub(super) use relations::Side;
pub(super) use snapshot::{rows_of, Section};

/// What opening a memory collection does when the collection is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OnMissing {
    /// Create it, with cosine distance: the write path.
    Create,
    /// Refuse with [`AgentMemoryError::NotFound`]: the read path, which must
    /// not write (`AgentMemory::open_existing`).
    Refuse,
}

/// The collection one memory is stored in.
pub(super) struct MemoryStore {
    db: Arc<Database>,
    name: &'static str,
    dimension: usize,
}

impl MemoryStore {
    /// Opens the collection `name`, creating or refusing it when absent as
    /// `on_missing` says, with an index in memory of the expiry of its rows
    /// and of each of `ordered`, the fields it is read in the order of.
    ///
    /// # Errors
    ///
    /// `DimensionMismatch` when it stores vectors of another dimension;
    /// `NotFound` when it is absent and refused; `CollectionError` when a
    /// payload cannot be read: an index without it would leave its row out.
    pub fn open(
        db: Arc<Database>,
        name: &'static str,
        dimension: usize,
        on_missing: OnMissing,
        ordered: &[&str],
    ) -> Result<Self, AgentMemoryError> {
        open_collection(&db, name, dimension, on_missing)?;
        let store = Self {
            db,
            name,
            dimension,
        };
        let fields = [&[EXPIRES_AT_KEY], ordered].concat();
        collection_result(store.collection()?.index_in_memory(&fields))?;
        Ok(store)
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }

    pub const fn dimension(&self) -> usize {
        self.dimension
    }

    /// What an event that becomes a fact is moved under.
    pub fn moves(&self) -> &EventMoves {
        &self.db.event_moves
    }

    pub fn collection(&self) -> Result<Collection, AgentMemoryError> {
        let found = self.db.find_vector_collection(self.name);
        collection_result(found.map(|found| found.inner))
    }

    /// Consults the database's read gate before a read that cannot carry a
    /// scope filter: a denial fails the call, and a scope filter refuses it
    /// rather than run unscoped — the same fail-closed answer every other
    /// uncomposable read gives. `operation` is the read's kind
    /// (`VectorSearch` for a recall, `Select` for a scan or an export); with
    /// no observer this is a single `Option` check.
    pub fn gate(
        &self,
        operation: QueryOperationKind,
        context: &str,
    ) -> Result<(), AgentMemoryError> {
        let scope = self.db.authorize_read(self.name, operation, None, None)?;
        if scope.is_some() {
            let refused = format!("scope narrowing is not supported for {context}");
            return Err(Error::Config(refused).into());
        }
        Ok(())
    }

    /// The collection, for a read of its rows the gate allows.
    pub fn select(&self, context: &str) -> Result<Collection, AgentMemoryError> {
        self.gate(QueryOperationKind::Select, context)?;
        self.collection()
    }

    /// The collection, for a search the gate allows of the `k` rows nearest
    /// to `query`, once both are ones a search takes.
    fn searchable(&self, query: &[f32], k: usize) -> Result<Collection, AgentMemoryError> {
        self.gate(
            QueryOperationKind::VectorSearch,
            "memory similarity recalls",
        )?;
        self.check_dimension(query)?;
        self.admitting(k)
    }

    /// The collection, once `rows`, the rows a caller asks for, are within the
    /// ceiling of the database: refused above it, never cut (#2591). What a
    /// maintenance read asks for is not checked.
    pub fn admitting(&self, rows: usize) -> Result<Collection, AgentMemoryError> {
        let collection = self.collection()?;
        collection.admit_result_rows(rows)?;
        Ok(collection)
    }

    /// The `k` memories nearest to `query`, at `quality` (`None` keeps the
    /// collection's own).
    pub fn search(
        &self,
        query: &[f32],
        k: usize,
        quality: Option<SearchQuality>,
    ) -> Result<Vec<SearchResult>, AgentMemoryError> {
        let collection = self.searchable(query, k)?;
        collection_result(match quality {
            Some(quality) => collection.search_with_quality(query, k, quality),
            None => collection.search(query, k),
        })
    }

    /// [`Self::search`] among the memories that hold `fields`, each with that
    /// very value, or among the others when not `holding`; no field leaves
    /// none out. The nearest `offset` of them are skipped. The search goes on
    /// until it has the `k`, or read every memory.
    pub fn search_among(
        &self,
        query: &[f32],
        page: Page,
        quality: Option<SearchQuality>,
        fields: &Map<String, Value>,
        holding: bool,
    ) -> Result<Vec<SearchResult>, AgentMemoryError> {
        let collection = self.searchable(query, page.k)?;
        let found = page.offset.saturating_add(page.k);
        let accept =
            |_, payload: Option<&Value>| fields.is_empty() || holds(payload, fields) == holding;
        let bound = holding.then(|| equality_bound(fields)).flatten();
        let results = collection.search_where(query, found, quality, bound.as_ref(), &accept);
        let mut results = collection_result(results)?;
        results.drain(..page.offset.min(results.len()));
        Ok(results)
    }

    /// Refuses an embedding of another dimension than the collection's.
    pub fn check_dimension(&self, embedding: &[f32]) -> Result<(), AgentMemoryError> {
        let (expected, actual) = (self.dimension, embedding.len());
        if actual == expected {
            Ok(())
        } else {
            Err(AgentMemoryError::DimensionMismatch { expected, actual })
        }
    }

    /// The vector stored for `embedding`, of the collection's dimension: zero
    /// without one.
    pub fn vector_of(&self, embedding: Option<&[f32]>) -> Result<Vec<f32>, AgentMemoryError> {
        let Some(embedding) = embedding else {
            return Ok(vec![0.0; self.dimension]);
        };
        self.check_dimension(embedding)?;
        Ok(embedding.to_vec())
    }

    /// Runs a `VelesQL` query on the collection. Like every `SELECT`, it
    /// returns no row a TTL expired.
    ///
    /// # Errors
    ///
    /// `CollectionError` when there is no such collection, `DatabaseError`
    /// when the query does not parse or fails.
    pub fn velesql(
        &self,
        sql: &str,
        params: &std::collections::HashMap<String, Value>,
    ) -> Result<Vec<SearchResult>, AgentMemoryError> {
        let collection = self.select("memory VelesQL reads")?;
        Ok(collection.execute_query_str(sql, params)?)
    }

    /// Sets when the live memory `id` expires: `ttl_seconds` from now. Every
    /// other field stays as the last write left it, and the vector is not
    /// written. 0 expires it at once; the next sweep removes it. One that
    /// expired already is not found, and does not come back.
    ///
    /// # Errors
    ///
    /// As [`Self::set_fields`].
    pub fn set_ttl(&self, id: u64, ttl_seconds: u64) -> Result<(), AgentMemoryError> {
        let expiry = (EXPIRES_AT_KEY.to_string(), expiry_after(ttl_seconds).into());
        self.set_fields(id, &Map::from_iter([expiry]))
    }

    /// Sets `fields` in the payload of the live memory `id`. Its other fields
    /// stay as the last write left them, one that lands meanwhile included,
    /// and its vector is not rewritten (`Collection::set_row_fields`).
    ///
    /// # Errors
    ///
    /// `NotFound` when no live memory has this id, or `CollectionError` when
    /// the collection cannot be resolved, the stored payload is not a JSON
    /// object, or the write fails.
    pub fn set_fields(&self, id: u64, fields: &Map<String, Value>) -> Result<(), AgentMemoryError> {
        let set = self
            .collection()?
            .set_row_fields(&RowSelection::one(id), fields);
        if collection_result(set)? {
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
        compute: impl Fn(Option<&Value>) -> Result<Value, AgentMemoryError>,
    ) -> Result<(), AgentMemoryError> {
        let collection = self.collection()?;
        loop {
            let seen = collection_result(collection.see_row(id))?;
            let seen = seen.ok_or_else(|| self.not_found(id))?;
            let payload = compute(seen.payload())?;
            if collection_result(collection.replace_seen(seen, payload))? {
                return Ok(());
            }
        }
    }

    /// Deletes memory `id`, if there is one, with its relations.
    pub fn delete(&self, id: u64) -> Result<(), AgentMemoryError> {
        collection_result(self.collection()?.delete(&[id]))
    }

    /// Removes the memories that expired, and returns how many.
    ///
    /// # Errors
    ///
    /// `CollectionError` when a removal fails; those made before it stay.
    pub fn sweep(&self) -> Result<usize, AgentMemoryError> {
        collection_result(self.collection()?.delete_expired())
    }

    fn not_found(&self, id: u64) -> AgentMemoryError {
        AgentMemoryError::NotFound(format!("memory id {id} not found in {}", self.name))
    }
}

/// Which of the nearest memories a search returns: `k` of them, after the
/// first `offset`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Page {
    pub k: usize,
    pub offset: usize,
}

/// The expiry, in epoch seconds, of a memory kept `ttl_seconds` from now.
pub(super) fn expiry_after(ttl_seconds: u64) -> u64 {
    now_unix_secs().saturating_add(ttl_seconds)
}

/// Gives a payload, an object, its expiry, when there is one.
pub(super) fn attach_expiry(payload: &mut Value, expires_at: Option<u64>) {
    if let (Some(expiry), Some(fields)) = (expires_at, payload.as_object_mut()) {
        fields.insert(EXPIRES_AT_KEY.to_string(), expiry.into());
    }
}

/// A collection's answer, its refusal reported as the memory API reports it.
pub(super) fn collection_result<T>(result: crate::Result<T>) -> Result<T, AgentMemoryError> {
    result.map_err(|error| AgentMemoryError::CollectionError(error.to_string()))
}

/// Checks that the collection `name` stores vectors of `dimension`, creating
/// or refusing it when absent as `on_missing` says.
fn open_collection(
    db: &Database,
    name: &str,
    dimension: usize,
    on_missing: OnMissing,
) -> Result<(), AgentMemoryError> {
    match (db.find_vector_collection(name), on_missing) {
        (Ok(collection), _) => {
            let (expected, actual) = (collection.config().dimension, dimension);
            if expected == actual {
                return Ok(());
            }
            Err(AgentMemoryError::DimensionMismatch { expected, actual })
        }
        (Err(Error::CollectionNotFound(_)), OnMissing::Create) => {
            Ok(db.create_collection(name, dimension, DistanceMetric::Cosine)?)
        }
        (Err(Error::CollectionNotFound(name)), OnMissing::Refuse) => {
            let absent = format!("memory collection '{name}'");
            Err(AgentMemoryError::NotFound(absent))
        }
        (Err(in_use), _) => Err(in_use.into()),
    }
}

/// Whether `payload` holds every one of `fields`, each with that very value;
/// any payload, and none, holds no field.
fn holds(payload: Option<&Value>, fields: &Map<String, Value>) -> bool {
    let value_of = |field: &String| payload.and_then(Value::as_object)?.get(field);
    fields
        .iter()
        .all(|(field, value)| value_of(field) == Some(value))
}

/// A filter that every row which [`holds`] `fields` passes, for the indexes
/// of the collection to narrow a search by; `None` when none of the fields
/// can be one of theirs.
fn equality_bound(fields: &Map<String, Value>) -> Option<crate::Filter> {
    // A dot in the name of an index goes one object down: no field named so.
    let indexable = |(field, value): &(&String, &Value)| {
        !field.contains('.') && (value.is_string() || value.is_number() || value.is_boolean())
    };
    let equals = |(field, value): (&String, &Value)| crate::Condition::Eq {
        field: field.clone(),
        value: value.clone(),
    };
    let conditions: Vec<_> = fields.iter().filter(indexable).map(equals).collect();
    (!conditions.is_empty()).then(|| crate::Filter::new(crate::Condition::And { conditions }))
}

#[cfg(test)]
#[path = "memory_store_tests.rs"]
mod tests;
