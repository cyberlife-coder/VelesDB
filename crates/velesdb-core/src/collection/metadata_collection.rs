//! `MetadataCollection`: payload-only storage without vectors.
//!
//! Ideal for reference tables, catalogs, and structured metadata.
//! Supports CRUD and VelesQL queries on payload — NOT vector search.
//!
//! # Design
//!
//! `MetadataCollection` is a pure newtype over `Collection` — all operations
//! delegate to the single `inner` instance, matching the `VectorCollection` pattern
//! and eliminating any dual-storage desync risk (C-02).

use std::collections::HashMap;
use std::path::PathBuf;

use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::{Point, SearchResult};

/// A metadata-only collection storing structured payloads without vector indexes.
///
/// # Examples
///
/// ```rust,no_run
/// use velesdb_core::{MetadataCollection, Point};
/// use serde_json::json;
///
/// let coll = MetadataCollection::create("./data/products".into(), "products")?;
///
/// coll.upsert(vec![
///     Point::metadata_only(1, json!({"name": "Widget", "price": 9.99})),
/// ])?;
/// # Ok::<(), velesdb_core::Error>(())
/// ```
#[derive(Clone)]
pub struct MetadataCollection {
    /// Single source of truth — all operations delegate here (C-02 pure newtype).
    pub(crate) inner: Collection,
}

impl MetadataCollection {
    // -------------------------------------------------------------------------
    // Lifecycle
    // -------------------------------------------------------------------------

    /// Creates a new `MetadataCollection`.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or storage fails.
    pub fn create(path: PathBuf, name: &str) -> Result<Self> {
        Ok(Self {
            inner: Collection::create_metadata_only(path, name)?,
        })
    }

    /// Opens an existing `MetadataCollection` from disk.
    ///
    /// # Errors
    ///
    /// Returns an error if config or storage cannot be opened.
    pub fn open(path: PathBuf) -> Result<Self> {
        Ok(Self {
            inner: Collection::open(path)?,
        })
    }

    /// Consumes `self` and returns a [`VectorCollection`](super::VectorCollection)
    /// **structural view** over this metadata collection's shared `inner` store.
    ///
    /// Exact mirror of
    /// [`GraphCollection::into_vector_view`](super::GraphCollection::into_vector_view)
    /// — see that method for the full contract (purely structural re-wrap, no
    /// vector-kind assertion, Python-binding-only rationale).
    #[must_use]
    pub fn into_vector_view(self) -> super::VectorCollection {
        super::VectorCollection { inner: self.inner }
    }

    /// Flushes to disk.
    ///
    /// Issue #423: This fast-path flush skips `vectors.idx` serialization.
    /// The WAL provides crash recovery for the vector index.
    ///
    /// # Errors
    ///
    /// Returns an error if the flush fails.
    pub fn flush(&self) -> Result<()> {
        self.inner.flush()
    }

    /// Full durability flush including `vectors.idx` serialization.
    ///
    /// Issue #423: Use on graceful shutdown to avoid a full WAL replay
    /// on the next startup.
    ///
    /// # Errors
    ///
    /// Returns an error if the flush fails.
    pub fn flush_full(&self) -> Result<()> {
        self.inner.flush_full()
    }

    // -------------------------------------------------------------------------
    // Metadata
    // -------------------------------------------------------------------------

    /// Returns the collection name.
    #[must_use]
    pub fn name(&self) -> String {
        self.inner.config().name
    }

    /// Returns the number of items in the collection.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns `true` if the collection is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Returns the collection configuration.
    #[must_use]
    pub fn config(&self) -> crate::collection::CollectionConfig {
        self.inner.config()
    }

    /// Returns `true` — metadata collections are always metadata-only.
    #[must_use]
    pub fn is_metadata_only(&self) -> bool {
        true
    }

    /// Inserts or updates metadata-only points (convenience alias for `upsert`).
    ///
    /// # Errors
    ///
    /// Returns an error if a point carries a non-empty vector.
    pub fn upsert_metadata(&self, points: impl IntoIterator<Item = Point>) -> Result<()> {
        self.upsert(points)
    }

    /// Returns all stored IDs.
    #[must_use]
    pub fn all_ids(&self) -> Vec<u64> {
        self.inner.all_ids()
    }

