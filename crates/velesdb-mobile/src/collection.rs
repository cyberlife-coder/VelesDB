//! `VelesCollection` — UniFFI-exported collection operations for mobile.

use std::sync::Arc;

use velesdb_core::{
    Database as CoreDatabase, Filter, GatedRead, QueryOperationKind,
    VectorCollection as CoreCollection,
};

use crate::types::{
    IndividualSearchRequest, MobileAdvancedConfig, MobileCollectionDiagnostics,
    MobileCollectionStats, MobileIndexInfo, MobileQueryLimits, MobileStreamingConfig,
    SearchQuality, SearchResult, VelesError, VelesPoint,
};

// ============================================================================
// Collection
// ============================================================================

/// A collection of vectors with associated metadata.
///
/// `inner` is a *detached* core collection leaf with no observer reference, so
/// every governed read is routed back through the owning database's
/// control-plane gate (`db.gated_search` / `db.authorize_read`) rather than
/// hitting the leaf directly — restoring observer governance for the mobile
/// direct-search API (audit F-5.4, #1392). Reads with no observer registered
/// take a single `Option` check and then the same leaf call as before
/// (zero-overhead contract).
#[derive(uniffi::Object)]
pub struct VelesCollection {
    pub(crate) inner: CoreCollection,
    /// Shared handle to the owning database, carrying the read gate.
    pub(crate) db: Arc<CoreDatabase>,
    /// Collection name, used to address the gate.
    pub(crate) name: String,
}

/// Maps a batch of core search results into the UniFFI `SearchResult` shape
/// (id + score, payload dropped — the mobile direct-search API is id/score
/// oriented). Shared by every gated read leaf that drops the payload;
/// `query` keeps it and `multi_query_search_ids` maps `(id, score)` pairs,
/// so those two build their own.
pub(crate) fn to_mobile_results(results: Vec<velesdb_core::SearchResult>) -> Vec<SearchResult> {
    results
        .into_iter()
        .map(|r| SearchResult {
            id: r.point.id,
            score: r.score,
            payload: None,
        })
        .collect()
}

/// AND-composes a caller filter with an observer scope filter. The result
/// matches only rows satisfying both, so composing a scope can only narrow.
pub(crate) fn and_scope(caller: Option<Filter>, scope: Option<Filter>) -> Option<Filter> {
    use velesdb_core::Condition;
    match (caller, scope) {
        (None, None) => None,
        (Some(c), None) => Some(c),
        (None, Some(s)) => Some(s),
        (Some(c), Some(s)) => Some(Filter::new(Condition::And {
            conditions: vec![c.condition, s.condition],
        })),
    }
}

/// Fails a non-`GatedRead` read closed when the observer returned a scope
/// filter the leaf cannot apply (id/score-only leaves with no metadata-filtered
/// twin). Refusing to run unscoped is the safe default — never widen past the
/// observer's narrowing.
pub(crate) fn deny_if_scoped(scope: Option<Filter>, context: &str) -> Result<(), VelesError> {
    if scope.is_some() {
        return Err(VelesError::database(format!(
            "{context} cannot honor the governance scope filter returned by the observer \
             (this entry point has no metadata-filtered leaf); refusing to run unscoped"
        )));
    }
    Ok(())
}

#[uniffi::export]
impl VelesCollection {
    /// Searches for the k nearest neighbors to the query vector.
    ///
    /// # Arguments
    ///
    /// * `vector` - Query vector
    /// * `limit` - Maximum number of results to return
    ///
    /// # Returns
    ///
    /// Vector of search results sorted by similarity.
    pub fn search(&self, vector: Vec<f32>, limit: u32) -> Result<Vec<SearchResult>, VelesError> {
        let results = self.db.gated_search(
            &self.name,
            None,
            None,
            GatedRead::Dense {
                query: &vector,
                k: usize::try_from(limit).unwrap_or(usize::MAX),
                ef: None,
                quality: None,
                filter: None,
            },
        )?;

        Ok(to_mobile_results(results))
    }

