//! MATCH query execution for graph pattern matching (EPIC-045 US-002).
//!
//! This module implements the `execute_match()` method for executing
//! Cypher-like MATCH queries on VelesDB collections.

// Reason: Numeric casts in MATCH query execution are intentional:
// - u64->usize for result limits: limits are small (< 1M) and bounded
// - f64->f32 for embedding vectors: precision sufficient for similarity search
// - u32->f32 for depth scoring: depth values are small (< 1000)
// - All casts are for internal query execution, not user data validation
#![allow(clippy::cast_precision_loss)]
#![allow(clippy::cast_possible_truncation)]

mod expand;
mod index_prefilter;
mod near;
mod order_by;
mod row_bound;
mod similarity;
mod sources;
mod start_nodes;
mod vector_first;
pub(in crate::collection::search::query) mod where_eval;
mod where_similarity_score;

use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::{Error, Result};
use crate::guardrails::QueryContext;
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage as _};
use crate::velesql::{GraphPattern, MatchClause};
use std::collections::{HashMap, HashSet};

use row_bound::RowBound;
pub(in crate::collection::search::query) use row_bound::RowOrder;
pub(in crate::collection::search::query) use sources::MatchReads;
pub(crate) use sources::MatchSources;

/// Storage guards hoisted once per MATCH execution, in the decreed lock
/// order: `vector_storage` (rank 2) before `payload_storage` (rank 3) — the
/// same order writers such as `delete_vector_core_stores` use (see LOCK
/// ORDERING in `collection/types.rs`).
///
/// The top frame acquires both guards exactly once and passes this bundle
/// down the whole execution tree; no callee may re-acquire either lock.
/// A nested `read()` on a lock whose guard is already held by the same
/// thread deadlocks as soon as one writer queues (parking_lot's task-fair
/// `RwLock` is not re-entrant — see
/// `graph_api.rs::validate_edge_endpoints_exist`), and acquiring the pair
/// in the reversed order is the ABBA half of a hold-and-wait cycle with
/// the delete path.
///
/// `metric` and `rows` are resolved from `config` (rank 1) BEFORE either
/// guard is acquired, so similarity evaluation never takes the rank-1 lock
/// while ranks 2/3 are held.
///
/// `rows` is the collection's rule of which ids are rows ([`RowUniverse`]):
/// every node a MATCH binds, starts from or walks through is one of them,
/// however the walk reaches it — the start-node scan, the label index, a
/// seed, an edge ([`Self::is_row`]).
pub(in crate::collection::search::query) struct MatchStorageGuards<'a> {
    /// Distance metric snapshot (from `config`, rank 1) taken before the guards.
    pub(in crate::collection::search::query) metric: DistanceMetric,
    /// Which ids are the collection's rows, its nodes (from `config`, rank 1,
    /// taken before the guards).
    pub(in crate::collection::search::query) rows: RowUniverse,
    /// `vector_storage` read guard (rank 2).
    pub(in crate::collection::search::query) vector_guard: &'a MmapStorage,
    /// `payload_storage` read guard (rank 3).
    pub(in crate::collection::search::query) payload_guard: &'a LogPayloadStorage,
    /// Query-lifetime payload memo over `payload_guard` (see [`PayloadMemo`]).
    pub(in crate::collection::search::query) payload_memo: PayloadMemo<'a>,
    /// Query-lifetime compiled-filter memo for MATCH WHERE metadata leaves
    /// (see [`WhereFilterMemo`]).
    pub(in crate::collection::search::query) where_filters: WhereFilterMemo,
}

/// Query-lifetime memo of compiled filter conditions for MATCH WHERE
/// metadata leaves (IN / BETWEEN / LIKE / IS NULL / MATCH).
///
/// The row loop cloned the leaf's whole velesql AST, re-ran the alias
/// rewrite, re-resolved `$param` placeholders, and re-converted to a
/// `filter::Condition` for EVERY candidate node (and, on the edge path, for
/// every edge of every candidate). All of that is invariant per leaf up to
/// one bit: whether the leaf's column had its alias prefix stripped — which
/// depends only on the alias being bound, not on which node it is bound to.
/// The key is therefore `(leaf pointer, variant tag)`, mirroring the
/// pointer-keyed scheme of the SELECT-side `GraphMatchEvalCache` (#904).
///
/// Single-threaded per query like [`PayloadMemo`] — the `RefCell` makes the
/// guards bundle `!Sync`, so the compiler enforces that claim.
#[derive(Default)]
pub(in crate::collection::search::query) struct WhereFilterMemo {
    cache: std::cell::RefCell<Vec<((usize, u8), crate::filter::Condition)>>,
}

