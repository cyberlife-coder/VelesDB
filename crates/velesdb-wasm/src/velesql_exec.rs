//! Top-level VelesQL executor for WASM (S4-13).
//!
//! Parses a VelesQL statement, resolves its JSON parameters, and dispatches
//! to the correct sub-module (DDL, DML, SELECT, introspection, admin, graph).
//! Returns a unified [`QueryResult`] whose shape mirrors the mobile surface
//! so JavaScript and Swift/Kotlin clients see a single, consistent API.
//!
//! # Supported statement matrix (updated for pre-seed demo parity)
//!
//! | Statement                                   | Supported        |
//! |---------------------------------------------|:----------------:|
//! | `SELECT * FROM coll [WHERE …] [LIMIT]`      | full             |
//! | `SELECT … WHERE vector NEAR $v LIMIT k`     | full             |
//! | `SELECT DISTINCT col FROM coll`             | full             |
//! | `SELECT COUNT/SUM/AVG/MIN/MAX`              | full             |
//! | `GROUP BY ... HAVING ...`                   | full             |
//! | `ORDER BY ... ASC/DESC` (any column, multi) | full             |
//! | `UNION [ALL] / INTERSECT / EXCEPT`          | full             |
//! | `JOIN` (INNER, LEFT) + `ON ...=...`         | full             |
//! | `WHERE similarity(v, $q) > t`               | full             |
//! | `FUSION` over `NEAR_FUSED` (rrf/max/avg)    | full             |
//! | `FUSION` weighted / rsf over `NEAR_FUSED`   | **rejected** (V012, core's validator) |
//! | `FUSION` over a single `NEAR`               | **rejected** (V012: nothing to fuse) |
//! | `INSERT / UPSERT INTO coll (…) VALUES`      | full             |
//! | `UPDATE coll SET … WHERE …`                 | full             |
//! | `DELETE FROM coll WHERE …`                  | full             |
//! | `CREATE COLLECTION / DROP / TRUNCATE`       | full             |
//! | `CREATE INDEX / DROP INDEX`                 | **accepted no-op** (brute-force; explains expected behaviour) |
//! | `ANALYZE coll`                              | synthetic stats (row count, dimension); a gated read |
//! | `EXPLAIN <query>`                           | full (synth plan) |
//! | `SHOW COLLECTIONS`                          | full             |
//! | `DESCRIBE COLLECTION <name>`                | full             |
//! | `FLUSH [FULL] [coll]`                       | full (no-op)     |
//! | `INSERT / DELETE / SELECT EDGES`            | full (in-memory graph) |
//! | `INSERT NODE`                               | full             |
//! | `MATCH (a:L)-[:R]->(b:L2)` 1- & 2-hop       | full             |
//! | `TRAIN QUANTIZER`                           | rejected (requires persistence feature) |
//! | multi-hop MATCH beyond 2 hops               | rejected with clear message              |
//!
//! Rejected statements surface a descriptive error mentioning the unsupported
//! feature so JavaScript callers can react without parsing the SQL themselves.
//!
//! Semantic validation is core's: every statement goes through the same
//! [`QueryValidator`] that `Database::execute_query` runs, so a query core
//! refuses is refused here too rather than answered with a result core never
//! produces (`rejected_cases` in `conformance/velesql_executor_cases.json`).

use velesdb_core::velesql::{DmlStatement, Parser, Query, QueryValidator, ReadAccess};

use crate::database::DatabaseInner;
use crate::exec_error::ExecError;
use crate::observer::WasmQueryOperationKind;
use crate::velesql_result::{classify_query, QueryResult, QueryResultRow};
use crate::velesql_value::{parse_params, Params};
use crate::{
    velesql_admin, velesql_ddl, velesql_delete, velesql_graph, velesql_insert,
    velesql_introspection, velesql_select, velesql_setops, velesql_update,
};