    /// Searches with a specific quality profile controlling recall/latency.
    ///
    /// # Arguments
    ///
    /// * `vector` - Query vector
    /// * `limit` - Maximum number of results to return
    /// * `quality` - Search quality profile (Fast, Balanced, Accurate, etc.).
    ///   `Custom`'s `ef` and `Adaptive`'s bounds must lie in the `ef_search`
    ///   range, 16 to 4096.
    ///
    /// # Returns
    ///
    /// Vector of search results sorted by similarity.
    ///
    /// # Errors
    ///
    /// Returns [`VelesError::Database`] when a `Custom` or `Adaptive` ef falls
    /// outside that range (#2275), or when the search itself fails.
    pub fn search_with_quality(
        &self,
        vector: Vec<f32>,
        limit: u32,
        quality: SearchQuality,
    ) -> Result<Vec<SearchResult>, VelesError> {
        let results = self.db.gated_search(
            &self.name,
            None,
            None,
            GatedRead::Dense {
                query: &vector,
                k: usize::try_from(limit).unwrap_or(usize::MAX),
                ef: None,
                quality: Some(quality.try_into()?),
                filter: None,
            },
        )?;

        Ok(to_mobile_results(results))
    }

    /// Inserts or updates a single point.
    ///
    /// # Arguments
    ///
    /// * `point` - The point to upsert
    pub fn upsert(&self, point: VelesPoint) -> Result<(), VelesError> {
        let core_point = parse_point(point)?;
        self.inner.upsert(vec![core_point])?;
        Ok(())
    }

    /// Inserts or updates multiple points in batch.
    ///
    /// # Arguments
    ///
    /// * `points` - Points to upsert
    pub fn upsert_batch(&self, points: Vec<VelesPoint>) -> Result<(), VelesError> {
        let core_points: Result<Vec<velesdb_core::Point>, VelesError> =
            points.into_iter().map(parse_point).collect();

        self.inner.upsert(core_points?)?;
        Ok(())
    }

    /// Deletes a point by ID.
    pub fn delete(&self, id: u64) -> Result<(), VelesError> {
        self.inner.delete(&[id])?;
        Ok(())
    }