    /// Returns the next batch of points for scroll iteration.
    ///
    /// Delegates to the inner collection's `scroll_batch` (parallel
    /// implementation to [`VectorCollection::scroll_batch`](crate::VectorCollection::scroll_batch)).
    ///
    /// # Errors
    ///
    /// Returns an error if `batch_size` is 0, or, on a collection a `Database`
    /// serves, a [`GuardRailKind::Capacity`](crate::error::GuardRailKind::Capacity)
    /// refusal when it is above `search.max_results`.
    pub fn scroll_batch(
        &self,
        cursor: Option<u64>,
        batch_size: usize,
        filter: Option<&crate::filter::Filter>,
    ) -> Result<crate::collection::ScrollBatch> {
        self.inner.scroll_within_ceiling(cursor, batch_size, filter)
    }

    // -------------------------------------------------------------------------
    // CRUD
    // -------------------------------------------------------------------------

    /// Inserts or updates metadata points (must have no vector).
    ///
    /// # Errors
    ///
    /// Returns an error if a point carries a non-empty vector,
    /// or if storage operations fail.
    pub fn upsert(&self, points: impl IntoIterator<Item = Point>) -> Result<()> {
        let points: Vec<Point> = points.into_iter().collect();
        // The write rule every surface applies (`VELES-014` for a vector).
        self.inner.validate_points_for_upsert(&points)?;
        self.inner.upsert_metadata(points)
    }

    /// Retrieves items by IDs.
    ///
    /// # Errors
    ///
    /// That of a row that is there and cannot be read: `None` says that there
    /// is none.
    pub fn get(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        self.inner.get(ids)
    }

    /// Deletes items by IDs.
    ///
    /// # Errors
    ///
    /// Returns an error if storage operations fail.
    pub fn delete(&self, ids: &[u64]) -> Result<()> {
        self.inner.delete(ids)
    }

    /// Deletes items by IDs and returns how many of them held an item.
    ///
    /// Same delete as [`delete`](Self::delete); the count is what it
    /// removed — a missing id counts zero, an id repeated in `ids` once.
    ///
    /// # Errors
    ///
    /// Returns an error if storage operations fail.
    pub fn delete_counted(&self, ids: &[u64]) -> Result<usize> {
        self.inner.delete_counted(ids)
    }

    // -------------------------------------------------------------------------
    // Text search
    // -------------------------------------------------------------------------

    /// Performs BM25 full-text search over payloads.
    ///
    /// # Errors
    ///
    /// Returns an error if storage retrieval fails.
    pub fn text_search(&self, query: &str, k: usize) -> Result<Vec<SearchResult>> {
        // `search.max_results` bounds the caller-visible row count (#2591):
        // a `k` above it is refused; no `Database`, no ceiling.
        self.inner
            .text_search(query, self.inner.admit_result_rows(k)?)
    }

    /// Performs vector similarity search.
    ///
    /// Note: metadata-only collections have no vectors, so this will
    /// return an empty result set.
    ///
    /// # Errors
    ///
    /// Returns an error if the search fails.
    pub fn search(&self, query: &[f32], k: usize) -> Result<Vec<SearchResult>> {
        self.inner.search(query, self.inner.admit_result_rows(k)?)
    }

    // -------------------------------------------------------------------------
    // VelesQL
    // -------------------------------------------------------------------------

    /// Executes a `VelesQL` query.
    ///
    /// It reads this collection's rows alone: an aggregation (use
    /// `execute_aggregate`), a scalar subquery, and a JOIN, a set-operation
    /// operand or a MATCH `@collection` on another collection are refused
    /// with `VELES-010` — run those through the `Database`.
    ///
    /// # Errors
    ///
    /// Returns an error if the query is invalid or execution fails.
    pub fn execute_query(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<SearchResult>> {
        // `search.max_results` bounds the caller-visible row count (#2591):
        // above it the request is refused; no `Database`, no ceiling.
        let own = self.inner.own_read(query)?;
        self.inner
            .within_ceiling(&own, || self.inner.execute_query(&own, params), Vec::len)
    }

    /// Executes a raw VelesQL string.
    ///
    /// It reads this collection's rows alone: an aggregation (use
    /// `execute_aggregate`), a scalar subquery, and a JOIN, a set-operation
    /// operand or a MATCH `@collection` on another collection are refused
    /// with `VELES-010` — run those through the `Database`.
    ///
    /// # Errors
    ///
    /// Returns an error if parsing or execution fails.
    pub fn execute_query_str(
        &self,
        sql: &str,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<SearchResult>> {
        let query = self.inner.parse_query(sql)?;
        self.execute_query(&query, params)
    }
}
