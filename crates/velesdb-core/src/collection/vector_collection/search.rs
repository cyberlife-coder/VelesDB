//! Search, match, aggregation, and query execution for `VectorCollection`.

use std::collections::HashMap;

use crate::error::Result;
use crate::point::SearchResult;

use super::VectorCollection;

impl VectorCollection {
    /// `k`, refused when it is above the `search.max_results` ceiling a
    /// `Database` pushed at open (#2591); a direct
    /// `VectorCollection::create`/`open` has no ceiling. The row-returning
    /// query surfaces (`execute_query`, `execute_match`, ...) refuse a
    /// `LIMIT` above it, and a result that would pass it.
    fn admit_k(&self, k: usize) -> Result<usize> {
        self.inner.admit_result_rows(k)
    }

    /// Performs kNN vector search using the HNSW index.
    ///
    /// Returns the `k` nearest neighbors ordered by ascending distance. A
    /// collection opened through a `Database` refuses a `k` above its
    /// `search.max_results`.
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    /// - Returns an error if the HNSW index is not initialized.
    /// - Returns [`crate::Error::GuardRail`] if `k` is above the
    ///   `search.max_results` ceiling.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, StorageMode};
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// let results = coll.search(&vec![0.1; 128], 10)?;
    /// for r in &results {
    ///     println!("id={} score={}", r.point.id, r.score);
    /// }
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn search(&self, query: &[f32], k: usize) -> Result<Vec<SearchResult>> {
        self.inner.search(query, self.admit_k(k)?)
    }

    /// Performs full-text BM25 search over indexed payload fields.
    ///
    /// Returns up to `k` results ranked by BM25 relevance score.
    ///
    /// # Errors
    ///
    /// - Returns an error if storage retrieval fails.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, StorageMode};
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// let results = coll.text_search("machine learning", 5)?;
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn text_search(&self, query: &str, k: usize) -> Result<Vec<SearchResult>> {
        self.inner.text_search(query, self.admit_k(k)?)
    }

    /// Performs kNN search with an explicit `ef_search` override.
    ///
    /// Higher `ef_search` values improve recall at the cost of latency.
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    pub fn search_with_ef(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .search_with_ef(query, self.admit_k(k)?, ef_search)
    }

    /// Performs kNN search with a specific [`crate::SearchQuality`] profile.
    ///
    /// Use this instead of [`Self::search_with_ef`] when you want named
    /// quality modes like [`crate::SearchQuality::AutoTune`] that compute ef
    /// dynamically.
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    pub fn search_with_quality(
        &self,
        query: &[f32],
        k: usize,
        quality: crate::SearchQuality,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .search_with_quality(query, self.admit_k(k)?, quality)
    }

    /// Performs kNN search with a metadata filter applied post-retrieval.
    ///
    /// Runs at the collection's configured search quality; to tune the
    /// filtered walk use [`Self::search_with_quality_and_filter`].
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    /// - Returns an error if the filter references an unsupported field type.
    pub fn search_with_filter(
        &self,
        query: &[f32],
        k: usize,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .search_with_filter(query, self.admit_k(k)?, filter)
    }

    /// Performs kNN search with a [`crate::SearchQuality`] profile and a
    /// metadata filter.
    ///
    /// The filtered counterpart of [`Self::search_with_quality`]: the profile
    /// shapes the candidate walk the filter then narrows, where
    /// [`Self::search_with_filter`] always runs the configured default. An
    /// explicit `ef_search` travels as [`crate::SearchQuality::Custom`].
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    /// - Returns an error if the filter references an unsupported field type.
    /// - Returns [`Error::GuardRail`](crate::error::Error::GuardRail) when
    ///   `quality` is [`crate::SearchQuality::Perfect`] and the collection
    ///   exceeds the configured `max_perfect_mode_vectors` cap.
    pub fn search_with_quality_and_filter(
        &self,
        query: &[f32],
        k: usize,
        quality: crate::SearchQuality,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .search_with_quality_and_filter(query, self.admit_k(k)?, quality, filter)
    }