impl<'a> MatchStorageGuards<'a> {
    /// The guards bundle over one collection's storage guards, its memos
    /// fresh: the form a SELECT scan or an aggregate hands its WHERE
    /// evaluator, which reads no annotated alias.
    pub(in crate::collection::search::query) fn single(
        metric: DistanceMetric,
        rows: RowUniverse,
        vector_guard: &'a MmapStorage,
        payload_guard: &'a LogPayloadStorage,
    ) -> Self {
        Self {
            metric,
            rows,
            vector_guard,
            payload_guard,
            payload_memo: PayloadMemo::new(payload_guard),
            where_filters: WhereFilterMemo::default(),
        }
    }

    /// The guards bundle over `reads`, its memo reading each annotated
    /// alias's collection too.
    pub(in crate::collection::search::query) fn over(
        metric: DistanceMetric,
        rows: RowUniverse,
        reads: &'a MatchReads<'_>,
    ) -> Self {
        Self {
            metric,
            rows,
            vector_guard: &reads.vector,
            payload_guard: &reads.payload,
            payload_memo: PayloadMemo::with_annotations(&reads.payload, reads.annotations()),
            where_filters: WhereFilterMemo::default(),
        }
    }
}

impl MatchStorageGuards<'_> {
    /// Whether `id` is a node of the walk: a row of the collection, by the
    /// rule every read reads its rows by ([`RowUniverse::contains`]).
    pub(in crate::collection::search::query) fn is_row(&self, id: u64) -> bool {
        self.rows
            .contains(self.vector_guard, self.payload_guard, id)
    }

    /// Every node of the walk: the collection's rows ([`RowUniverse::ids`]).
    pub(in crate::collection::search::query) fn row_ids(&self) -> Vec<u64> {
        self.rows.ids(self.vector_guard, self.payload_guard)
    }
}

impl WhereFilterMemo {
    /// Evaluates, three-valued, the (possibly cached) compiled filter for
    /// `key` against `payload`, building it with `build` exactly once per
    /// key. `None` is UNKNOWN, left for the enclosing WHERE to negate or fold.
    pub(in crate::collection::search::query) fn evaluate_with(
        &self,
        key: (usize, u8),
        id: u64,
        payload: Option<&serde_json::Value>,
        build: impl FnOnce() -> crate::error::Result<crate::filter::Condition>,
    ) -> crate::error::Result<Option<bool>> {
        let mut cache = self.cache.borrow_mut();
        if let Some((_, cond)) = cache.iter().find(|(k, _)| *k == key) {
            return Ok(cond.evaluate_point(id, payload));
        }
        let cond = build()?;
        let result = cond.evaluate_point(id, payload);
        cache.push((key, cond));
        Ok(result)
    }
}

/// Query-lifetime memo of payload reads during MATCH traversal.
///
/// A k-hop pattern re-reads the same node payload once per hop candidacy
/// check, once per WHERE leaf, and once per RETURN item — each a positional
/// disk read plus a full JSON deserialize. Bindings repeat across those
/// stages, so one memoized `Arc` per node id turns the repeats into pointer
/// clones.
///
/// Deliberately NOT used by the start-node full scan: that pass touches every
/// candidate id exactly once, so caching it would grow the memo to the
/// collection size for zero reuse. The memo fills from the ids traversal
/// actually binds, which bounds it by the visited-binding set.
///
/// `RefCell` is sound here: MATCH traversal is single-threaded per query (the
/// guards bundle is `!Sync` by construction and never crosses threads).
pub(in crate::collection::search::query) struct PayloadMemo<'a> {
    storage: &'a LogPayloadStorage,
    cache: Memo<u64>,
    /// The `@collection` annotations property reads also see (see
    /// [`sources`]); empty when the MATCH has no annotation sources.
    annotations: sources::Annotations<'a>,
    /// `(annotation index, id)` → the memoized union payload.
    united: Memo<(usize, u64)>,
}

