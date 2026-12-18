//! VelesQL query methods for `PyGraphCollection`, extracted from `graph_collection.rs`.
//!
//! Contains the `#[pymethods]` impl block for VelesQL parity: `query`,
//! `match_query`, `explain`, `explain_analyze`, and `query_ids`.

use pyo3::prelude::*;
use std::collections::HashMap;

use crate::collection::query::{
    build_explain_analyze_dict, convert_params, parse_read_only_velesql, plan_to_dict,
    refuse_aggregation_ids, run_match_on, run_velesql_match, run_velesql_select,
    run_velesql_select_ids,
};
use crate::collection_helpers::core_err;
use crate::graph_collection::PyGraphCollection;

#[pymethods]
impl PyGraphCollection {
    /// Execute a VelesQL query (SELECT or MATCH).
    ///
    /// Args:
    ///     query_str: VelesQL query string
    ///     params: Query parameters (vectors as lists/numpy arrays, scalars)
    ///
    /// Returns:
    ///     List of result dicts; an aggregate (``COUNT``, ``SUM``, ``AVG``,
    ///     ``MIN``, ``MAX``, or a ``GROUP BY``) returns its rows instead, as
    ///     ``Database.execute_query`` does: one dict of its values without
    ///     ``GROUP BY``, one per group with it.
    ///
    /// Raises:
    ///     ValueError: If the statement writes (DDL, DML, ``TRAIN``,
    ///         ``FLUSH``). A collection's query methods run reads only: a
    ///         write names its own target, so it goes through
    ///         ``Database.execute_query``.
    ///
    /// The statement reads this collection, whatever its ``FROM`` names:
    /// the top-level ``FROM`` and every ``UNION`` / ``INTERSECT`` /
    /// ``EXCEPT`` operand written with the same name (which stays usable as
    /// an alias, so ``other.price`` still resolves), a ``JOIN`` or scalar
    /// subquery on that same written name, ``SELECT EDGES``, a ``MATCH``
    /// (whatever a ``_collection`` key in ``params`` says) and the statement
    /// an ``EXPLAIN`` carries. A statement that reads any other collection
    /// (``ParsedStatement.read_collections()``) — a ``JOIN``, a scalar
    /// subquery, an operand or a MATCH ``@collection`` naming it — is
    /// refused with ``VelesQLError``; run it through
    /// ``Database.execute_query``. ``SHOW`` / ``DESCRIBE`` run as written.
    ///
    /// # Cross-Collection MATCH
    ///
    /// A MATCH node annotated ``@collection`` reads its properties from the
    /// named collection during the walk, while the edges are this
    /// collection's.
    ///
    /// Example:
    ///     >>> results = graph.query(
    ///     ...     "SELECT * FROM kg WHERE category = 'person' LIMIT 10"
    ///     ... )
    ///     >>> # Cross-collection MATCH: edges here, Category nodes' properties
    ///     >>> # from the 'categories' collection
    ///     >>> results = graph.query(
    ///     ...     "MATCH (p:Product)-[:IN]->(c:Category@categories) "
    ///     ...     "RETURN p.name, c.label LIMIT 20"
    ///     ... )
    #[pyo3(signature = (query_str, params=None))]
    fn query(
        &self,
        py: Python<'_>,
        query_str: &str,
        params: Option<HashMap<String, Py<PyAny>>>,
    ) -> PyResult<Vec<Py<PyAny>>> {
        // Execute through the owning database (not the detached graph leaf) so
        // the VelesQL read path passes the control-plane observer gate (audit
        // F-5.4, #1392; mirrors `Collection.query`). A bare MATCH inherits
        // this collection's name, preserving the leaf semantics (the leaf
        // always executed against itself, so `params["_collection"]` never
        // re-targeted this method) while keying the gate on the collection
        // actually read. `@collection` payload enrichment applies at the
        // facade as it does for `Database.execute_query`.
        run_velesql_select(py, query_str, params, &self.db, &self.name)
    }

    /// Execute a MATCH graph traversal query.
    ///
    /// This is the primary method for Cypher-like graph pattern matching
    /// in VelesQL. Edges added via `add_edge()` are found by this method.
    ///
    /// Args:
    ///     query_str: VelesQL MATCH query string
    ///     params: Query parameters (default: empty dict)
    ///     vector: Optional query vector for similarity scoring
    ///     threshold: Optional score bound for ``vector``: a row scoring below
    ///         it under a similarity metric (cosine, dot, jaccard), or above
    ///         it under a distance metric (euclidean, hamming), is dropped.
    ///         Omitted (the default), every scored row is kept.
    ///
    /// Returns:
    ///     List of dicts with keys: node_id, depth, path, bindings, score, projected
    ///
    /// Raises:
    ///     ValueError: If ``threshold`` is NaN or infinite, or given without
    ///         ``vector`` (no row is scored).
    ///
    /// Example:
    ///     >>> results = graph.match_query(
    ///     ...     "MATCH (a:Person)-[:KNOWS]->(b) RETURN a.name, b.name LIMIT 10"
    ///     ... )
    #[pyo3(signature = (query_str, params = None, vector = None, threshold = None))]
    fn match_query(
        &self,
        py: Python<'_>,
        query_str: &str,
        params: Option<HashMap<String, Py<PyAny>>>,
        vector: Option<Py<PyAny>>,
        threshold: Option<f32>,
    ) -> PyResult<Vec<Py<PyAny>>> {
        // Through the owning database (`run_match_on`); a read-gate scope is
        // refused, since a MATCH row carries no payload to narrow.
        let db = &self.db;
        let name = &self.name;
        run_velesql_match(py, name, query_str, params, vector, move |mc, p, qv| {
            run_match_on(db, name, &mc, &p, qv.as_deref(), threshold)
        })
    }