    /// Dense kNN search with every optional knob at once — the one dispatch
    /// a caller holding an optional filter, `ef_search` and quality profile
    /// runs, so none of them is dropped on the way to a leaf. `ef` wins over
    /// `quality` (it travels as [`crate::SearchQuality::Custom`]); a filter
    /// routes through the filtered leaves with that tuning honoured.
    ///
    /// # Errors
    ///
    /// The errors of the leaf it runs: [`Self::search`],
    /// [`Self::search_with_ef`], [`Self::search_with_quality`],
    /// [`Self::search_with_filter`] or
    /// [`Self::search_with_quality_and_filter`].
    pub fn search_dense(
        &self,
        query: &[f32],
        k: usize,
        ef: Option<usize>,
        quality: Option<crate::SearchQuality>,
        filter: Option<&crate::filter::Filter>,
    ) -> Result<Vec<SearchResult>> {
        match filter {
            Some(f) => match ef.map(crate::SearchQuality::Custom).or(quality) {
                Some(q) => self.search_with_quality_and_filter(query, k, q, f),
                None => self.search_with_filter(query, k, f),
            },
            None => match (ef, quality) {
                (Some(ef), _) => self.search_with_ef(query, k, ef),
                (None, Some(q)) => self.search_with_quality(query, k, q),
                (None, None) => self.search(query, k),
            },
        }
    }

    /// Returns [`crate::ScoredResult`] pairs without payload hydration.
    ///
    /// Faster than [`search`](Self::search) when only IDs and scores are needed.
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    pub fn search_ids(
        &self,
        query: &[f32],
        k: usize,
    ) -> Result<Vec<crate::scored_result::ScoredResult>> {
        self.inner.search_ids(query, self.admit_k(k)?)
    }

    /// Full-text search with metadata filter.
    ///
    /// # Errors
    ///
    /// Returns an error if storage retrieval fails.
    pub fn text_search_with_filter(
        &self,
        query: &str,
        k: usize,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .text_search_with_filter(query, self.admit_k(k)?, filter)
    }

    /// Performs hybrid search combining vector kNN and BM25 full-text via RRF fusion.
    ///
    /// When `alpha` is `None`, a default blending factor is used. Values closer
    /// to `1.0` weight vector results more; values closer to `0.0` weight text.
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    /// - Returns an error if text indexing or storage retrieval fails.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, StorageMode};
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// let results = coll.hybrid_search(&vec![0.1; 128], "machine learning", 10, Some(0.7))?;
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn hybrid_search(
        &self,
        vector: &[f32],
        text: &str,
        k: usize,
        alpha: Option<f32>,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .hybrid_search(vector, text, self.admit_k(k)?, alpha, None)
    }

    /// Performs hybrid search (vector + BM25) with a metadata filter.
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    /// - Returns an error if text indexing, storage, or filtering fails.
    pub fn hybrid_search_with_filter(
        &self,
        vector: &[f32],
        text: &str,
        k: usize,
        alpha: Option<f32>,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .hybrid_search_with_filter(vector, text, self.admit_k(k)?, alpha, filter, None)
    }

    /// Performs hybrid search (vector + BM25) with an explicit RRF constant.
    ///
    /// `rrf_k` is the reciprocal-rank-fusion constant: lower values amplify
    /// rank differences between the dense and text branches. `None` uses the
    /// engine default (60).
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    /// - Returns an error if text indexing or storage retrieval fails.
    pub fn hybrid_search_with_rrf(
        &self,
        vector: &[f32],
        text: &str,
        k: usize,
        alpha: Option<f32>,
        rrf_k: Option<u32>,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .hybrid_search(vector, text, self.admit_k(k)?, alpha, rrf_k)
    }

