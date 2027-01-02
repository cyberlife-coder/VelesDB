//! CRUD and index-mutation operations for `VectorCollection`.

use crate::error::Result;
use crate::point::Point;

use super::VectorCollection;

impl VectorCollection {
    /// Bulk upsert optimized for high-throughput import. It leaves the rows
    /// [`Self::upsert`] leaves: a point replaces the one its id stores.
    ///
    /// # Errors
    ///
    /// Returns an error if any point has a mismatched dimension.
    pub fn upsert_bulk(&self, points: &[Point]) -> Result<usize> {
        self.inner.upsert_bulk(points)
    }

    /// Bulk insert from contiguous flat slices (zero-copy from numpy / FFI).
    ///
    /// Accepts a flat `f32` slice of shape `(n, dimension)` in row-major order
    /// plus a matching `u64` ID slice of length `n`. Avoids per-row `Vec<f32>`
    /// allocation, saving ~293 MB for 100K vectors at 768D.
    ///
    /// A row already stored keeps its sparse vectors, which the buffer has no
    /// place for, and its payload when `payloads` is `None`; a `None` among
    /// `payloads` deletes it.
    ///
    /// # Errors
    ///
    /// - Returns [`crate::error::Error::InvalidVector`] if `vectors.len() != ids.len() * dimension`.
    /// - Returns [`crate::error::Error::DimensionMismatch`] if `dimension` mismatches the collection.
    pub fn upsert_bulk_from_raw(
        &self,
        vectors: &[f32],
        ids: &[u64],
        dimension: usize,
        payloads: Option<&[Option<serde_json::Value>]>,
    ) -> Result<usize> {
        self.inner
            .upsert_bulk_from_raw(vectors, ids, dimension, payloads)
    }

    /// Inserts or updates points in the collection.
    ///
    /// # Errors
    ///
    /// - Returns an error if any point's dimension does not match the collection.
    /// - Returns an error if storage operations fail.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, Point, StorageMode};
    /// # use serde_json::json;
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// coll.upsert(vec![
    ///     Point::new(1, vec![0.1; 128], Some(json!({"title": "Hello"}))),
    ///     Point::new(2, vec![0.2; 128], None),
    /// ])?;
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn upsert(&self, points: impl IntoIterator<Item = Point>) -> Result<()> {
        self.inner.upsert(points)
    }

    /// Retrieves points by IDs, returning `None` for missing entries.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, StorageMode};
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// let points = coll.get(&[1, 2, 3])?;
    /// for (id, maybe_point) in [1, 2, 3].iter().zip(&points) {
    ///     if let Some(p) = maybe_point {
    ///         println!("Found point {id} with payload {:?}", p.payload);
    ///     }
    /// }
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// That of a row that is there and cannot be read: `None` says that there
    /// is none.
    pub fn get(&self, ids: &[u64]) -> Result<Vec<Option<Point>>> {
        self.inner.get(ids)
    }

    /// Deletes points by IDs.
    ///
    /// Missing IDs are silently ignored.
    ///
    /// # Errors
    ///
    /// - Returns an error if storage operations fail.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, StorageMode};
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// coll.delete(&[1, 2, 3])?;
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn delete(&self, ids: &[u64]) -> Result<()> {
        self.inner.delete(ids)
    }

    /// Deletes points by IDs and returns how many of them held a point.
    ///
    /// Same delete as [`delete`](Self::delete); the count is what it
    /// removed — a missing id counts zero, an id repeated in `ids` once.
    ///
    /// # Errors
    ///
    /// - Returns an error if storage operations fail.
    pub fn delete_counted(&self, ids: &[u64]) -> Result<usize> {
        self.inner.delete_counted(ids)
    }

    /// Inserts or updates metadata-only points (no vectors).
    ///
    /// # Errors
    ///
    /// - Returns an error if storage operations fail.
    pub fn upsert_metadata(
        &self,
        points: impl IntoIterator<Item = crate::point::Point>,
    ) -> Result<()> {
        self.inner.upsert_metadata(points)
    }