/// A query-lifetime memo of loaded payloads (`None`: the node has none).
type Memo<K> =
    std::cell::RefCell<rustc_hash::FxHashMap<K, Option<std::sync::Arc<serde_json::Value>>>>;

impl<'a> PayloadMemo<'a> {
    pub(in crate::collection::search::query) fn new(storage: &'a LogPayloadStorage) -> Self {
        Self::with_annotations(storage, sources::Annotations::default())
    }

    /// A memo whose annotated nodes also read their annotation's storage.
    pub(in crate::collection::search::query) fn with_annotations(
        storage: &'a LogPayloadStorage,
        annotations: sources::Annotations<'a>,
    ) -> Self {
        Self {
            storage,
            cache: std::cell::RefCell::new(rustc_hash::FxHashMap::default()),
            annotations,
            united: std::cell::RefCell::new(rustc_hash::FxHashMap::default()),
        }
    }

    /// Returns the node's OWN payload for `id`, reading and deserializing at
    /// most once per query. `None` (absent payload) is memoized too — repeat
    /// probes of payload-less nodes are as common as hits during traversal.
    /// Labels are read here; properties through [`Self::get_bound`].
    pub(in crate::collection::search::query) fn get(
        &self,
        id: u64,
    ) -> Option<std::sync::Arc<serde_json::Value>> {
        if let Some(hit) = self.cache.borrow().get(&id) {
            return hit.clone();
        }
        let loaded = self
            .storage
            .retrieve(id)
            .ok()
            .flatten()
            .map(std::sync::Arc::new);
        self.cache.borrow_mut().insert(id, loaded.clone());
        loaded
    }

    /// The properties of node `id` as the alias `alias` binds it: its own
    /// payload, united with its annotated collection's point when the node
    /// `alias` names carries a `@collection` annotation (the node's own
    /// fields win). WHERE, ORDER BY and RETURN read properties through here,
    /// so all of them see the same node.
    pub(in crate::collection::search::query) fn get_bound(
        &self,
        alias: Option<&str>,
        id: u64,
    ) -> Option<std::sync::Arc<serde_json::Value>> {
        self.get_united(alias.and_then(|a| self.annotations.by_alias(a)), id)
    }

    /// The properties of node `id` for a pattern node annotated
    /// `@collection` (`None`: not annotated), alias or not: what its inline
    /// pattern properties are checked against.
    pub(in crate::collection::search::query) fn get_annotated(
        &self,
        collection: Option<&str>,
        id: u64,
    ) -> Option<std::sync::Arc<serde_json::Value>> {
        self.get_united(collection.and_then(|c| self.annotations.by_name(c)), id)
    }

    /// Node `id` read for a one-pass scan, without memoizing either read:
    /// `(own payload, pattern-property payload)` — the second as
    /// [`Self::get_annotated`] answers it for `collection`.
    pub(in crate::collection::search::query) fn read_unmemoized(
        &self,
        collection: Option<&str>,
        id: u64,
    ) -> (
        Option<std::sync::Arc<serde_json::Value>>,
        Option<std::sync::Arc<serde_json::Value>>,
    ) {
        let own = self
            .storage
            .retrieve(id)
            .ok()
            .flatten()
            .map(std::sync::Arc::new);
        let properties = match collection.and_then(|c| self.annotations.by_name(c)) {
            None => own.clone(),
            Some(index) => sources::union_payload(own.clone(), self.annotations.point(index, id)),
        };
        (own, properties)
    }

    fn get_united(
        &self,
        annotation: Option<usize>,
        id: u64,
    ) -> Option<std::sync::Arc<serde_json::Value>> {
        let Some(index) = annotation else {
            return self.get(id);
        };
        if let Some(hit) = self.united.borrow().get(&(index, id)) {
            return hit.clone();
        }
        let united = sources::union_payload(self.get(id), self.annotations.point(index, id));
        self.united.borrow_mut().insert((index, id), united.clone());
        united
    }
}

/// Where a MATCH walk takes its start nodes from.
#[derive(Clone, Copy)]
pub(in crate::collection::search::query) enum StartNodes<'s> {
    /// Every node the first pattern node matches (label index or scan).
    Scan,
    /// These ids, in this order, each kept when it matches the first pattern
    /// node: `VectorFirst`'s nearest-first seeds.
    Seeded(&'s [u64]),
}