    /// Performs hybrid search (vector + BM25) with a metadata filter and an
    /// explicit RRF constant.
    ///
    /// `rrf_k` is the reciprocal-rank-fusion constant: lower values amplify
    /// rank differences between the dense and text branches. `None` uses the
    /// engine default (60).
    ///
    /// # Errors
    ///
    /// - Returns an error if the query dimension does not match the collection.
    /// - Returns an error if text indexing, storage, or filtering fails.
    pub fn hybrid_search_with_rrf_and_filter(
        &self,
        vector: &[f32],
        text: &str,
        k: usize,
        alpha: Option<f32>,
        rrf_k: Option<u32>,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .hybrid_search_with_filter(vector, text, self.admit_k(k)?, alpha, filter, rrf_k)
    }

    /// Performs batch kNN search with per-query metadata filters.
    ///
    /// Each query in `queries` is paired with the filter at the same index in
    /// `filters`. Pass `None` for queries that should not be filtered.
    ///
    /// # Errors
    ///
    /// - Returns an error if any query dimension does not match the collection.
    /// - Returns an error if `queries` and `filters` have different lengths.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, StorageMode};
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// let q1 = vec![0.1; 128];
    /// let q2 = vec![0.2; 128];
    /// let results = coll.search_batch_with_filters(
    ///     &[q1.as_slice(), q2.as_slice()],
    ///     10,
    ///     &[None, None],
    /// )?;
    /// assert_eq!(results.len(), 2);
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn search_batch_with_filters(
        &self,
        queries: &[&[f32]],
        k: usize,
        filters: &[Option<crate::filter::Filter>],
    ) -> Result<Vec<Vec<SearchResult>>> {
        self.inner
            .search_batch_with_filters(queries, self.admit_k(k)?, filters)
    }

    /// Performs batch kNN search without filters, optimized for throughput.
    ///
    /// Uses rayon-parallelized HNSW search and result resolution for maximum
    /// queries-per-second. Prefer this over calling [`search`](Self::search)
    /// in a loop.
    ///
    /// # Errors
    ///
    /// - Returns an error if any query dimension does not match the collection.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{VectorCollection, DistanceMetric, StorageMode};
    /// # let coll = VectorCollection::create("./data/v".into(), "v", 128, DistanceMetric::Cosine, StorageMode::Full)?;
    /// let q1 = vec![0.1; 128];
    /// let q2 = vec![0.2; 128];
    /// let results = coll.search_batch_parallel(&[q1.as_slice(), q2.as_slice()], 10)?;
    /// assert_eq!(results.len(), 2);
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn search_batch_parallel(
        &self,
        queries: &[&[f32]],
        k: usize,
    ) -> Result<Vec<Vec<SearchResult>>> {
        self.inner.search_batch_parallel(queries, self.admit_k(k)?)
    }

    /// Performs multi-query search fusing results from multiple query vectors.
    ///
    /// # Errors
    ///
    /// - Returns an error if any query dimension does not match the collection.
    /// - Returns an error if the fusion strategy fails.
    pub fn multi_query_search(
        &self,
        queries: &[&[f32]],
        k: usize,
        strategy: crate::fusion::FusionStrategy,
        filter: Option<&crate::filter::Filter>,
    ) -> Result<Vec<SearchResult>> {
        self.inner
            .multi_query_search(queries, self.admit_k(k)?, strategy, filter)
    }

    /// Performs multi-query search returning only IDs and fused scores.
    ///
    /// # Errors
    ///
    /// - Returns an error if any query dimension does not match the collection.
    /// - Returns an error if the fusion strategy fails.
    pub fn multi_query_search_ids(
        &self,
        queries: &[&[f32]],
        k: usize,
        strategy: crate::fusion::FusionStrategy,
    ) -> Result<Vec<(u64, f32)>> {
        self.inner
            .multi_query_search_ids(queries, self.admit_k(k)?, strategy)
    }