    /// Creates a secondary metadata index on a payload field.
    ///
    /// # Errors
    ///
    /// - Returns an error if the index already exists or storage fails.
    pub fn create_index(&self, field: &str) -> Result<()> {
        self.inner.create_index(field)
    }

    /// Creates a property index for O(1) equality lookups.
    ///
    /// # Errors
    ///
    /// - Returns an error if the index already exists or storage fails.
    pub fn create_property_index(&self, label: &str, property: &str) -> Result<()> {
        self.inner.create_property_index(label, property)
    }

    /// Creates a range index for O(log n) range queries.
    ///
    /// # Errors
    ///
    /// - Returns an error if the index already exists or storage fails.
    pub fn create_range_index(&self, label: &str, property: &str) -> Result<()> {
        self.inner.create_range_index(label, property)
    }

    /// Drops an index, returning `true` if an index was removed.
    ///
    /// # Errors
    ///
    /// - Returns an error if the drop operation fails.
    pub fn drop_index(&self, label: &str, property: &str) -> Result<bool> {
        self.inner.drop_index(label, property)
    }

    /// Adds a graph edge to the collection.
    ///
    /// # Errors
    ///
    /// Returns an error if the edge cannot be stored, among them
    /// `Error::SchemaValidation` when its properties nest deeper than
    /// [`MAX_VALUE_DEPTH`](crate::validation::MAX_VALUE_DEPTH).
    pub fn add_edge(&self, edge: crate::collection::GraphEdge) -> Result<()> {
        self.inner.add_edge(edge)
    }

    /// Removes a graph edge by ID. Returns `true` if the edge existed, and
    /// `false` also when the removal failed: [`Self::try_remove_edge`] tells
    /// the two apart.
    #[must_use]
    pub fn remove_edge(&self, edge_id: u64) -> bool {
        self.inner.remove_edge(edge_id)
    }

    /// Removes a graph edge by ID; `Ok(false)` only when there was no such
    /// edge.
    ///
    /// # Errors
    ///
    /// `Error::CollectionDropped` when the collection was deleted since the
    /// handle was opened, `Error::Storage` when the edge log refuses the
    /// removal, which leaves the edge in place.
    pub fn try_remove_edge(&self, edge_id: u64) -> Result<bool> {
        self.inner.try_remove_edge(edge_id)
    }

    /// Returns outgoing edges from a node.
    #[must_use]
    pub fn get_outgoing_edges(&self, node_id: u64) -> Vec<crate::collection::GraphEdge> {
        self.inner.get_outgoing_edges(node_id)
    }

    /// Returns the highest edge ID in the graph, if any.
    #[must_use]
    pub fn max_edge_id(&self) -> Option<u64> {
        self.inner.max_edge_id()
    }

    /// Returns `true` when an edge with `edge_id` exists.
    #[must_use]
    pub fn edge_exists(&self, edge_id: u64) -> bool {
        self.inner.edge_exists(edge_id)
    }

    /// Performs BFS traversal from a source node over the collection's
    /// shared edge store.
    ///
    /// Edges are a first-class, kind-agnostic feature (see
    /// [`Self::add_edge`] and `docs/TECH_DEBT_REGISTRY.md` §F2.2 R1.2c): they can
    /// be created on any collection kind via REST `/relations` or the
    /// agent-memory wedge (`velesdb-memory`), so traversal must be reachable
    /// from `VectorCollection` too — mirroring
    /// [`GraphCollection::traverse_bfs`](crate::GraphCollection::traverse_bfs).
    ///
    /// Traversal that finds nothing reachable returns an empty `Vec`.
    #[must_use]
    pub fn traverse_bfs(
        &self,
        source_id: u64,
        config: &crate::collection::TraversalConfig,
    ) -> Vec<crate::collection::TraversalResult> {
        self.inner.traverse_bfs_config(source_id, config)
    }
}