    /// Return query execution plan (EXPLAIN).
    ///
    /// Core plans it (``Database.explain``'s planner, `VELESQL_SPEC` EXPLAIN)
    /// on the statement as this graph reads it, so the dict is the one
    /// ``Database.explain`` returns for that statement: ``tree``,
    /// ``estimated_cost_ms``, ``filter_strategy``, ``index_used``,
    /// ``cache_hit``, ``plan_reuse_count``; a MATCH is planned with the
    /// graph's live statistics.
    ///
    /// Args:
    ///     query_str: VelesQL read statement.
    ///     params: Optional query parameters. A plan binds none: one the
    ///         statement names may be missing, one it does not name is
    ///         ignored.
    ///
    /// Raises:
    ///     ValueError: If the statement writes, reads another collection or
    ///         names one in its ``FROM``, is ``DESCRIBE`` / ``SHOW`` (nothing
    ///         to plan), or the read gate refuses it.
    #[pyo3(signature = (query_str, params = None))]
    fn explain(
        &self,
        py: Python<'_>,
        query_str: &str,
        params: Option<HashMap<String, Py<PyAny>>>,
    ) -> PyResult<Py<PyAny>> {
        // The plan is of a read of this graph, as `query` runs it (core's
        // `Database::scope_handle_read`); core plans it, gate and EXPLAIN
        // contract included, as for `Collection.explain`.
        let parsed = parse_read_only_velesql(query_str)?;
        let rust_params = convert_params(py, params)?;
        let plan = py.detach(move || {
            self.db
                .scope_handle_read(&self.name, &parsed)
                .and_then(|scoped| self.db.explain_query_with_params(&scoped, &rust_params))
                .map_err(core_err)
        })?;
        plan_to_dict(py, &plan)
    }

    /// Execute a query with instrumentation and return plan + actual stats (EXPLAIN ANALYZE).
    ///
    /// Unlike `explain()` (plan only), this method executes the query and
    /// measures actual execution statistics.
    ///
    /// Args:
    ///     query_str: VelesQL query string
    ///     params: Optional query parameters (vectors as lists/numpy arrays, scalars)
    ///
    /// Returns:
    ///     Dict with keys: plan, actual_stats, node_stats
    ///
    /// Raises:
    ///     ValueError: If the statement writes (DDL, DML, ``TRAIN``,
    ///         ``FLUSH``). A collection's query methods run reads only: a
    ///         write names its own target, so it goes through
    ///         ``Database.execute_query``.
    #[pyo3(signature = (query_str, params=None))]
    fn explain_analyze(
        &self,
        py: Python<'_>,
        query_str: &str,
        params: Option<HashMap<String, Py<PyAny>>>,
    ) -> PyResult<Py<PyAny>> {
        let parsed = parse_read_only_velesql(query_str)?;
        let rust_params = convert_params(py, params)?;
        // EXPLAIN ANALYZE *executes* the query — route through the gated
        // `Database` facade twin (deny fails closed, and a scope is refused:
        // the plan step's calibrated statistics cannot be row-narrowed,
        // VELES-009), mirroring `Collection.explain_analyze`.
        let output = py.detach(move || {
            self.db
                .scope_handle_read(&self.name, &parsed)
                .and_then(|scoped| self.db.explain_analyze_query(&scoped, &rust_params))
                .map_err(core_err)
        })?;
        build_explain_analyze_dict(py, &output)
    }

    /// Execute a VelesQL query returning only IDs and scores (no payload).
    ///
    /// Args:
    ///     velesql: VelesQL query string
    ///     params: Optional dict of query parameters
    ///
    /// Returns:
    ///     List of dicts with 'id' and 'score' fields
    ///
    /// Raises:
    ///     ValueError: If the statement writes (DDL, DML, ``TRAIN``,
    ///         ``FLUSH``). A collection's query methods run reads only: a
    ///         write names its own target, so it goes through
    ///         ``Database.execute_query``.
    #[pyo3(signature = (velesql, params = None))]
    fn query_ids(
        &self,
        py: Python<'_>,
        velesql: &str,
        params: Option<HashMap<String, Py<PyAny>>>,
    ) -> PyResult<Vec<Py<PyAny>>> {
        // Gated facade routing, same rationale as `query()`; a scope filter is
        // AND-composed into the AST in core, so projected ids are pre-narrowed.
        run_velesql_select_ids(py, velesql, params, |q, p| {
            refuse_aggregation_ids(q)?;
            self.db
                .execute_handle_read(&self.name, q, p)
                .map(velesdb_core::HandleRead::into_rows)
        })
    }
}
