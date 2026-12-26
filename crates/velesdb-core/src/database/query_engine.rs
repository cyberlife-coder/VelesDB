//! Query execution: `execute_query`, `explain_query`, `explain_analyze_query`, plan caching, and DML dispatch.

use crate::observer::{AccessDecision, AccessScope, QueryAccessContext, QueryOperationKind};
use crate::velesql::{
    ActualStats, AdminStatement, DdlStatement, DmlStatement, ExplainOutput, IntrospectionStatement,
    Query, ReadAccess, SelectStatement, TrainStatement,
};
use crate::{Error, Result, SearchResult};

use super::read_authorization::{narrow_where, AuthorizedQuery, GateDecisions};
use super::Database;

/// Outcome of the non-VelesQL read gate ([`Database::read_gate_raw`]).
///
/// Mirrors [`AccessDecision`] but is returned to in-crate callers — the `VelesQL`
/// [`authorize_statement`](Database::authorize_statement) and the raw
/// `gated_search` path — so each enforces the same decision in the shape it
/// needs: `authorize_statement` folds it into the statement it admits, the raw
/// path into a filtered collection search. Keeping one resolver means the observer-consult logic is defined
/// exactly once.
pub(crate) enum RawGateOutcome {
    /// Execute the read unmodified.
    Allow,
    /// Abort the read with this error and zero results (Requirement 1.4).
    Deny(crate::Error),
    /// Execute the read with this scope narrowing applied (Requirement 1.5).
    Scope(AccessScope),
}

/// `query` without the names its `FROM`s go by (`SelectStatement::from_alias`),
/// which no plan reads: a collection handle scopes a statement onto its
/// collection and keeps the name its `FROM` was written with as such a name
/// ([`crate::velesql::scope_to_collection`]) — on the statement and on each
/// set-operation operand — and the read is the database's read of that
/// collection all the same, and so is its plan. (The read an `EXPLAIN`
/// carries is keyed as that read, never as the `EXPLAIN`.) Cleared on the AST, field by field, so a value the statement
/// carries under a map key of the same name (a fusion parameter) stays in
/// the key. A column the statement qualifies with a name stays in its text.
/// Borrowed when no `FROM` goes by a name.
fn without_from_aliases(query: &Query) -> std::borrow::Cow<'_, Query> {
    let operands = query.compound.iter().flat_map(|c| &c.operations);
    let named = std::iter::once(&query.select)
        .chain(operands.map(|(_, operand)| operand))
        .any(|select| !select.from_alias.is_empty());
    if !named {
        return std::borrow::Cow::Borrowed(query);
    }
    let mut keyed = query.clone();
    keyed.select.from_alias.clear();
    for (_, operand) in keyed.compound.iter_mut().flat_map(|c| &mut c.operations) {
        operand.from_alias.clear();
    }
    std::borrow::Cow::Owned(keyed)
}

/// Whether a run stores its statement's plan in the compiled plan cache
/// (CACHE-02). A statement is cached as it is written, and only when its
/// plan depends on nothing resolved at run time. A statement with a scalar
/// subquery never plans as written: it runs as its resolution writes it,
/// which caches nothing, or is refused before it plans (V010); nor does a
/// subquery run to resolve one cache anything.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PlanCaching {
    /// Cache the plan on a miss: a statement run as the caller wrote it.
    Store,
    /// Cache nothing: a statement resolved from a subquery, or a subquery.
    Skip,
}