    /// Performs sparse-only search on the named index.
    ///
    /// # Errors
    ///
    /// Returns an error if the named sparse index does not exist, or
    /// [`crate::error::Error::InvalidVector`] if the query's `indices` and
    /// `values` differ in length or a weight is not finite.
    pub fn sparse_search(
        &self,
        query: &crate::index::sparse::SparseVector,
        k: usize,
        index_name: &str,
    ) -> Result<Vec<SearchResult>> {
        let k = self.admit_k(k)?;
        self.inner.sparse_hits(index_name, query, k, None, None)
    }

    /// Performs sparse-only search on the named index with metadata
    /// filtering: the best `k` hits whose payload `filter` matches, however
    /// far below the best of the collection they rank — the filter is part
    /// of the walk's admission, as for
    /// [`text_search_with_filter`](Self::text_search_with_filter).
    ///
    /// # Errors
    ///
    /// Returns an error if the named sparse index does not exist, or
    /// [`crate::error::Error::InvalidVector`] if the query's `indices` and
    /// `values` differ in length or a weight is not finite.
    pub fn sparse_search_with_filter(
        &self,
        query: &crate::index::sparse::SparseVector,
        k: usize,
        index_name: &str,
        filter: &crate::filter::Filter,
    ) -> Result<Vec<SearchResult>> {
        let k = self.admit_k(k)?;
        self.inner
            .sparse_hits(index_name, query, k, Some(filter), None)
    }

    /// Performs hybrid dense+sparse search with RRF fusion.
    ///
    /// # Errors
    ///
    /// Returns an error if dense or sparse search fails, or fusion errors.
    #[allow(clippy::too_many_arguments)]
    pub fn hybrid_sparse_search(
        &self,
        dense_vector: &[f32],
        sparse_query: &crate::index::sparse::SparseVector,
        k: usize,
        index_name: &str,
        strategy: &crate::fusion::FusionStrategy,
    ) -> Result<Vec<SearchResult>> {
        self.hybrid_sparse_search_filtered(
            dense_vector,
            sparse_query,
            k,
            index_name,
            strategy,
            None,
        )
    }

    /// [`Self::hybrid_sparse_search`] with an optional metadata filter.
    ///
    /// The filter applies to **both** branches before fusion (dense
    /// pre-filter, sparse post-filter — see `execute_both_branches`), so a
    /// fused result never surfaces a point the filter excludes.
    ///
    /// # Errors
    ///
    /// Returns an error if dense or sparse search fails, or fusion errors.
    #[allow(clippy::too_many_arguments)]
    pub fn hybrid_sparse_search_filtered(
        &self,
        dense_vector: &[f32],
        sparse_query: &crate::index::sparse::SparseVector,
        k: usize,
        index_name: &str,
        strategy: &crate::fusion::FusionStrategy,
        filter: Option<&crate::filter::Filter>,
    ) -> Result<Vec<SearchResult>> {
        self.inner.hybrid_sparse_search_inner(
            dense_vector,
            sparse_query,
            self.admit_k(k)?,
            strategy,
            filter,
            index_name,
        )
    }

