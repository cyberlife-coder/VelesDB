use super::super::live::LiveHit;
use super::super::vector_filter::SearchBitmap;
use super::{Collection, ExtractedComponents, QuerySearchOptions, Result, SearchResult};

impl Collection {
    /// The `limit` nearest rows of a `NEAR` whose metadata filter the window
    /// planner already resolved (`Collection::near_score_path`), its bitmap
    /// reused; `None` when it resolved none.
    pub(super) fn search_prepared_near<T: LiveHit>(
        &self,
        extracted: &ExtractedComponents,
        limit: usize,
        over_fetch: usize,
        opts: &QuerySearchOptions,
    ) -> Option<Result<Vec<T>>> {
        let vector = extracted.vector_search.as_deref()?;
        let prepared = extracted.ordered_prefilter.as_ref()?;
        let bitmap = SearchBitmap::Prepared(prepared.bitmap.as_ref());
        let filter = &prepared.filter;
        Some(self.search_projected_with_filter(vector, limit, over_fetch, filter, opts, bitmap))
    }

    /// Attempts to resolve a metadata-only query without a full scan: by the
    /// points `id = n` / `id IN (...)` name (alone or in an AND), visited in
    /// id order, else by a secondary index. Returns `None` when neither
    /// covers the condition, signaling the caller to fall back to a
    /// sequential scan.
    pub(super) fn execute_indexed_metadata_query(
        &self,
        cond: &crate::velesql::Condition,
        execution_limit: usize,
    ) -> Result<Option<Vec<SearchResult>>> {
        let filter = crate::filter::Filter::new(crate::filter::Condition::from(cond.clone()));
        match filter.condition.point_ids() {
            Some(ids) => self
                .scan_ids_with_filter(&ids, &filter, execution_limit)
                .map(Some),
            None => self.execute_secondary_index_query(cond, execution_limit),
        }
    }

    /// Resolves a metadata-only query using secondary indexes.
    ///
    /// Tries an Eq lookup on the first matching indexed field (fastest path).
    /// For AND conditions, flattens the tree and probes each leaf for an indexed Eq.
    /// Returns `None` when no index covers the condition.
    fn execute_secondary_index_query(
        &self,
        cond: &crate::velesql::Condition,
        execution_limit: usize,
    ) -> Result<Option<Vec<SearchResult>>> {
        // Try simple Eq lookup first (fastest path).
        if let Some((field_name, key)) = Self::extract_index_lookup_condition(cond) {
            let Some(ids) = self.secondary_index_lookup(&field_name, &key) else {
                return Ok(None);
            };
            tracing::debug!(
                field = %field_name,
                ids_count = ids.len(),
                limit = execution_limit,
                "indexed metadata query: Eq lookup"
            );
            // Skip index path when the cost model (audit F-4.7, issue #1391)
            // deems a sequential scan with early exit cheaper than hydrating the
            // index hits. Both paths yield identical results — only the physical
            // path differs.
            if !self.prefer_candidate_scan(ids.len(), execution_limit, Some(cond)) {
                tracing::debug!("indexed metadata query: too many hits, falling through to scan");
                return Ok(None); // Fall through to scan
            }
            let filter = crate::filter::Filter::new(crate::filter::Condition::from(cond.clone()));
            return self
                .scan_ids_with_filter(&ids, &filter, execution_limit)
                .map(Some);
        }

        // For AND conditions, find the first Eq sub-condition that has an index,
        // use it to narrow the candidate set, then post-filter the rest.
        if let crate::velesql::Condition::And(ref _left, ref _right) = cond {
            // Flatten the AND tree into a list of leaf conditions.
            let mut leaves = Vec::new();
            Self::flatten_and_conditions(cond, &mut leaves);
            for sub in &leaves {
                if let Some((field_name, key)) = Self::extract_index_lookup_condition(sub) {
                    if let Some(ids) = self.secondary_index_lookup(&field_name, &key) {
                        let filter = crate::filter::Filter::new(crate::filter::Condition::from(
                            cond.clone(),
                        ));
                        return self
                            .scan_ids_with_filter(&ids, &filter, execution_limit)
                            .map(Some);
                    }
                }
            }
        }

        Ok(None)
    }

    /// Flattens a binary AND tree into a list of leaf conditions.
    pub(super) fn flatten_and_conditions<'a>(
        cond: &'a crate::velesql::Condition,
        out: &mut Vec<&'a crate::velesql::Condition>,
    ) {
        match cond {
            crate::velesql::Condition::And(left, right) => {
                Self::flatten_and_conditions(left, out);
                Self::flatten_and_conditions(right, out);
            }
            crate::velesql::Condition::Group(inner) => {
                Self::flatten_and_conditions(inner, out);
            }
            other => out.push(other),
        }
    }

    /// Scans a set of candidate IDs and applies a filter, returning matching results.
    ///
    /// Uses score `1.0` for metadata-only matches (no vector similarity involved).
    /// Also used by `dispatch_metadata_only` for bitmap-derived candidate sets.
    pub(super) fn scan_ids_with_filter(
        &self,
        ids: &[u64],
        filter: &crate::filter::Filter,
        execution_limit: usize,
    ) -> Result<Vec<SearchResult>> {
        /// Hydration chunk: large enough to amortize the storage guards,
        /// small enough that an early exit at the limit leaves most of a
        /// broad candidate list (bitmap prefilters routinely hand over
        /// thousands of ids) un-hydrated.
        const SCAN_CHUNK: usize = 256;

        let mut results = Vec::new();
        // Hydrate lazily, chunk by chunk: `self.query_rows(ids)` up front paid
        // N preads + N JSON parses + N vector copies before the first
        // filter check, so the early exit below only ever saved filter
        // work, never the dominant hydration cost.
        'chunks: for chunk in ids.chunks(SCAN_CHUNK) {
            for point in self.query_rows(chunk)?.into_iter().flatten() {
                // `matches_point` only borrows the payload; a missing payload
                // is treated as `Null` (unchanged semantics).
                if filter.matches_point(point.id, point.payload.as_ref()) {
                    results.push(SearchResult::new(
                        point,
                        crate::velesql::METADATA_MATCH_SCORE,
                    ));
                    if results.len() >= execution_limit {
                        break 'chunks;
                    }
                }
            }
        }
        Ok(results)
    }

    /// Extracts an `(field_name, value)` pair from an `Eq` comparison condition.
    ///
    /// Returns `None` for non-Eq operators, for `id` (the point id, which no
    /// payload index holds) or when the value cannot be converted to a
    /// `JsonValue` suitable for index lookup.
    pub(super) fn extract_index_lookup_condition(
        cond: &crate::velesql::Condition,
    ) -> Option<(String, crate::index::JsonValue)> {
        if let crate::velesql::Condition::Comparison(cmp) = cond {
            if cmp.operator == crate::velesql::CompareOp::Eq && cmp.column != "id" {
                return crate::index::JsonValue::from_ast_value(&cmp.value)
                    .map(|v| (cmp.column.clone(), v));
            }
        }
        None
    }
}