/// Statement type classification for dispatch routing.
enum StatementType<'a> {
    Admin(&'a AdminStatement),
    Introspection(&'a IntrospectionStatement),
    Ddl(&'a DdlStatement),
    Train(&'a TrainStatement),
    Dml(&'a DmlStatement),
    Match,
    Select,
}

/// Classifies a query into its statement type for routing.
fn classify_statement(query: &Query) -> StatementType<'_> {
    if let Some(admin) = query.admin.as_ref() {
        return StatementType::Admin(admin);
    }
    if let Some(intro) = query.introspection.as_ref() {
        return StatementType::Introspection(intro);
    }
    if let Some(ddl) = query.ddl.as_ref() {
        return StatementType::Ddl(ddl);
    }
    if let Some(train) = query.train.as_ref() {
        return StatementType::Train(train);
    }
    if let Some(dml) = query.dml.as_ref() {
        return StatementType::Dml(dml);
    }
    if query.is_match_query() {
        return StatementType::Match;
    }
    StatementType::Select
}

/// The [`QueryOperationKind`] a read gate is asked about for each
/// [`ReadAccess`]: one classification of a read, shared with every engine
/// that decides from [`Query::gate_reads`].
pub(super) fn operation_kind(access: ReadAccess) -> QueryOperationKind {
    match access {
        ReadAccess::VectorSearch => QueryOperationKind::VectorSearch,
        ReadAccess::TextSearch => QueryOperationKind::TextSearch,
        ReadAccess::HybridSearch => QueryOperationKind::HybridSearch,
        ReadAccess::GraphTraversal => QueryOperationKind::GraphTraversal,
        // `ReadAccess` is `#[non_exhaustive]`: a read it adds is a select
        // until it is given a kind of its own.
        _ => QueryOperationKind::Select,
    }
}

/// Derives the [`QueryOperationKind`] for a resolved query
/// ([`ReadAccess::of_statement`]): MATCH queries are graph traversals; any
/// other statement is classified by its SELECT.
pub(super) fn derive_operation_kind(query: &Query) -> QueryOperationKind {
    operation_kind(ReadAccess::of_statement(query))
}

/// Derives the [`QueryOperationKind`] of one SELECT from its WHERE clause
/// ([`ReadAccess::of_select`]).
pub(super) fn derive_select_operation_kind(select: &SelectStatement) -> QueryOperationKind {
    operation_kind(ReadAccess::of_select(select))
}

/// The [`QueryOperationKind`] of one read site ([`crate::velesql::ReadSite`]).
pub(super) fn site_operation_kind(site: &crate::velesql::ReadSite<'_>) -> QueryOperationKind {
    operation_kind(site.access())
}

impl<'a> QueryAccessContext<'a> {
    /// Builds a read-path [`QueryAccessContext`] from a resolved query.
    ///
    /// Borrows the collection name from `query.select.from` and derives the
    /// [`QueryOperationKind`] from the query shape. `principal` and
    /// `tenant_hint` are left unset here: they are opaque, caller-supplied
    /// hints that core never derives from the query itself, so callers that
    /// have them populate the context after construction.
    #[must_use]
    pub fn from_query(query: &'a Query) -> Self {
        Self {
            collection: query.select.from.as_str(),
            operation: derive_operation_kind(query),
            principal: None,
            tenant_hint: None,
        }
    }
}

impl Database {
    /// AND-composes a control-plane [`AccessScope`]'s filter into a query's
    /// WHERE clause, returning a narrowed clone (Requirement 1.5).
    ///
    /// The scope filter is combined with any existing WHERE predicate via
    /// [`crate::velesql::Condition::And`], with the pre-existing predicate as the left operand
    /// so it is never rewritten or removed — the composition can only *narrow*
    /// the result set, never widen it. When the query has no WHERE clause, the
    /// scope filter becomes the WHERE clause. A scope with no filter returns an
    /// unmodified clone.
    ///
    /// `scope.tenant` is deliberately **not** turned into a data-plane
    /// predicate here: it is an opaque hint the observer/adapter layer records
    /// and forwards for audit and routing, kept policy-free in core.
    #[must_use]
    pub fn apply_scope(query: &Query, scope: &AccessScope) -> Query {
        let mut narrowed = query.clone();
        if let Some(filter) = scope.filter.clone() {
            narrow_where(&mut narrowed.select.where_clause, filter);
        }
        narrowed
    }

    /// Produces a canonical JSON string for a `serde_json::Value`.
    ///
    /// Recursively sorts the keys of every JSON object so that two values
    /// representing the same logical structure always produce identical bytes,
    /// regardless of the `HashMap` iteration order used during serialization.
    ///
    /// This is required because `FusionConfig::params` and
    /// `TrainStatement::params` are `HashMap`-backed; `serde_json` serialises
    /// them in hash-order, which is non-deterministic across invocations.
    /// Every key stays: what no plan reads is cleared on the AST before it
    /// is serialised ([`without_from_aliases`]), never by a key's name.
    fn canonical_json(value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(map) => {
                // Without the `preserve_order` feature flag, `serde_json::Map` is already
                // backed by `BTreeMap` and therefore already sorted. This explicit sort
                // step is kept as defense-in-depth: if `preserve_order` is ever enabled
                // in `Cargo.toml` (which switches the backing store to `IndexMap` and
                // preserves insertion order), the canonical key ordering is still upheld
                // without any change to this function.
                let sorted: serde_json::Map<String, serde_json::Value> = map
                    .into_iter()
                    .map(|(k, v)| (k, Self::canonical_json(v)))
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .collect();
                serde_json::Value::Object(sorted)
            }
            serde_json::Value::Array(arr) => {
                serde_json::Value::Array(arr.into_iter().map(Self::canonical_json).collect())
            }
            other => other,
        }
    }

    /// Builds a deterministic cache key for a query (CACHE-02).
    ///
    /// Serialises the query to canonical JSON (object keys sorted recursively),
    /// reads the current `schema_version`, and gathers per-collection
    /// `write_generation` and index generation counters (sorted by
    /// collection name) to form a `PlanKey`: a write, and a `CREATE INDEX`
    /// or `DROP INDEX` on any path, each move the key.
    ///
    /// The names the statement's `FROM`s go by (`SelectStatement::from_alias`)
    /// are no part of the key: no plan reads them, and a collection handle
    /// writes one when it scopes a statement onto its collection.
    ///
    /// The key of a statement as it is written: a top-level `MATCH` that
    /// names its collection through `_collection` is planned on that
    /// collection, which only `plan_key` reads from the parameters.
    ///
    /// # Why canonical JSON instead of `Debug`
    ///
    /// `format!("{query:?}")` is non-deterministic when the `Query` AST
    /// contains `HashMap`-backed fields (`FusionConfig::params`,
    /// `TrainStatement::params`) because `HashMap` iteration order is not
    /// guaranteed across invocations. Canonical JSON with sorted object keys
    /// is stable and produces the same byte sequence for logically identical
    /// queries.
    #[must_use]
    pub fn build_plan_key(&self, query: &crate::velesql::Query) -> crate::cache::PlanKey {
        use std::hash::{BuildHasher, Hasher};

        // Serialise via serde_json, then canonicalise (sort object keys) before hashing.
        // Fallback to Debug representation if serialization fails (should never happen in
        // practice since all Query fields are Serialize, but erring on the side of liveness).
        let keyed = without_from_aliases(query);
        let query_text = serde_json::to_value(keyed.as_ref())
            .map(Self::canonical_json)
            .and_then(|v| serde_json::to_string(&v))
            .unwrap_or_else(|_| format!("{keyed:?}"));

        let mut hasher = rustc_hash::FxBuildHasher.build_hasher();
        hasher.write(query_text.as_bytes());
        let query_hash = hasher.finish();

        let schema_version = self.schema_version();
        let collection_names = Self::referenced_collection_names(query);

        // Build generations vector in sorted collection order: a collection's
        // data and its index set, each a counter that only grows, so their
        // sum moves whenever either does (`PlanKey::collection_generations`).
        let collection_generations: smallvec::SmallVec<[u64; 4]> = collection_names
            .iter()
            .map(|name| {
                self.collection_write_generation(name).unwrap_or(0)
                    + self.collection_index_generation(name).unwrap_or(0)
            })
            .collect();

        // Issue #608: parallel vector of analyze generations so that running
        // ANALYZE alone (no data mutation) still flips the cache key and
        // rebuilds plans with the fresh calibrated cost estimates.
        let analyze_generations: smallvec::SmallVec<[u64; 4]> = collection_names
            .iter()
            .map(|name| self.collection_analyze_generation(name).unwrap_or(0))
            .collect();

        crate::cache::PlanKey {
            // Issue #902: store the canonical text so PlanKey equality is
            // collision-safe. query_hash stays a Hash accelerator only.
            query_text: query_text.into(),
            query_hash,
            schema_version,
            collection_generations,
            analyze_generations,
        }
    }

    /// Returns the query plan for a query, with cache status populated (CACHE-02).
    ///
    /// The EXPLAIN contract is owned here, for every surface
    /// ([`crate::velesql::planned_statement`], `VELESQL_SPEC`, EXPLAIN): a read
    /// is planned — a SELECT (each compound operand included), a MATCH, a
    /// SELECT EDGES, or the read an `EXPLAIN` statement carries; a write,
    /// `DESCRIBE` and `SHOW` are refused. The plan shows the PLANNED path and
    /// binds no parameter: one the statement names and `params` lacks is
    /// not an error, one it does not name is ignored.
    ///
    /// If the plan is cached, returns it with `cache_hit: Some(true)` and
    /// `plan_reuse_count` set. Otherwise generates a fresh plan with
    /// `cache_hit: Some(false)`.
    ///
    /// A plan-only EXPLAIN reads the collection's calibrated statistics, so
    /// the read gate decides it here — in-core, so the REST `/query/explain`
    /// plan path, the `EXPLAIN` statement executor, and the CLI/Python
    /// facades all inherit it rather than each remembering to gate. A denial
    /// refuses; a scope, which a plan cannot row-narrow, refuses too.
    ///
    /// # Design decision: `explain_query` does not populate the cache
    ///
    /// `explain_query` intentionally does **not** insert a new plan into the
    /// compiled plan cache. EXPLAIN is a diagnostic operation; allowing it to
    /// influence cache state would make cache metrics (hit/miss ratios,
    /// `plan_reuse_count`) unreliable because EXPLAIN calls would be
    /// indistinguishable from real execution hits. Only `execute_query` is
    /// authorised to write to the cache.
    ///
    /// # Errors
    ///
    /// Returns an error if the query is invalid, is no read
    /// ([`crate::velesql::ensure_plannable`]) or the read gate refuses it,
    /// and [`Error::CollectionNotFound`] when a collection the read names —
    /// its `FROM`, a JOIN's other side, a set-operation operand, a scalar
    /// subquery's `FROM`, a `MATCH` target or `@collection`, a `SELECT
    /// EDGES` collection — does not exist
    /// ([`crate::velesql::Query::ensure_reads_exist`]). A plan-only
    /// `EXPLAIN` runs no scalar subquery, and refuses one that reads no
    /// collection as its run would. A `MATCH` that names no target is
    /// planned — there is none to resolve — where the read refuses it for
    /// want of one.
    pub fn explain_query(
        &self,
        query: &crate::velesql::Query,
    ) -> Result<crate::velesql::QueryPlan> {
        self.explain_query_with_params(query, &std::collections::HashMap::new())
    }

    /// [`explain_query`](Self::explain_query) with the caller's statement
    /// params, so a read whose target rides in `params` — a `MATCH` addressed
    /// through `_collection` rather than the statement text — is gated on the
    /// collection it actually reads (issue #2598).
    ///
    /// # Errors
    ///
    /// Same as [`explain_query`](Self::explain_query).
    pub fn explain_query_with_params(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<crate::velesql::QueryPlan> {
        self.explain_query_ctx(query, params, &GateDecisions::default())
    }

    /// [`explain_query`](Self::explain_query) with the caller's params (so a
    /// `_collection`-addressed inner query is decided on the collection it
    /// actually reads) and the statement's decision memo (issue #2588), so the
    /// `EXPLAIN` statement executor and `EXPLAIN ANALYZE` replay the gate's
    /// answers instead of consulting the observer a second time.
    pub(super) fn explain_query_ctx(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<crate::velesql::QueryPlan> {
        // The EXPLAIN contract (VELESQL_SPEC, EXPLAIN) — the read an EXPLAIN
        // statement carries is planned, what has no read plan is refused —
        // and what no run of it would execute is refused with the run's own
        // words — before the gate, so a refusal reads nothing.
        let query = crate::velesql::planned_statement(query)?;
        let query = &*crate::velesql::runnable(query)?;
        self.authorize_unscoped_statement(query, params, decisions)?;
        // After the gate, so a refused caller learns nothing about which
        // collections exist.
        self.resolve_read_sources(query, params)?;

        Ok(self.cached_plan(query, params))
    }

    /// Executes a query with instrumentation and returns both plan and actual stats.
    ///
    /// Unlike `explain_query` (plan only) and `execute_query` (results only),
    /// this method returns the full [`ExplainOutput`] with measured statistics.
    /// The normal `execute_query` path is untouched — zero overhead on
    /// non-ANALYZE queries. An aggregation ([`Query::is_aggregation`]) runs
    /// the aggregate engine, as [`Self::execute_statement`] routes it, and
    /// its actual rows are the rows it returns: one for a scalar aggregate,
    /// one per group for a `GROUP BY`.
    ///
    /// It runs what [`Self::explain_query`] plans, nothing else
    /// ([`crate::velesql::planned_statement`]): the read an `EXPLAIN`
    /// statement carries, never a write, `DESCRIBE` or `SHOW`. The plan it
    /// reports is the planned path; `actual_stats` says what ran
    /// (`executed_filter_strategy`), which can differ.
    ///
    /// # Errors
    ///
    /// Returns an error if the query is invalid, is no read
    /// ([`crate::velesql::ensure_plannable`]), or execution fails.
    pub fn explain_analyze_query(
        &self,
        query: &Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<ExplainOutput> {
        // The plan's contract, first: a write is refused here, so ANALYZE
        // never runs one, and the read an EXPLAIN statement carries is the
        // one that runs.
        let query = crate::velesql::planned_statement(query)?;

        // One memo for the plan read and the executed read: EXPLAIN ANALYZE
        // is a single statement, so each collection it reads is decided once
        // (issue #2588).
        let decisions = GateDecisions::default();
        let plan = self.explain_query_ctx(query, params, &decisions)?;
        let start = std::time::Instant::now();
        // The executed read is the statement's one report, MATCH or not.
        let (rows, nodes, edges, executed_strategy) =
            self.report_statement(query, params, || {
                self.execute_analyzed(query, params, &decisions)
            })?;
        let stats = ActualStats::from_counted(rows, start.elapsed(), nodes, edges)
            .with_executed_filter_strategy(executed_strategy);
        let node_stats = crate::velesql::build_leaf_node_stats(
            &plan.root,
            stats.actual_rows,
            stats.actual_time_ms,
        );
        Ok(ExplainOutput::with_stats(plan, stats, node_stats))
    }

    /// Executes a `VelesQL` query with database-level JOIN resolution.
    ///
    /// This method resolves JOIN target collections from the database registry
    /// and executes JOIN runtime in sequence. A SELECT stores its plan in the
    /// compiled plan cache when its key holds none, for `EXPLAIN` to report
    /// (`cache_hit`, CACHE-02); the run itself plans its statement and reads
    /// no cached plan.
    ///
    /// An aggregation ([`Query::is_aggregation`]) is no row read: it runs
    /// through [`Self::execute_statement`], which routes it to
    /// [`Self::execute_aggregate`].
    ///
    /// # Errors
    ///
    /// Returns an error if the base collection or any JOIN collection is
    /// missing, and [`Error::Query`] for an aggregation.
    pub fn execute_query(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Vec<SearchResult>> {
        super::handle_read::refuse_aggregation_rows(query)?;
        // Requirement 1: read-path control-plane gate. `authorize_statement`
        // asks the observer once per collection the statement reads — its
        // target, each set-operation operand, each JOIN's secondary side, each
        // MATCH `@collection` — before anything is read. Compound / JOIN
        // sub-executions re-enter `execute_select_operand`, not
        // `execute_query`, so the gate never double-fires. Non-read statements
        // (DDL/admin/train/introspection) keep their own gates and are not
        // gated here (Requirement 3.5). Of a DML statement, what it reads is:
        // `SELECT EDGES`, and the rows or the edge a write selects.
        //
        // Requirement 2: `on_query` fires once per statement, here at its
        // boundary — never inside `execute_query_gated`, which the scalar
        // subqueries this statement resolves re-enter.
        self.report_statement(query, params, || {
            let decisions = GateDecisions::default();
            self.execute_query_gated(query, params, None, &decisions, PlanCaching::Store)
        })
    }

    /// Runs one whole statement and, when it completes, reports it to the
    /// observer's `on_query` once, under the collection it reads first
    /// ([`crate::velesql::collection_target`]) — `select.from`, or `_collection` for a top-level
    /// MATCH, which is exactly the case a telemetry hook must not lose (a
    /// `_collection` the gate refuses fails the statement, which reports
    /// nothing).
    ///
    /// The statement is the unit: its scalar subqueries, compound operands
    /// and JOIN stages run inside `run` and are folded into this one
    /// measurement, so none of them is reported on its own. A refused or
    /// failed statement reports nothing. With no observer registered this is
    /// a single `Option` presence check (Requirement 2.4); see
    /// [`report_read`](Self::report_read).
    pub(super) fn report_statement<T>(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        run: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let target = crate::velesql::collection_target(query, params);
        self.report_read(target.ok().flatten().unwrap_or(""), run)
    }

    /// Shared pre-flight + execution used by the plain path, the EXPLAIN
    /// ANALYZE counted path and scalar subqueries, so they can never drift:
    /// what the statement alone decides, subquery resolution, the read-path
    /// gate, then the execution — with an optional executed-strategy probe threaded to the
    /// base-collection call. `decisions` is the statement's gate memo
    /// (issue #2588): subqueries resolved below record into it, so a subquery
    /// on the outer statement's own collection is decided once. `caching`
    /// says whether the run caches its plan ([`PlanCaching`]); the statement
    /// a subquery's resolution writes caches none.
    ///
    /// Unreported: a subquery is part of its statement, so telemetry belongs
    /// to the statement's entry point ([`report_statement`](Self::report_statement)).
    pub(super) fn execute_query_gated(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        probe: Option<&crate::database::StrategyProbeSlot>,
        decisions: &GateDecisions,
        caching: PlanCaching,
    ) -> Result<Vec<SearchResult>> {
        let query = &*crate::velesql::runnable(query)?;
        let resolved = self.resolve_subqueries(query, params, decisions)?;
        let (query, caching) = match &resolved {
            Some(resolved) => {
                // Asked of the resolved statement too: a value a subquery
                // returned can make a HAVING no threshold compares with.
                crate::velesql::check_runnable(resolved)?;
                (resolved, PlanCaching::Skip)
            }
            None => (query, caching),
        };
        let authorized = self.admit_statement(query, params, decisions)?;
        let mut results =
            self.execute_query_inner(&authorized, params, probe, decisions, caching)?;
        // `search.max_results` is the deployment-wide ceiling on the rows one
        // query hands back (#2591). It clamps here, at the outermost boundary,
        // rather than inside the engine: compound operands, JOIN stages and
        // MATCH candidate pools keep their own fetch windows, and only what
        // the caller receives is bounded.
        results.truncate(self.config.search.max_results);
        Ok(results)
    }

    /// Non-VelesQL read-path gate, shared by
    /// [`authorize_statement`](Self::authorize_statement) and the raw
    /// `gated_search` read path (vector / text / hybrid / graph search
    /// and memory recall that never build a `VelesQL` [`Query`]).
    ///
    /// Fast path: a single `Option` presence check when no observer is
    /// registered returns [`RawGateOutcome::Allow`] with zero allocation and no
    /// hook call, preserving the zero-overhead contract (Requirement 1.8). When
    /// an observer is present it builds a [`QueryAccessContext`] from the
    /// caller-supplied collection / operation / principal / tenant and consults
    /// [`on_query_request`](crate::observer::DatabaseObserver::on_query_request).
    ///
    /// Unlike [`authorize_statement`](Self::authorize_statement), the caller is
    /// responsible for having already established that this is a read path —
    /// the raw callers are search primitives that are reads by construction.
    ///
    /// # Errors
    ///
    /// Returns the observer's `Err` for an internal failure. Access denial is
    /// carried in [`RawGateOutcome::Deny`], not the `Result` error channel.
    pub(crate) fn read_gate_raw(
        &self,
        collection: &str,
        operation: QueryOperationKind,
        principal: Option<&str>,
        tenant_hint: Option<&str>,
    ) -> Result<RawGateOutcome> {
        let Some(observer) = self.observer.as_ref() else {
            return Ok(RawGateOutcome::Allow); // zero-overhead fast path
        };
        let ctx = QueryAccessContext {
            collection,
            operation,
            principal,
            tenant_hint,
        };
        match observer.on_query_request(&ctx)? {
            AccessDecision::Allow => Ok(RawGateOutcome::Allow),
            AccessDecision::Deny(err) => Ok(RawGateOutcome::Deny(err)),
            AccessDecision::AllowWithScope(scope) => {
                Self::check_scope_expressible(&scope)?;
                Ok(RawGateOutcome::Scope(scope))
            }
        }
    }

    /// Fails closed on a scope filter the row-filter lowering cannot express
    /// (VELES-009): a `similarity()`/vector/graph conjunct would lower to a
    /// match-all tautology — silently unscoped — and a full-text `MATCH`, a
    /// `$param` or a subquery would silently narrow by the wrong predicate.
    /// The refusal is [`Error::Config`], the same answer a scope gets on a
    /// read that has no filter channel at all.
    fn check_scope_expressible(scope: &AccessScope) -> Result<()> {
        let Some(filter) = &scope.filter else {
            return Ok(());
        };
        if let Some(construct) = crate::filter::inexpressible_scope_construct(filter) {
            return Err(Error::Config(format!(
                "observer scope filter contains {construct}, which cannot be \
                 expressed as a row-level metadata predicate; refusing to run \
                 unscoped"
            )));
        }
        Ok(())
    }

    /// Test-only accessor exposing the [`Cow`] statement
    /// [`authorize_statement`](Self::authorize_statement) admits, so tests can
    /// assert the no-observer read path is a single pointer
    /// check that returns [`Cow::Borrowed`](std::borrow::Cow::Borrowed) with no
    /// query clone (Requirement 8.2 — Quality Bar Gate 2, p50 latency).
    ///
    /// Compiled only under `cfg(test)`, so it adds nothing to the production
    /// surface. Wall-clock p50 is checked separately, against a loose floor,
    /// by the `perf-gate-e2e` job of `.github/workflows/ci.yml`; this accessor
    /// pins the structural "zero-overhead when no observer" half of the gate
    /// deterministically, without a flaky timing threshold.
    #[cfg(test)]
    pub(super) fn read_gate_cow_for_test<'q>(
        &self,
        query: &'q crate::velesql::Query,
        params: &'q std::collections::HashMap<String, serde_json::Value>,
        decisions: &'q GateDecisions,
    ) -> Result<std::borrow::Cow<'q, crate::velesql::Query>> {
        self.authorize_statement(query, params, decisions)
            .map(AuthorizedQuery::into_query)
    }

    /// Returns `true` when the statement is a gated read path (SELECT or MATCH).
    ///
    /// Admin, introspection, DDL, TRAIN, and DML statements are excluded: they
    /// route through their own control-plane gates and must not be double-gated
    /// by the read-path hook.
    pub(super) fn is_read_path(query: &crate::velesql::Query) -> bool {
        matches!(
            classify_statement(query),
            StatementType::Match | StatementType::Select
        )
    }

    /// Executes a query after the read gate has resolved (Requirement 1).
    ///
    /// This is the single dispatch entry the gate delegates to; it fires
    /// exactly once per top-level query and is *not* re-entered by compound /
    /// JOIN sub-executions, so telemetry (Task 5.1) can wrap it cleanly without
    /// double-counting.
    fn execute_query_inner(
        &self,
        authorized: &AuthorizedQuery<'_>,
        params: &std::collections::HashMap<String, serde_json::Value>,
        probe: Option<&crate::database::StrategyProbeSlot>,
        decisions: &GateDecisions,
        caching: PlanCaching,
    ) -> Result<Vec<SearchResult>> {
        let query = authorized.query();
        if let Some(results) = self.dispatch_non_select(authorized, params, decisions)? {
            return Ok(results);
        }

        // Check the cache WITHOUT recording hit/miss metrics (CACHE-02).
        //
        // `contains()` is used instead of `get().is_some()` so that this
        // existence check does not increment the hit/miss counters or
        // `reuse_count`. Only `explain_query` (which surfaces these values to
        // callers) should call `get()`. A run that caches nothing
        // ([`PlanCaching::Skip`]) builds no key.
        let store = caching == PlanCaching::Store && !self.plan_is_cached(query, params);

        let results = self.execute_select_query(authorized, params, probe)?;

        // Populate cache on miss (CACHE-02). The plan is built now, and keyed
        // by what it was built on (`populate_plan_cache`): a write or an index
        // change since the check above moved the key, not the plan.
        if store {
            self.populate_plan_cache(query, params);
        }

        Ok(results)
    }

    /// Classifies and dispatches non-SELECT statement types.
    ///
    /// Returns `Ok(Some(results))` if handled, `Ok(None)` for SELECT queries.
    fn dispatch_non_select(
        &self,
        authorized: &AuthorizedQuery<'_>,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Option<Vec<SearchResult>>> {
        // Classify the statement type (at most one is Some).
        let stmt_type = classify_statement(authorized.query());
        match stmt_type {
            StatementType::Admin(admin) => Ok(Some(self.execute_admin(admin)?)),
            StatementType::Introspection(intro) => {
                Ok(Some(self.execute_introspection(intro, params, decisions)?))
            }
            StatementType::Ddl(ddl) => Ok(Some(self.execute_ddl(ddl, decisions)?)),
            StatementType::Train(train) => Ok(Some(self.execute_train(train)?)),
            StatementType::Dml(dml) => Ok(Some(self.execute_dml(dml, params, decisions)?)),
            StatementType::Match => Ok(Some(self.execute_match_routed(authorized, params)?.0)),
            StatementType::Select => Ok(None),
        }
    }

    /// Routes a MATCH query to its target collection, returning results plus
    /// the graph-traversal counters `(nodes_visited, edges_traversed)`
    /// measured during execution (for EXPLAIN ANALYZE; the plain execution
    /// path discards them).
    ///
    /// The target is the collection the read gate decided on: the query's
    /// `FROM`, else a `"_collection"` key in `params` (programmatic API).
    /// Each `@collection` annotation is resolved here, before the MATCH takes
    /// any collection lock, so the annotated nodes' properties are read
    /// during the walk — by WHERE, ORDER BY, RETURN and the pattern alike.
    fn execute_match_routed(
        &self,
        authorized: &AuthorizedQuery<'_>,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<(Vec<SearchResult>, u64, u64)> {
        let query = authorized.query();
        let coll = self.resolve_read_target(authorized, crate::velesql::MATCH_TARGET_MISSING)?;
        let sources = self.match_sources(query.match_clause.as_ref())?;
        let counted = coll.execute_query_counted_reading(query, params, &sources)?;
        let (mut results, nodes_visited, edges_traversed) = (
            counted.results,
            counted.nodes_visited,
            counted.edges_traversed,
        );
        // MATCH `RETURN` has no implicit LIMIT — `search.max_results` is the
        // ceiling that bounds it (#2591).
        results.truncate(self.config.search.max_results);
        Ok((results, nodes_visited, edges_traversed))
    }

    /// Executes a query and returns graph-traversal counters for EXPLAIN ANALYZE.
    ///
    /// MATCH queries report real `(nodes_visited, edges_traversed)`; every other
    /// statement type reports `(_, 0, 0)` (no graph traversal occurred).
    pub(super) fn execute_query_counted(
        &self,
        query: &Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<(
        Vec<SearchResult>,
        u64,
        u64,
        Option<crate::velesql::FilterStrategy>,
    )> {
        if query.is_match_query() {
            // The MATCH executor takes only an admitted statement, so this
            // counted path (EXPLAIN ANALYZE) passes the same gate as
            // `execute_query` — replaying the plan phase's answers through
            // `decisions` rather than consulting a second time (issue #2588).
            let authorized = self.admit_statement(query, params, decisions)?;
            let (results, nodes, edges) = self.execute_match_routed(&authorized, params)?;
            return Ok((results, nodes, edges, None));
        }
        // The exact pre-steps of execute_query (shared execute_query_gated
        // inner — the two paths cannot drift), with a probe threaded to the
        // base-collection call so EXPLAIN ANALYZE reports the ran strategy.
        let slot: crate::database::StrategyProbeSlot =
            std::sync::Arc::new(crate::guardrails::ExecutedStrategyCell::default());
        let caching = PlanCaching::Store;
        let results = self.execute_query_gated(query, params, Some(&slot), decisions, caching)?;
        Ok((results, 0, 0, slot.get()))
    }

    /// Executes the SELECT portion of a query, resolving JOINs if present.
    fn execute_select_query(
        &self,
        authorized: &AuthorizedQuery<'_>,
        params: &std::collections::HashMap<String, serde_json::Value>,
        probe: Option<&crate::database::StrategyProbeSlot>,
    ) -> Result<Vec<SearchResult>> {
        let query = authorized.query();
        let first = self.resolve_collection(&query.select.from)?;
        let joined = super::query_engine_join::JoinedRead::begin(authorized, &first);
        // A compound has several strategies. Only a single SELECT can publish one.
        let probe = probe.filter(|_| query.compound.is_none());
        let mut run = |operand: &crate::velesql::Query| {
            self.execute_select_operand(operand, params, probe, (query, &first), joined.as_ref())
        };
        let rows = if query.compound.is_some() {
            first.execute_compound_read(query, params, &mut run)?
        } else {
            run(query)?
        };
        if let Some(joined) = joined {
            joined.finish(&first, rows.len().min(self.config.search.max_results))?;
        }
        Ok(rows)
    }

    /// Every collection name the SELECT `query` states reads, in the order
    /// the read resolves them: its `FROM` and its JOINs, then those of each
    /// set-operation operand.
    pub(super) fn select_sources(query: &crate::velesql::Query) -> impl Iterator<Item = &str> {
        let operands = query.compound.iter().flat_map(|c| &c.operations);
        std::iter::once(&query.select)
            .chain(operands.map(|(_, select)| select))
            .flat_map(|select| {
                let joined = select.joins.iter().map(|join| join.table.as_str());
                std::iter::once(select.from.as_str()).chain(joined)
            })
    }

    /// Refuses a statement, or its plan, naming a collection that does not
    /// exist — any collection the read gate decides for it, scalar
    /// subqueries included ([`Query::ensure_reads_exist`], the one rule the
    /// WASM executor answers by too). The target of a write is left to its
    /// executor, which looks it up after the write gate: a caller refused
    /// the write learns nothing about whether it exists.
    ///
    /// # Errors
    ///
    /// [`Error::CollectionNotFound`] for the first one that does not exist.
    pub(super) fn resolve_read_sources(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        let written = |name: &str| query.read_sites().iter().any(|site| site.is_written(name));
        query.ensure_reads_exist(params, |read| {
            self.resolve_collection(read.collection).is_ok() || written(read.collection)
        })
    }

    /// The collections `clause`'s `@collection` annotations name, resolved
    /// before the MATCH takes any lock (see `match_exec::sources`). A clause
    /// without annotations, or no clause, resolves nothing.
    ///
    /// # Errors
    ///
    /// [`Error::CollectionNotFound`] for an annotation naming no collection.
    pub(super) fn match_sources(
        &self,
        clause: Option<&crate::velesql::MatchClause>,
    ) -> Result<crate::collection::search::query::match_exec::MatchSources> {
        clause.map_or_else(
            || Ok(crate::collection::search::query::match_exec::MatchSources::default()),
            |clause| {
                crate::collection::search::query::match_exec::MatchSources::for_clause(
                    clause,
                    |name| self.resolve_collection(name),
                )
            },
        )
    }

    /// Resolves a collection by name from all typed registries.
    ///
    /// Priority: vector collections first, then graph, then metadata.
    /// Returns the inner `Collection` for query execution.
    pub(super) fn resolve_collection(&self, name: &str) -> Result<crate::collection::Collection> {
        if let Some(vc) = self.get_vector_collection(name) {
            return Ok(vc.inner);
        }
        if let Some(gc) = self.get_graph_collection(name) {
            return Ok(gc.inner);
        }
        if let Some(mc) = self.get_metadata_collection(name) {
            return Ok(mc.inner);
        }
        Err(Error::CollectionNotFound(name.to_string()))
    }

    /// Resolves a collection that supports write operations (INSERT/UPDATE/TRAIN).
    ///
    /// Resolves the same registries as `resolve_collection` (vector, then
    /// graph, then metadata) — the distinct name exists for call-site intent
    /// (write path vs. read path), not a difference in what gets resolved.
    /// Metadata-only collections support INSERT/UPDATE for metadata fields
    /// (no vectors).
    pub(super) fn resolve_writable_collection(
        &self,
        name: &str,
    ) -> Result<crate::collection::Collection> {
        self.resolve_collection(name)
    }

    /// Dispatches a DML statement (INSERT, UPSERT, UPDATE, DELETE, or edge mutations).
    pub(super) fn execute_dml(
        &self,
        dml: &crate::velesql::DmlStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        match dml {
            crate::velesql::DmlStatement::Insert(stmt) => {
                self.execute_insert(stmt, params, "INSERT", decisions)
            }
            crate::velesql::DmlStatement::Upsert(stmt) => {
                self.execute_insert(stmt, params, "UPSERT", decisions)
            }
            crate::velesql::DmlStatement::Update(stmt) => {
                self.execute_update(stmt, params, decisions)
            }
            crate::velesql::DmlStatement::InsertEdge(stmt) => self.execute_insert_edge(stmt),
            crate::velesql::DmlStatement::Delete(stmt) => {
                self.execute_delete(stmt, params, decisions)
            }
            crate::velesql::DmlStatement::DeleteEdge(stmt) => self.execute_delete_edge(stmt),
            crate::velesql::DmlStatement::SelectEdges(stmt) => self.execute_select_edges(stmt),
            crate::velesql::DmlStatement::InsertNode(stmt) => self.execute_insert_node(stmt),
        }
    }
}