    /// Returns the number of points in the collection.
    ///
    /// The count is a collection read, so it passes the read gate like every
    /// other read: a denial fails it, and a scope — there are no rows to
    /// narrow — refuses it rather than leak the unscoped count.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    #[allow(clippy::cast_possible_truncation)]
    pub fn count(&self) -> Result<u64, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "count")?;
        Ok(self.inner.config().point_count as u64)
    }

    /// Returns the vector dimension.
    ///
    /// Collection config is a collection read — the same data gated
    /// `get_stats` returns — so it passes the read gate too.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    #[allow(clippy::cast_possible_truncation)]
    pub fn dimension(&self) -> Result<u32, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "dimension")?;
        Ok(self.inner.config().dimension as u32)
    }

    /// Gets points by their IDs.
    ///
    /// The lookup passes the database's read gate, as every other read does:
    /// a denial fails it, and a point outside a scope the gate returns is
    /// skipped like a missing one.
    ///
    /// # Arguments
    ///
    /// * `ids` - List of point IDs to retrieve
    ///
    /// # Returns
    ///
    /// Vector of points found. Missing IDs are silently skipped.
    ///
    /// # Errors
    ///
    /// Returns the read gate's denial, or the error of a point that is there
    /// and cannot be read.
    pub fn get(&self, ids: Vec<u64>) -> Result<Vec<VelesPoint>, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        Ok(self
            .inner
            .get(&ids)?
            .into_iter()
            .flatten()
            .filter(|p| {
                scope
                    .as_ref()
                    .is_none_or(|f| f.matches_point(p.id, p.payload.as_ref()))
            })
            .map(VelesPoint::from)
            .collect())
    }

    /// Gets a single point by ID, through the read gate like [`Self::get`].
    ///
    /// # Arguments
    ///
    /// * `id` - Point ID to retrieve
    ///
    /// # Returns
    ///
    /// The point if found, None otherwise.
    ///
    /// # Errors
    ///
    /// Returns the read gate's denial.
    pub fn get_by_id(&self, id: u64) -> Result<Option<VelesPoint>, VelesError> {
        Ok(self.get(vec![id])?.into_iter().next())
    }

    /// Checks if this is a metadata-only collection, through the same
    /// gate as `dimension`.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn is_metadata_only(&self) -> Result<bool, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "is_metadata_only")?;
        Ok(self.inner.config().metadata_only)
    }

    /// Performs full-text search using BM25.
    ///
    /// # Arguments
    ///
    /// * `query` - Text query to search for
    /// * `limit` - Maximum number of results to return
    ///
    /// # Returns
    ///
    /// Vector of search results sorted by BM25 score.
    pub fn text_search(&self, query: String, limit: u32) -> Result<Vec<SearchResult>, VelesError> {
        let results = self.db.gated_search(
            &self.name,
            None,
            None,
            GatedRead::Text {
                query: &query,
                k: usize::try_from(limit).unwrap_or(usize::MAX),
                filter: None,
            },
        )?;

        Ok(to_mobile_results(results))
    }

    /// Performs hybrid search combining vector similarity and BM25 text search.
    ///
    /// # Arguments
    ///
    /// * `vector` - Query vector for similarity search
    /// * `text_query` - Text query for BM25 search
    /// * `limit` - Maximum number of results
    /// * `vector_weight` - Weight for vector similarity (0.0-1.0)
    ///
    /// # Returns
    ///
    /// Vector of search results sorted by fused score.
    pub fn hybrid_search(
        &self,
        vector: Vec<f32>,
        text_query: String,
        limit: u32,
        vector_weight: f32,
    ) -> Result<Vec<SearchResult>, VelesError> {
        let results = self.db.gated_search(
            &self.name,
            None,
            None,
            GatedRead::Hybrid {
                vector: &vector,
                text: &text_query,
                k: usize::try_from(limit).unwrap_or(usize::MAX),
                alpha: Some(vector_weight),
                filter: None,
            },
        )?;

        Ok(to_mobile_results(results))
    }

    /// Searches with metadata filtering.
    ///
    /// # Arguments
    ///
    /// * `vector` - Query vector
    /// * `limit` - Maximum number of results
    /// * `filter_json` - JSON filter string (e.g., `{"condition": {"type": "eq", "field": "category", "value": "tech"}}`)
    ///
    /// # Returns
    ///
    /// Vector of search results matching the filter.
    pub fn search_with_filter(
        &self,
        vector: Vec<f32>,
        limit: u32,
        filter_json: String,
    ) -> Result<Vec<SearchResult>, VelesError> {
        // Parse filter JSON
        let filter: Filter = serde_json::from_str(&filter_json)
            .map_err(|e| VelesError::database(format!("Invalid filter JSON: {e}")))?;

        let results = self.db.gated_search(
            &self.name,
            None,
            None,
            GatedRead::Dense {
                query: &vector,
                k: usize::try_from(limit).unwrap_or(usize::MAX),
                ef: None,
                quality: None,
                filter: Some(&filter),
            },
        )?;

        Ok(to_mobile_results(results))
    }

    /// Performs batch search for multiple query vectors in parallel.
    ///
    /// # Arguments
    ///
    /// * `searches` - List of search requests
    ///
    /// # Returns
    ///
    /// List of result lists (one per query vector).
    pub fn batch_search(
        &self,
        searches: Vec<IndividualSearchRequest>,
    ) -> Result<Vec<Vec<SearchResult>>, VelesError> {
        let query_refs: Vec<&[f32]> = searches.iter().map(|s| s.vector.as_slice()).collect();

        let filters: Result<Vec<Option<Filter>>, VelesError> = searches
            .iter()
            .map(|s| {
                s.filter
                    .as_ref()
                    .map(|f_json| {
                        serde_json::from_str(f_json).map_err(|e| {
                            VelesError::database(format!("Invalid filter JSON in batch: {e}"))
                        })
                    })
                    .transpose()
            })
            .collect();

        // The batch goes through the read gate as a whole, which reports it:
        // any observer scope filter is ANDed into every per-query filter so
        // the filtered leaf enforces the narrowing (a denial never runs it).
        let max_top_k = searches.iter().map(|s| s.top_k).max().unwrap_or(10);
        let all_results = self.db.run_gated_read(
            &self.name,
            QueryOperationKind::VectorSearch,
            None,
            None,
            |scope| -> Result<_, VelesError> {
                let filters: Vec<Option<Filter>> = filters?
                    .into_iter()
                    .map(|f| and_scope(f, scope.clone()))
                    .collect();
                Ok(self.inner.search_batch_with_filters(
                    &query_refs,
                    usize::try_from(max_top_k).unwrap_or(usize::MAX),
                    &filters,
                )?)
            },
        )??;
        drop(query_refs);

        Ok(all_results
            .into_iter()
            .zip(searches)
            .map(
                |(mut results, s): (Vec<velesdb_core::SearchResult>, IndividualSearchRequest)| {
                    results.truncate(usize::try_from(s.top_k).unwrap_or(usize::MAX));
                    to_mobile_results(results)
                },
            )
            .collect())
    }

    /// Performs text search with metadata filtering.
    ///
    /// # Arguments
    ///
    /// * `query` - Text query
    /// * `limit` - Maximum number of results
    /// * `filter_json` - JSON filter string
    pub fn text_search_with_filter(
        &self,
        query: String,
        limit: u32,
        filter_json: String,
    ) -> Result<Vec<SearchResult>, VelesError> {
        let filter: Filter = serde_json::from_str(&filter_json)
            .map_err(|e| VelesError::database(format!("Invalid filter JSON: {e}")))?;

        let results = self.db.gated_search(
            &self.name,
            None,
            None,
            GatedRead::Text {
                query: &query,
                k: usize::try_from(limit).unwrap_or(usize::MAX),
                filter: Some(&filter),
            },
        )?;

        Ok(to_mobile_results(results))
    }

    /// Performs hybrid search with metadata filtering.
    ///
    /// # Arguments
    ///
    /// * `vector` - Query vector
    /// * `text_query` - Text query
    /// * `limit` - Maximum number of results
    /// * `vector_weight` - Weight for vector similarity (0.0-1.0)
    /// * `filter_json` - JSON filter string
    pub fn hybrid_search_with_filter(
        &self,
        vector: Vec<f32>,
        text_query: String,
        limit: u32,
        vector_weight: f32,
        filter_json: String,
    ) -> Result<Vec<SearchResult>, VelesError> {
        let filter: Filter = serde_json::from_str(&filter_json)
            .map_err(|e| VelesError::database(format!("Invalid filter JSON: {e}")))?;

        let results = self.db.gated_search(
            &self.name,
            None,
            None,
            GatedRead::Hybrid {
                vector: &vector,
                text: &text_query,
                k: usize::try_from(limit).unwrap_or(usize::MAX),
                alpha: Some(vector_weight),
                filter: Some(&filter),
            },
        )?;

        Ok(to_mobile_results(results))
    }

    /// Executes a read-only VelesQL query on this collection.
    ///
    /// The statement reads this collection, whatever its `FROM` names — the
    /// rule core owns for every collection handle
    /// ([`velesdb_core::Database::execute_handle_read`]): the top-level
    /// `FROM` and every `UNION` / `INTERSECT` / `EXCEPT` operand written
    /// with the same name (which stays usable as an alias, so `other.price`
    /// still resolves), a `JOIN` or scalar subquery on that same written
    /// name, `SELECT EDGES`, a `MATCH` (whatever a `_collection` parameter
    /// says) and the statement an `EXPLAIN` carries. A statement that reads
    /// any other collection — a `JOIN`, a scalar subquery, an operand or a
    /// MATCH `@collection` naming it — is refused (`VELES-010`): run it
    /// through the database's `execute_query`. `SHOW` / `DESCRIBE` run as
    /// written.
    ///
    /// # Arguments
    ///
    /// * `query_str` - VelesQL query string
    /// * `params_json` - Optional JSON object with query parameters
    ///
    /// # Returns
    ///
    /// Vector of search results. An aggregation (`COUNT`, `SUM`, `AVG`,
    /// `MIN`, `MAX`, or a `GROUP BY`) returns one result per group — one
    /// without `GROUP BY` — whose `payload` is the aggregate's JSON object,
    /// with id `0` and score `0`.
    ///
    /// # Errors
    ///
    /// A statement that writes (DDL, DML, `TRAIN`, `FLUSH`) is refused: it
    /// names its own target, so it runs through
    /// `VelesDatabase.execute_query`.
    ///
    /// # Example
    ///
    /// ```swift
    /// let results = try collection.query(
    ///     "SELECT * FROM vectors WHERE category = 'tech' LIMIT 10",
    ///     nil
    /// )
    /// ```
    pub fn query(
        &self,
        query_str: String,
        params_json: Option<String>,
    ) -> Result<Vec<SearchResult>, VelesError> {
        // Parse the VelesQL query
        let parsed = velesdb_core::velesql::Parser::parse(&query_str)
            .map_err(|e| VelesError::from_core("VelesQL parse error", e.into()))?;

        // Parse params from JSON if provided
        let params: std::collections::HashMap<String, serde_json::Value> = params_json
            .map(|json| serde_json::from_str(&json))
            .transpose()
            .map_err(|e| VelesError::database(format!("Invalid params JSON: {e}")))?
            .unwrap_or_default();

        // Execute through the owning database (not the detached collection
        // leaf) so the VelesQL read path passes the control-plane observer gate
        // — the detached `VectorCollection::execute_query` has no observer
        // reference and would bypass governance (audit F-5.4, #1392). Core's
        // handle read refuses a write and scopes the read to this collection.
        let results = self
            .db
            .execute_handle_read(&self.name, &parsed, &params)
            .map_err(|e| VelesError::from_core("Query execution failed", e))?
            .into_rows();

        Ok(results
            .into_iter()
            .map(|r| SearchResult {
                id: r.point.id,
                score: r.score,
                payload: r.point.payload.as_ref().map(|p| p.to_string()),
            })
            .collect())
    }

    // multi_query_search and multi_query_search_with_filter are in collection_sparse.rs

    /// Enables streaming ingestion on this collection.
    ///
    /// Must be called before [`stream_insert`](Self::stream_insert); otherwise
    /// stream inserts fail with "not configured". Calling it again replaces the
    /// existing ingester.
    ///
    /// # Arguments
    ///
    /// * `config` - Optional [`MobileStreamingConfig`]. `None` uses the engine
    ///   defaults (`buffer_size=10000`, `batch_size=128`, `flush_interval_ms=50`).
    pub fn enable_streaming(
        &self,
        config: Option<MobileStreamingConfig>,
    ) -> Result<(), VelesError> {
        let core_config = config.map_or_else(velesdb_core::StreamingConfig::default, |c| {
            velesdb_core::StreamingConfig::new(
                usize::try_from(c.buffer_size).unwrap_or(usize::MAX),
                usize::try_from(c.batch_size).unwrap_or(usize::MAX),
                c.flush_interval_ms,
            )
        });
        // Spawning the drain task needs an ambient runtime; enter the shared
        // streaming runtime so the task is scheduled on it and survives this call.
        let rt = crate::streaming_runtime::stream_runtime()?;
        let _guard = rt.enter();
        self.inner
            .enable_streaming(core_config)
            .map_err(|e| VelesError::from_core("Enable streaming failed", e))
    }

    /// Queues a batch of points for streaming ingestion.
    ///
    /// Requires [`enable_streaming`](Self::enable_streaming) to have been called
    /// first. Returns the number of points successfully queued.
    ///
    /// # Arguments
    ///
    /// * `points` - Points to queue for ingestion
    pub fn stream_insert(&self, points: Vec<VelesPoint>) -> Result<u64, VelesError> {
        let core_points: Result<Vec<velesdb_core::Point>, VelesError> =
            points.into_iter().map(parse_point).collect();

        let core_points = core_points?;
        // A point an upsert would refuse keeps core's code.
        self.inner.validate_points_for_upsert(&core_points)?;
        let queued = self
            .inner
            .stream_insert_batch(core_points)
            .map_err(|e| VelesError::database(format!("Stream insert failed: {e}")))?;
        Ok(u64::try_from(queued).unwrap_or(u64::MAX))
    }

    /// Flushes collection data to durable storage.
    pub fn flush(&self) -> Result<(), VelesError> {
        self.inner.flush()?;
        Ok(())
    }

    /// Compacts on-disk storage, reclaiming space left by deleted vectors.
    ///
    /// Returns the number of bytes reclaimed.
    pub fn compact_storage(&self) -> Result<u64, VelesError> {
        Ok(u64::try_from(self.inner.compact_storage()?).unwrap_or(u64::MAX))
    }

    /// Returns the current query guardrail limits for this collection,
    /// through the read gate (collection config is a collection read).
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn guard_rails(&self) -> Result<MobileQueryLimits, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "guard_rails")?;
        Ok(self.inner.guard_rails().limits().into())
    }

    /// Applies post-creation overrides to advanced configuration fields
    /// (`pq_rescore_oversampling`, `deferred_indexing`,
    /// `async_index_builder`) and persists the updated config. Each `Some`
    /// field is applied; each `None` field is left unchanged.
    ///
    /// A setting the collection does not run yet takes effect at once; a
    /// change to a deferred indexer or an async index builder it already
    /// runs takes effect at the next open, and `pending_reopen` names it.
    pub fn apply_advanced_config(&self, config: MobileAdvancedConfig) -> Result<(), VelesError> {
        self.inner.apply_advanced_config(
            config.pq_rescore_oversampling.map(Some),
            config.deferred_indexing.map(|c| Some(c.into())),
            config.async_index_builder.map(|c| Some(c.into())),
        )?;
        Ok(())
    }

    /// Streaming settings persisted by `apply_advanced_config` that are not in
    /// force yet and will be after the next open, by config field name
    /// (`deferred_indexing`, `async_index_builder`). Empty when all are live.
    /// # Errors
    ///
    /// Returns the read gate's refusal (collection config is a collection read).
    pub fn pending_reopen(&self) -> Result<Vec<String>, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "pending_reopen")?;
        Ok(self
            .inner
            .pending_reopen()
            .into_iter()
            .map(|setting| setting.field_name().to_string())
            .collect())
    }

    /// Returns all point IDs currently present in the collection.
    ///
    /// A listing of the collection's rows — a read the gate decides: a denial
    /// fails it, and a scope, which ids cannot be filtered by, refuses it.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn all_ids(&self) -> Result<Vec<u64>, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "all_ids")?;
        Ok(self.inner.all_ids())
    }

    /// Creates a secondary metadata index for a payload field.
    pub fn create_index(&self, field_name: String) -> Result<(), VelesError> {
        self.inner.create_index(&field_name)?;
        Ok(())
    }

    /// Checks whether a secondary metadata index exists for a field.
    ///
    /// Index metadata is a collection read — gated like `list_indexes`
    /// (Tauri's precedent for index getters).
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn has_secondary_index(&self, field_name: String) -> Result<bool, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "has_secondary_index")?;
        Ok(self.inner.has_secondary_index(&field_name))
    }

    /// Creates a graph/property index for equality lookups.
    pub fn create_property_index(&self, label: String, property: String) -> Result<(), VelesError> {
        self.inner.create_property_index(&label, &property)?;
        Ok(())
    }

    /// Creates a graph/range index for range queries.
    pub fn create_range_index(&self, label: String, property: String) -> Result<(), VelesError> {
        self.inner.create_range_index(&label, &property)?;
        Ok(())
    }

    /// Checks if a property index exists, gated like `list_indexes`.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn has_property_index(&self, label: String, property: String) -> Result<bool, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "has_property_index")?;
        Ok(self.inner.has_property_index(&label, &property))
    }

    /// Checks if a range index exists, gated like `list_indexes`.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn has_range_index(&self, label: String, property: String) -> Result<bool, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "has_range_index")?;
        Ok(self.inner.has_range_index(&label, &property))
    }

    /// Lists all index definitions on this collection — index metadata is a
    /// collection read (Tauri gates `list_indexes` the same way).
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn list_indexes(&self) -> Result<Vec<MobileIndexInfo>, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "list_indexes")?;
        Ok(self
            .inner
            .list_indexes()
            .into_iter()
            .map(MobileIndexInfo::from)
            .collect())
    }

    /// Drops an index and returns true when something was removed.
    pub fn drop_index(&self, label: String, property: String) -> Result<bool, VelesError> {
        Ok(self.inner.drop_index(&label, &property)?)
    }

    /// Estimated heap bytes of every index `list_indexes` lists (secondary,
    /// graph property and range); the HNSW graph is not counted.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn indexes_memory_usage(&self) -> Result<u64, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "indexes_memory_usage")?;
        Ok(u64::try_from(self.inner.indexes_memory_usage()).unwrap_or(u64::MAX))
    }

    /// Runs ANALYZE and returns fresh statistics for this collection.
    ///
    /// Statistics are a collection read, decided exactly as `get_stats`:
    /// a denial fails the call and a scope refuses it.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal, or the analysis failure.
    pub fn analyze(&self) -> Result<MobileCollectionStats, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "analyze")?;
        Ok(self.inner.analyze()?.into())
    }

    /// Returns the latest known collection statistics snapshot.
    ///
    /// Statistics are a collection read: a denial fails the call, and a scope
    /// — there are no rows to narrow — refuses it.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn get_stats(&self) -> Result<MobileCollectionStats, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "get_stats")?;
        Ok(self.inner.get_stats().into())
    }

    /// Returns a health/readiness diagnostics snapshot for this collection.
    ///
    /// Diagnostics carry the point count — a read the gate decides: a denial
    /// fails it, and a scope refuses it.
    ///
    /// # Errors
    ///
    /// Returns the read gate's refusal.
    pub fn diagnostics(&self) -> Result<MobileCollectionDiagnostics, VelesError> {
        let scope = self
            .db
            .authorize_read(&self.name, QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "diagnostics")?;
        Ok(self.inner.diagnostics().into())
    }
}

/// Converts a [`VelesPoint`] into a core point, parsing the optional JSON
/// payload and checking its sparse vectors.
pub(crate) fn parse_point(p: VelesPoint) -> Result<velesdb_core::Point, VelesError> {
    let payload = p
        .payload
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(|e| VelesError::database(format!("Invalid JSON payload: {e}")))?;
    let named = p.sparse_vectors.map(|named| {
        let named = named.into_iter();
        named
            .map(|(name, vector)| Ok((name, VelesCollection::to_core_sparse_vector(&vector)?)))
            .collect::<Result<_, VelesError>>()
    });
    Ok(velesdb_core::Point::with_sparse(
        p.id,
        p.vector,
        payload,
        named.transpose()?,
    ))
}

// Sparse vector operations are in collection_sparse.rs

#[cfg(test)]
#[path = "collection_query_tests.rs"]
mod query_tests;