/// Result of a MATCH query traversal.
///
/// Relationship aliases live in exactly one of two maps: fixed-length
/// aliases in `edge_bindings` (scalar edge id), variable-length aliases in
/// `edge_paths` (ordered edge-id list, possibly empty for zero-hop matches).
/// Consumers resolving an alias must consult both (see
/// `where_eval::MatchWhereCtx::edge_targets` for the canonical helper).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MatchResult {
    /// Node ID that was matched.
    pub node_id: u64,
    /// Depth in the traversal (0 = start node).
    pub depth: u32,
    /// Path of edge IDs from start to this node.
    pub path: Vec<u64>,
    /// Bound variables from the pattern (alias -> node_id).
    pub bindings: HashMap<String, u64>,
    /// Bound relationship aliases from the pattern (alias -> edge_id).
    pub edge_bindings: HashMap<String, u64>,
    /// Variable-length relationship aliases (alias -> ordered edge-id list).
    ///
    /// openCypher list semantics: `MATCH (a)-[r*1..3]->(b)` binds `r` to the
    /// LIST of traversed relationships, not a single edge.
    pub edge_paths: HashMap<String, Vec<u64>>,
    /// Similarity score if combined with vector search.
    pub score: Option<f32>,
    /// Projected properties from RETURN clause (EPIC-058 US-007).
    /// Key format: "alias.property" (e.g., "author.name").
    pub projected: HashMap<String, serde_json::Value>,
}

impl MatchResult {
    /// Creates a new match result.
    #[must_use]
    pub fn new(node_id: u64, depth: u32, path: Vec<u64>) -> Self {
        Self {
            node_id,
            depth,
            path,
            bindings: HashMap::new(),
            edge_bindings: HashMap::new(),
            edge_paths: HashMap::new(),
            score: None,
            projected: HashMap::new(),
        }
    }

    /// Adds a variable binding.
    #[must_use]
    pub fn with_binding(mut self, alias: String, node_id: u64) -> Self {
        self.bindings.insert(alias, node_id);
        self
    }

    /// Adds projected properties (EPIC-058 US-007).
    #[must_use]
    pub fn with_projected(mut self, projected: HashMap<String, serde_json::Value>) -> Self {
        self.projected = projected;
        self
    }
}

enum AliasBinding {
    Unchanged,
    Inserted(String),
    Conflict,
}

// The RETURN item parser is VelesQL language, not storage: it lives in
// `velesql` (available without `persistence`, so the WASM executor shares
// it) and is re-exported here under its historical path.
pub use crate::velesql::{parse_projection_item, parse_property_path, ProjectionItem};

/// Context for collecting single-node pattern results (no relationships).
struct SingleNodeCtx<'a> {
    match_clause: &'a MatchClause,
    params: &'a HashMap<String, serde_json::Value>,
    guards: &'a MatchStorageGuards<'a>,
    seen_pairs: &'a mut std::collections::HashSet<(u64, u64)>,
    all_results: &'a mut Vec<MatchResult>,
    bound: RowBound,
    /// S4-08: Pre-computed index filter set. `None` = no index available.
    prefilter: Option<std::collections::HashSet<u64>>,
}

/// Mutable state carried through BFS traversal of a single pattern.
struct TraversalCtx<'a> {
    match_clause: &'a MatchClause,
    params: &'a HashMap<String, serde_json::Value>,
    guards: &'a MatchStorageGuards<'a>,
    guardrail: Option<&'a QueryContext>,
    all_results: &'a mut Vec<MatchResult>,
    bound: RowBound,
    iteration_count: &'a mut u32,
    seen_bindings: &'a mut HashSet<Vec<(u8, String, u64, u64)>>,
}