    /// Executes a graph MATCH query against the collection's edge store.
    ///
    /// # Errors
    ///
    /// - Returns an error if the match clause references an invalid label or property.
    /// - Returns an error if the edge store is not initialized.
    pub fn execute_match(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::Result<Vec<crate::collection::search::query::match_exec::MatchResult>> {
        self.inner.within_match(match_clause, || {
            self.inner.execute_match(match_clause, params)
        })
    }

    /// Executes a MATCH query with vector similarity filtering: a row is kept
    /// when its score is on `threshold`'s side under the collection's metric
    /// (at least it for a similarity, at most it for a distance); `None`
    /// keeps every scored row.
    ///
    /// # Errors
    ///
    /// - Returns an error if the match clause is invalid, the threshold is
    ///   not finite, or the query dimension mismatches.
    pub fn execute_match_with_similarity(
        &self,
        match_clause: &crate::velesql::MatchClause,
        query_vector: &[f32],
        threshold: Option<f32>,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::Result<Vec<crate::collection::search::query::match_exec::MatchResult>> {
        self.inner.within_match(match_clause, || {
            self.inner
                .execute_match_with_similarity(match_clause, query_vector, threshold, params)
        })
    }

    /// Executes a MATCH query through the cost-based planner, returning ordered
    /// [`MatchResult`](crate::collection::search::query::match_exec::MatchResult)s
    /// with RETURN `ORDER BY`, deterministic tie-break, and post-sort LIMIT
    /// applied — identical to the SQL `/query` path (backlog #1).
    ///
    /// # Errors
    ///
    /// - Returns an error if a guard-rail pre-check fails.
    /// - Returns an error if traversal, ordering, or execution fails.
    pub fn match_query_ordered(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::Result<Vec<crate::collection::search::query::match_exec::MatchResult>> {
        self.inner.within_match(match_clause, || {
            self.inner.match_query_ordered(match_clause, params)
        })
    }

    /// Executes an aggregation query (GROUP BY / COUNT / SUM / AVG / MIN / MAX).
    ///
    /// A collection handle carries no observer, so this never consults the
    /// read gate. A database opened with an observer is aggregated through
    /// [`Database::execute_aggregate`](crate::Database::execute_aggregate),
    /// which applies its `Deny` and `AllowWithScope` decisions.
    ///
    /// # Errors
    ///
    /// - `VELES-010` for a JOIN or a scalar subquery, which only the `Database`
    ///   runs.
    /// - Returns an error if the query is invalid or aggregation computation fails.
    /// - [`crate::error::GuardRailKind::Capacity`] when, served by a `Database`,
    ///   its `LIMIT` or the groups it returns exceed `search.max_results`.
    pub fn execute_aggregate(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<serde_json::Value> {
        self.inner.within_ceiling(
            query,
            || self.inner.execute_aggregate(query, params),
            crate::guardrails::aggregate_rows,
        )
    }

    /// Executes a parsed `VelesQL` query.
    ///
    /// It reads this collection's rows alone: an aggregation (use
    /// `execute_aggregate`), a scalar subquery, a JOIN, and a set-operation
    /// operand or a MATCH `@collection` on another collection are refused
    /// with `VELES-010` — run those through the `Database`.
    ///
    /// # Errors
    ///
    /// - Returns an error if the query references missing fields or execution fails.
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

    /// Executes a query with instrumentation and returns plan + actual stats:
    /// `query`, or the read an `EXPLAIN` statement carries.
    ///
    /// Runs on this collection alone, as [`crate::Database::explain_analyze_query`]
    /// runs on the database: it hands back a plan and its statistics, not
    /// rows, so neither measures it against `search.max_results`.
    ///
    /// # Errors
    ///
    /// What [`Self::execute_query`] refuses, with the same code; a statement
    /// that is no read has no plan (`VELES-010`).
    pub fn explain_analyze_query(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<crate::velesql::ExplainOutput> {
        self.inner.explain_analyze_query(query, params)
    }

    /// The checks an upsert runs on `points` before any write (runtime
    /// ingest limits, dimension, finite components; a vector on a
    /// metadata-only collection), without writing anything.
    ///
    /// Streaming runs them before queueing and answers a refusal with
    /// `BackpressureError::InvalidPoint`; a surface calls this first to
    /// report that refusal with core's code.
    ///
    /// # Errors
    ///
    /// The refusal of the first point that fails a check: `DimensionMismatch`
    /// (VELES-004), `InvalidVector` (VELES-005), `VectorNotAllowed`
    /// (VELES-014) or a runtime-limit error.
    #[cfg(feature = "persistence")]
    pub fn validate_points_for_upsert(&self, points: &[crate::point::Point]) -> Result<()> {
        self.inner.validate_points_for_upsert(points)
    }

    /// Sends a point into the streaming ingestion channel.
    ///
    /// Returns `Ok(())` on success (202 semantics). Returns
    /// `BackpressureError::BufferFull` when the channel is at capacity, or
    /// `BackpressureError::NotConfigured` if streaming is not active.
    ///
    /// # Errors
    ///
    /// Returns `BackpressureError::InvalidPoint` — nothing queued — for a
    /// point an upsert would refuse ([`Self::validate_points_for_upsert`]
    /// names the refusal), else `BackpressureError` on buffer-full or
    /// not-configured.
    #[cfg(feature = "persistence")]
    pub fn stream_insert(
        &self,
        point: crate::point::Point,
    ) -> std::result::Result<(), crate::collection::streaming::BackpressureError> {
        self.inner.stream_insert(point)
    }

    /// Sends a batch of points into the streaming ingestion channel.
    ///
    /// Acquires the ingester lock once for the entire batch, eliminating
    /// per-point lock overhead. Returns the number of points successfully
    /// queued. Companion to [`Self::stream_insert`] for single-point sends.
    ///
    /// # Errors
    ///
    /// Returns `BackpressureError::InvalidPoint` — nothing queued — when a
    /// point fails the checks an upsert runs, else `BackpressureError` on
    /// buffer-full, drain-dead, or not-configured.
    #[cfg(feature = "persistence")]
    pub fn stream_insert_batch(
        &self,
        points: Vec<crate::point::Point>,
    ) -> std::result::Result<usize, crate::collection::streaming::BackpressureError> {
        self.inner.stream_insert_batch(points)
    }

    /// Enables streaming ingestion on this collection.
    ///
    /// Creates a [`StreamIngester`](crate::collection::streaming::StreamIngester) with
    /// the given `config` and stores it internally. Points can then be submitted via
    /// [`stream_insert`](Self::stream_insert) or [`stream_insert_batch`](Self::stream_insert_batch).
    ///
    /// Calling this when streaming is already active goes on under the new
    /// `config`: the points that wait stay. A stream does not keep its
    /// collection: a delete stops it, and reports the points that wait
    /// refused in the log; dropping the last handle writes them.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`](crate::error::Error::Config) for a config
    /// [`StreamingConfig::validate`](crate::collection::streaming::StreamingConfig::validate)
    /// refuses; the current ingester, if any, is left running.
    #[cfg(feature = "persistence")]
    pub fn enable_streaming(
        &self,
        config: crate::collection::streaming::StreamingConfig,
    ) -> crate::error::Result<()> {
        self.inner.enable_streaming(config)
    }

    /// Executes a raw VelesQL string, parsing it before execution.
    ///
    /// It reads this collection's rows alone: an aggregation (use
    /// `execute_aggregate`), a scalar subquery, a JOIN, and a set-operation
    /// operand or a MATCH `@collection` on another collection are refused
    /// with `VELES-010` — run those through the `Database`.
    ///
    /// # Errors
    ///
    /// - Returns an error if the SQL string cannot be parsed.
    /// - Returns an error if query execution fails.
    pub fn execute_query_str(
        &self,
        sql: &str,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<SearchResult>> {
        let query = self.inner.parse_query(sql)?;
        self.execute_query(&query, params)
    }

    /// Reorders HNSW graph nodes in BFS traversal order for improved cache locality.
    ///
    /// After bulk insertion, nodes are stored in insertion order. Calling this
    /// method once after loading vectors reorders both the vector buffer and all
    /// adjacency lists so nodes traversed together during search are close in
    /// memory, reducing L2/L3 cache misses by 15–30% on collections with ≥ 1 000
    /// vectors (issue #377).
    ///
    /// Also builds a PDX block-columnar layout for SIMD-parallel distance
    /// computation when the columnar search path is enabled.
    ///
    /// # When to call
    ///
    /// After [`Self::upsert`] bulk-loading for a new collection, before the
    /// collection is opened for queries. No-op for collections with fewer than
    /// 1 000 vectors.
    ///
    /// # Errors
    ///
    /// Returns an error if vector storage reordering fails.
    pub fn reorder_for_locality(&self) -> Result<()> {
        self.inner.reorder_for_locality()
    }
}
