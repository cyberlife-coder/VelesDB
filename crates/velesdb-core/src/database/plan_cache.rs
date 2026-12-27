//! The compiled plan cache's side of a read (CACHE-02): the key a plan is
//! cached under, the plan built on the statistics of the collection it
//! reads, and its insertion after an execution.
//!
//! A plan is keyed by what it depends on, and nothing else, so one read is
//! one plan: the statement as the planner reads it ([`plan_subject`]), the
//! schema version, and the write and analyze generations of the collections
//! it reads. A parameter is no part of a plan — a plan binds none — except
//! the `_collection` that picks the collection a top-level `MATCH` reads.

use std::borrow::Cow;
use std::collections::HashMap;

use super::Database;
use crate::velesql::{Query, QueryPlan};

type Params = HashMap<String, serde_json::Value>;

/// `query` as the planner reads it: a top-level `MATCH` with no `FROM` of
/// its own reads the collection it targets ([`crate::velesql::collection_target`],
/// the `_collection` of `params`), written into its `FROM` — the statement a
/// collection handle scopes onto that collection
/// ([`crate::velesql::scope_to_collection`]). Borrowed when nothing is
/// written.
///
/// A `_collection` that is no collection name (the only error of
/// `collection_target`) leaves the statement as it is, rather than fail:
/// the read gate reads the same target first, on every path to a plan, and
/// refuses the statement with that error, so no plan of it is ever built.
fn plan_subject<'q>(query: &'q Query, params: &Params) -> Cow<'q, Query> {
    if !query.select.from.is_empty() || !query.is_match_query() {
        return Cow::Borrowed(query);
    }
    match crate::velesql::collection_target(query, params) {
        Ok(Some(name)) => {
            let mut subject = query.clone();
            subject.select.from = name.to_string();
            Cow::Owned(subject)
        }
        Ok(None) | Err(_) => Cow::Borrowed(query),
    }
}

impl Database {
    /// The key the plan of `query`, run with `params`, is cached under: the
    /// key of its [`plan_subject`].
    #[must_use]
    pub(crate) fn plan_key(&self, query: &Query, params: &Params) -> crate::cache::PlanKey {
        self.build_plan_key(&plan_subject(query, params))
    }

    /// The plan of `query`, run with `params`: the cached one when its key
    /// holds one (`cache_hit: Some(true)`, `plan_reuse_count` set), else a
    /// fresh one (`cache_hit: Some(false)`), which is not cached — only an
    /// execution caches a plan.
    pub(super) fn cached_plan(&self, query: &Query, params: &Params) -> QueryPlan {
        let subject = plan_subject(query, params);
        if let Some(cached) = self.compiled_plan_cache.get(&self.build_plan_key(&subject)) {
            let mut plan = cached.plan.clone();
            plan.cache_hit = Some(true);
            plan.plan_reuse_count = Some(
                cached
                    .reuse_count
                    .load(std::sync::atomic::Ordering::Relaxed),
            );
            return plan;
        }
        let mut plan = self.build_plan_with_stats(&subject);
        plan.cache_hit = Some(false);
        plan.plan_reuse_count = Some(0);
        plan
    }

    /// Whether the plan of `query`, run with `params`, is cached — without
    /// recording a hit or a miss (`contains`, not `get`): only EXPLAIN, which
    /// surfaces them, counts them.
    pub(super) fn plan_is_cached(&self, query: &Query, params: &Params) -> bool {
        self.compiled_plan_cache
            .contains(&self.plan_key(query, params))
    }

    /// Builds a query plan, resolving calibrated collection statistics AND
    /// the registered secondary index set from the registry when available
    /// (#471 — EXPLAIN real costs, #607 — `IndexLookup` wiring).
    ///
    /// The returned plan's `estimated_cost_ms` and `filter_strategy` are
    /// calibrated via `CostEstimator` when stats exist for the query's
    /// primary collection. Falls back to heuristics otherwise. The
    /// `indexed_fields` argument is populated from
    /// `Database::indexed_fields_for` so that `IndexLookup` nodes appear
    /// in the EXPLAIN tree for WHERE clauses targeting indexed columns.
    /// `query` is a [`plan_subject`]: a `MATCH` reads the statistics of the
    /// collection it reads.
    fn build_plan_with_stats(&self, query: &Query) -> QueryPlan {
        let primary = &query.select.from;
        let core_stats = self.get_collection_stats(primary).ok().flatten();
        let indexed = self.indexed_fields_for(primary);
        // For MATCH queries thread the live graph CollectionStats so the
        // MatchTraversal strategy reflects the real graph shape (backlog #14).
        let match_stats = query
            .match_clause
            .is_some()
            .then(|| self.match_stats_for(primary))
            .flatten();
        QueryPlan::from_query_with_all_stats(
            query,
            &indexed,
            core_stats.as_ref(),
            match_stats.as_ref(),
        )
    }

    /// Collects sorted, deduplicated collection names referenced by a query,
    /// including all compound operands (UNION, INTERSECT, EXCEPT).
    ///
    /// RF-DEDUP: Shared by `build_plan_key` and `populate_plan_cache`, which
    /// both need the same sorted collection-name list from the query AST.
    pub(super) fn referenced_collection_names(query: &Query) -> Vec<String> {
        let mut names: Vec<String> = Self::select_sources(query).map(str::to_string).collect();
        names.sort();
        names.dedup();
        names
    }

    /// Caches the plan of `query`, run with `params`, after a cache miss
    /// (CACHE-02).
    pub(super) fn populate_plan_cache(&self, query: &Query, params: &Params) {
        let subject = plan_subject(query, params);
        self.cache_plan(&subject, |subject| self.build_plan_with_stats(subject));
    }

    /// Caches the plan `build` makes of `subject` under the key read before
    /// it, and only when that key still holds after it: a write, an index
    /// change or an `ANALYZE` in between leaves a plan that may be built on
    /// either state, which no key names. Such a plan is dropped; the next
    /// execution builds another.
    pub(super) fn cache_plan(&self, subject: &Query, build: impl FnOnce(&Query) -> QueryPlan) {
        let key = self.build_plan_key(subject);
        let plan = build(subject);
        if self.build_plan_key(subject) != key {
            return;
        }
        let compiled = crate::cache::CompiledPlan {
            plan,
            referenced_collections: Self::referenced_collection_names(subject),
            compiled_at: std::time::Instant::now(),
            reuse_count: std::sync::atomic::AtomicU64::new(0),
        };
        self.compiled_plan_cache
            .insert(key, std::sync::Arc::new(compiled));
    }
}