impl Collection {
    /// Executes a MATCH query on this collection (EPIC-045 US-002).
    ///
    /// This method performs graph pattern matching by:
    /// 1. Finding start nodes matching the first node pattern
    /// 2. Traversing relationships according to the pattern
    /// 3. Filtering results by WHERE clause conditions
    /// 4. Returning results according to RETURN clause
    ///
    /// # Arguments
    ///
    /// * `match_clause` - The parsed MATCH clause
    /// * `params` - Query parameters for resolving placeholders
    ///
    /// # Returns
    ///
    /// Vector of `MatchResult` containing matched nodes and their bindings.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed.
    /// Executes a MATCH query without guard-rail context (backward-compatible entry point).
    ///
    /// Direct entry point for the graph REST `/match` endpoint and the SDK
    /// bindings. Applies RETURN `ORDER BY` and the post-sort `LIMIT` so these
    /// surfaces match the SQL `/query` pipeline (which finalizes via
    /// `finalize_match_results`); without it the result would be raw traversal
    /// order with the ordering clause silently ignored.
    pub fn execute_match(
        &self,
        match_clause: &MatchClause,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<MatchResult>> {
        super::match_dispatch::validate_match_clause(match_clause)?;
        // A `vector NEAR` in WHERE ranks the rows: ordered and limited there.
        let sources = MatchSources::default();
        if let Some(ranked) = self.match_near_ranked(match_clause, params, None, &sources)? {
            return Ok(ranked);
        }
        let mut results = self.execute_match_with_context(match_clause, params, None)?;
        self.apply_match_order_by(&mut results, match_clause, params, &MatchSources::default())?;
        if let Some(limit) = super::match_dispatch::match_return_limit(match_clause) {
            results.truncate(limit);
        }
        Ok(results)
    }

    /// Executes a MATCH query on this collection (EPIC-045 US-002, EPIC-048).
    ///
    /// Performs graph pattern matching: finds start nodes, traverses
    /// relationships, enforces guard-rail limits, filters by WHERE, and
    /// projects RETURN properties.
    ///
    /// Hoists both storage read guards once, in the decreed lock order —
    /// `vector_storage` (2) before `payload_storage` (3) — and passes them
    /// down via [`MatchStorageGuards`] so no callee re-acquires either lock.
    /// The `ConcurrentEdgeStore` manages its own internal shard locks — no
    /// outer lock is needed.
    ///
    /// Callers that already hold both guards (e.g. the aggregation runtime
    /// WHERE evaluation running a MATCH-in-WHERE predicate) must use
    /// [`Self::execute_match_with_guards`] instead of this entry point, which
    /// would re-acquire the locks under them.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed or a guard-rail is violated.
    // Both guards are lent by reference into MatchStorageGuards for the whole
    // match execution; the decree order (2 then 3) is recorded below.
    pub fn execute_match_with_context(
        &self,
        match_clause: &MatchClause,
        params: &HashMap<String, serde_json::Value>,
        ctx: Option<&QueryContext>,
    ) -> Result<Vec<MatchResult>> {
        self.check_match_query_vectors(match_clause, params, None)?;
        self.execute_match_reading(
            match_clause,
            params,
            ctx,
            &MatchSources::default(),
            RowOrder::Clause,
        )
    }

    /// [`Self::execute_match_with_context`] whose `@collection`-annotated
    /// aliases read `sources` too: every guard the walk needs is taken once,
    /// in the cross-collection order [`MatchReads::acquire`] sets.
    ///
    /// `order` says whether the caller re-sorts the rows before `LIMIT`
    /// ([`RowOrder::Rescored`]), which keeps the walk from stopping at it.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed or a guard-rail is violated.
    pub(in crate::collection::search::query) fn execute_match_reading(
        &self,
        match_clause: &MatchClause,
        params: &HashMap<String, serde_json::Value>,
        ctx: Option<&QueryContext>,
        sources: &MatchSources,
        order: RowOrder,
    ) -> Result<Vec<MatchResult>> {
        self.execute_match_from(match_clause, params, ctx, sources, StartNodes::Scan, order)
    }

    /// [`Self::execute_match_reading`] whose walk starts from `starts`.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed or a guard-rail is violated.
    // Every guard is lent into MatchStorageGuards for the whole match
    // execution, in the cross-collection order MatchReads sets.
    #[expect(clippy::significant_drop_tightening)]
    pub(in crate::collection::search::query) fn execute_match_from(
        &self,
        match_clause: &MatchClause,
        params: &HashMap<String, serde_json::Value>,
        ctx: Option<&QueryContext>,
        sources: &MatchSources,
        starts: StartNodes<'_>,
        order: RowOrder,
    ) -> Result<Vec<MatchResult>> {
        // Every text MATCH of the WHERE is read as its hit set, from the text
        // index, before any guard is taken (`bind_match_statement_text`).
        let match_clause = &*self.bind_match_statement_text(match_clause)?;
        let bound = self.row_bound(match_clause, order, ctx);
        // Metric and rows snapshot (config, rank 1) BEFORE the guards. See
        // `MatchStorageGuards`.
        let (metric, rows) = {
            let config = self.storage.config.read();
            (config.metric, RowUniverse::of(&config))
        };
        let reads = MatchReads::acquire(self, sources);
        let guards = MatchStorageGuards::over(metric, rows, &reads);
        self.walk_match(match_clause, params, ctx, &guards, starts, bound)
    }

    /// Guard-accepting MATCH execution of a graph predicate's pattern: the
    /// body of [`Self::execute_match_with_context`], for callers that already
    /// hold the storage guards in decree order and must not re-acquire them
    /// (the anchor evaluation of a graph predicate). It takes the predicate,
    /// not a clause, so the clause it walks holds no WHERE
    /// (`Collection::build_anchor_match_clause`), and so no text `MATCH`
    /// either: binding one reads the text index, which a caller holding the
    /// storage guards must not do.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed or a guard-rail is violated.
    pub(in crate::collection::search::query) fn execute_match_with_guards(
        &self,
        predicate: &crate::velesql::GraphMatchPredicate,
        params: &HashMap<String, serde_json::Value>,
        guards: &MatchStorageGuards<'_>,
    ) -> Result<Vec<MatchResult>> {
        let match_clause = &Self::build_anchor_match_clause(predicate);
        let bound = self.row_bound(match_clause, RowOrder::Clause, None);
        self.walk_match(match_clause, params, None, guards, StartNodes::Scan, bound)
    }

    /// The walk's [`RowBound`]: the context's cardinality limit, else this
    /// collection's configured one (a leaf lock, read once per walk).
    fn row_bound(
        &self,
        match_clause: &MatchClause,
        order: RowOrder,
        ctx: Option<&QueryContext>,
    ) -> RowBound {
        RowBound::new(match_clause, order, ctx, || {
            self.runtime.guard_rails.limits().max_cardinality
        })
    }

    /// The MATCH walk every strategy runs: each pattern from its start nodes,
    /// WHERE evaluated on every row, rows scored by WHERE's first
    /// `similarity()` leaf, held under `bound` ([`RowBound`]).
    fn walk_match(
        &self,
        match_clause: &MatchClause,
        params: &HashMap<String, serde_json::Value>,
        ctx: Option<&QueryContext>,
        guards: &MatchStorageGuards<'_>,
        starts: StartNodes<'_>,
        bound: RowBound,
    ) -> Result<Vec<MatchResult>> {
        // Inline pattern properties take the caller's `$name` values, as the
        // WHERE does (`velesql::inline_properties_hold`).
        let bound_clause = crate::velesql::bind_match_clause(match_clause, params)?;
        let match_clause = &bound_clause;
        if match_clause.patterns.is_empty() {
            return Err(Error::Query(
                "MATCH query must have at least one pattern".to_string(),
            ));
        }

        // Documented contract (VELESQL_SPEC "Default LIMIT"): MATCH ... RETURN
        // has no implicit LIMIT 10 — the walk is bounded by the cardinality
        // guard-rail, and a `Database` refuses more rows than its
        // `search.max_results`.
        let mut all_results: Vec<MatchResult> = Vec::new();
        let mut iteration_count: u32 = 0;

        for pattern in &match_clause.patterns {
            if bound.is_full(all_results.len()) {
                break;
            }
            let start_nodes = self.resolve_start_nodes(pattern, guards, starts)?;
            self.execute_single_pattern(
                pattern,
                &start_nodes,
                match_clause,
                params,
                ctx,
                guards,
                bound,
                &mut all_results,
                &mut iteration_count,
            )?;
        }

        // Accumulate traversal counters into the query context for EXPLAIN
        // ANALYZE to read back. Runs on every GraphFirst MATCH (not only
        // ANALYZE), but it is one relaxed atomic-add per query — negligible, and
        // the per-edge hot loop is untouched. `nodes_visited` = start nodes
        // (added per pattern in execute_single_pattern) + the edge endpoints
        // reached here; `edges_traversed` = edges actually followed. Non-graph
        // queries never reach here.
        if let Some(qc) = ctx {
            let edges = u64::from(iteration_count);
            qc.add_traversal(edges, edges);
        }

        // The WHERE similarity leaf filtered the rows; carry its score on them
        // so ORDER BY similarity() and RETURN similarity() see it.
        self.score_rows_by_where_similarity(&mut all_results, match_clause, params, guards)?;
        Ok(all_results)
    }

    /// Executes a single graph pattern from its resolved start nodes:
    /// dispatches to single-node collection or BFS traversal.
    #[allow(clippy::too_many_arguments)]
    fn execute_single_pattern(
        &self,
        pattern: &GraphPattern,
        start_nodes: &[(u64, HashMap<String, u64>)],
        match_clause: &MatchClause,
        params: &HashMap<String, serde_json::Value>,
        ctx: Option<&QueryContext>,
        guards: &MatchStorageGuards<'_>,
        bound: RowBound,
        all_results: &mut Vec<MatchResult>,
        iteration_count: &mut u32,
    ) -> Result<()> {
        if start_nodes.is_empty() {
            return Ok(());
        }
        // Count the start nodes this pattern examines toward nodes_visited.
        ctx.inspect(|qc| qc.add_traversal(start_nodes.len() as u64, 0));

        // S4-08: Compute index pre-filter once per pattern.
        let prefilter = match_clause
            .where_clause
            .as_ref()
            .and_then(|wc| index_prefilter::compute_index_prefilter(self, pattern, wc, params));

        let mut seen_pairs: std::collections::HashSet<(u64, u64)> =
            std::collections::HashSet::new();

        if pattern.relationships.is_empty() {
            let mut sn_ctx = SingleNodeCtx {
                match_clause,
                params,
                guards,
                seen_pairs: &mut seen_pairs,
                all_results,
                bound,
                prefilter,
            };
            return self.collect_single_node_results(start_nodes, &mut sn_ctx);
        }

        let mut trav_ctx = TraversalCtx {
            match_clause,
            params,
            guards,
            guardrail: ctx,
            all_results,
            bound,
            iteration_count,
            seen_bindings: &mut HashSet::new(),
        };
        self.traverse_pattern(pattern, start_nodes, &self.graph.edge_store, &mut trav_ctx)
    }

    /// Collects results for single-node patterns (no relationships).
    ///
    /// Uses the pre-acquired guards from the context to avoid per-node lock
    /// acquisitions.
    fn collect_single_node_results(
        &self,
        start_nodes: &[(u64, HashMap<String, u64>)],
        ctx: &mut SingleNodeCtx<'_>,
    ) -> Result<()> {
        for (node_id, bindings) in start_nodes {
            if ctx.bound.is_full(ctx.all_results.len()) {
                break;
            }
            // S4-08: Fast-reject via index pre-filter.
            if !index_prefilter::passes_prefilter(ctx.prefilter.as_ref(), *node_id) {
                continue;
            }
            if let Some(ref where_clause) = ctx.match_clause.where_clause {
                if !self.evaluate_where_condition(
                    *node_id,
                    Some(bindings),
                    where_eval::EdgeAliasBindings::NONE,
                    where_clause,
                    ctx.params,
                    ctx.guards,
                )? {
                    continue;
                }
            }
            if ctx.seen_pairs.contains(&(*node_id, *node_id)) {
                continue;
            }
            ctx.seen_pairs.insert((*node_id, *node_id));
            ctx.bound.admit(ctx.all_results.len())?;

            let mut result = MatchResult::new(*node_id, 0, Vec::new());
            result.bindings.clone_from(bindings);
            result.projected = self.project_properties(
                bindings,
                &HashMap::new(),
                &HashMap::new(),
                &ctx.match_clause.return_clause,
                &ctx.guards.payload_memo,
            );
            ctx.all_results.push(result);
        }
        Ok(())
    }

    /// Periodic timeout check every 100 iterations (EPIC-048). The row
    /// count is bounded per row by [`RowBound::admit`] instead.
    #[allow(clippy::unused_self)]
    fn check_periodic_guardrails(
        &self,
        ctx: Option<&QueryContext>,
        iteration_count: u32,
    ) -> Result<()> {
        if !iteration_count.is_multiple_of(100) {
            return Ok(());
        }
        let Some(ctx) = ctx else { return Ok(()) };
        ctx.check_timeout().map_err(Error::from)
    }
}

// Tests moved to match_exec_tests.rs per project rules