/// Executes a VelesQL query against the database.
///
/// Returns a [`QueryResult`] on success. An error core defines stays core's
/// ([`ExecError::Core`]), so the FFI boundary reads its code from the
/// variant; the executor's own refusals are messages.
pub(crate) fn execute(
    db: &mut DatabaseInner,
    sql: &str,
    params_json: Option<&str>,
) -> Result<QueryResult, ExecError> {
    let parsed = Parser::parse(sql).map_err(velesdb_core::Error::from)?;
    let params = parse_params(params_json)?;
    admit(db, &parsed, &params)?;

    let kind = classify_query(&parsed);
    match dispatch(db, &parsed, &params)? {
        DispatchOutcome::Rows(rows) => Ok(QueryResult::from_parts(kind, rows)),
        // Finding F13: DML paths carry a count without placeholder rows,
        // saving O(n) allocations per mutation.
        DispatchOutcome::Mutation(count) => Ok(QueryResult::from_mutation(kind, count)),
        DispatchOutcome::Withheld => Ok(QueryResult::withheld(kind)),
    }
}

/// Outcome of dispatching a parsed query to its sub-module.
///
/// `Rows` is returned for row-producing statements (SELECT, SHOW,
/// DESCRIBE, MATCH, SELECT EDGES, DDL-noop rows, ANALYZE synthetic rows).
/// `Mutation` is returned for row-affecting statements so the executor
/// can build a placeholder-free [`QueryResult`] (Finding F13).
enum DispatchOutcome {
    Rows(Vec<QueryResultRow>),
    Mutation(u32),
    /// A `DELETE` a caller the read gate denies ran: core's `DELETE`
    /// returns no row, so its count is withheld.
    Withheld,
}

/// Dispatches the parsed query to the appropriate sub-module.
fn dispatch(
    db: &mut DatabaseInner,
    query: &Query,
    params: &Params,
) -> Result<DispatchOutcome, ExecError> {
    if query.is_match_query() {
        return velesql_graph::execute_match(db, query, params).map(DispatchOutcome::Rows);
    }
    if let Some(dml) = &query.dml {
        return dispatch_dml(db, dml, params);
    }
    if let Some(ddl) = &query.ddl {
        return velesql_ddl::execute(db, ddl).map(DispatchOutcome::Rows);
    }
    if let Some(intro) = &query.introspection {
        return velesql_introspection::execute(db, intro).map(DispatchOutcome::Rows);
    }
    if let Some(admin) = &query.admin {
        velesql_admin::execute(db, admin)?;
        return Ok(DispatchOutcome::Rows(Vec::new()));
    }
    if query.compound.is_some() {
        return velesql_setops::execute(db, query, params).map(DispatchOutcome::Rows);
    }
    // Default path: a SELECT (no explicit DML/DDL/introspection/admin).
    velesql_select::execute(db, query, params).map(DispatchOutcome::Rows)
}

/// Dispatches DML statements (INSERT / UPDATE / DELETE / graph mutations).
///
/// All variants except `SelectEdges` yield a mutation count ([`mutate`]);
/// `SelectEdges` is a row-producing DML statement and propagates its rows
/// unchanged.
fn dispatch_dml(
    db: &mut DatabaseInner,
    dml: &DmlStatement,
    params: &Params,
) -> Result<DispatchOutcome, ExecError> {
    if let DmlStatement::SelectEdges(s) = dml {
        return velesql_graph::select_edges(db, s, params).map(DispatchOutcome::Rows);
    }
    // The rows a DELETE removed are a read of its target: the read gate,
    // asked before the write, decides whether their count is returned
    // (core's `DELETE` returns no row then).
    let counted = match dml {
        DmlStatement::Delete(s) => db
            .check_query_access(&s.table, WasmQueryOperationKind::Select)
            .is_ok(),
        _ => true,
    };
    let count = mutate(db, dml, params)?;
    Ok(if counted {
        DispatchOutcome::Mutation(count)
    } else {
        DispatchOutcome::Withheld
    })
}

/// Runs a mutating DML statement; returns how many points, nodes or edges
/// it wrote or removed.
fn mutate(db: &mut DatabaseInner, dml: &DmlStatement, params: &Params) -> Result<u32, ExecError> {
    match dml {
        DmlStatement::Insert(s) | DmlStatement::Upsert(s) => velesql_insert::execute(db, s, params),
        DmlStatement::Update(s) => velesql_update::execute(db, s, params),
        DmlStatement::Delete(s) => velesql_delete::execute(db, s, params),
        DmlStatement::InsertEdge(s) => velesql_graph::insert_edge(db, s, params).map(|()| 1),
        DmlStatement::DeleteEdge(s) => velesql_graph::delete_edge(db, s),
        DmlStatement::InsertNode(s) => velesql_graph::insert_node(db, s).map(|()| 1),
        _ => Err(ExecError::refused(format!(
            "Unsupported DML variant in WASM: {dml:?}"
        ))),
    }
}

/// Whether the executor runs `query`, decided before anything runs — the one
/// admission every statement passes, the read an `EXPLAIN` carries with it
/// (each step below reads it through the `EXPLAIN`), so `EXPLAIN` plans
/// nothing the executor would refuse to run:
///
/// 1. core's semantic validation ([`QueryValidator`]);
/// 2. the features this executor does not run ([`reject_unsupported_top_level`]);
/// 3. the read gate, asked about every read the statement makes before any
///    collection is looked up (audit F-5.4, #1392): the executors below read
///    past it;
/// 4. core's rule for a read naming a collection that does not exist
///    ([`Query::ensure_reads_exist`], `VELES-002`), after the gate, so a
///    refused caller learns nothing about which collections exist;
/// 5. a scalar subquery, which this executor does not resolve.
///
/// # Errors
///
/// The first refusal, in that order.
fn admit(db: &DatabaseInner, query: &Query, params: &Params) -> Result<(), ExecError> {
    QueryValidator::validate(query).map_err(velesdb_core::Error::from)?;
    reject_unsupported_top_level(query)?;
    db.check_statement_access(query, params)?;
    query.ensure_reads_exist(params, |read| {
        db.contains(read.collection)
            || (read.access == ReadAccess::GraphTraversal
                && db.get_graph_store(read.collection).is_some())
    })?;
    if query.has_subquery() {
        return Err(ExecError::refused(
            "scalar subqueries are not supported by the WASM executor: run the subquery \
             first and pass its value as a parameter",
        ));
    }
    Ok(())
}

/// Rejects top-level features that the executor cannot handle yet.
fn reject_unsupported_top_level(query: &Query) -> Result<(), ExecError> {
    // An EXPLAIN shows no plan for a statement this executor refuses to run.
    if let Some(explained) = query.explained() {
        reject_unsupported_top_level(explained)?;
    }
    if query.is_train() {
        return Err(ExecError::refused(
            "TRAIN QUANTIZER requires the persistence feature; not available in WASM",
        ));
    }
    reject_time_budget(query)
}

/// Refuses `WITH (timeout_ms = N)`, on the statement or on an operand of
/// its compound: a statement runs to completion on the calling thread and
/// this executor keeps no clock, so the option would be accepted and bound
/// nothing. The recall hints (`mode`, `quality`, `ef_search`, `rerank`) are
/// accepted, their values checked as core checks them: every search here is
/// exact, which meets any of them.
fn reject_time_budget(query: &Query) -> Result<(), ExecError> {
    let operands = query.compound.iter().flat_map(|c| &c.operations);
    let named = std::iter::once(&query.select)
        .chain(operands.map(|(_, select)| select))
        .filter_map(|select| select.with_clause.as_ref())
        .any(|with| with.get("timeout_ms").is_some());
    if named {
        return Err(ExecError::refused(
            "WITH (timeout_ms = ...) is not available in the browser engine: a statement \
             runs to completion on the calling thread, with no time budget. Remove the option",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "velesql_exec_unit_tests.rs"]
mod tests;
