//! `EXPLAIN` support for the WASM executor (S4-13).
//!
//! # Delegation to the core plan emitter (audit 61b5e8 follow-up R6)
//!
//! Since P1.4 the core `velesql::explain` module compiles without the
//! `persistence` feature, so SELECT/MATCH plans delegate to the single source
//! of truth used by the REST `/query/explain` endpoint —
//! [`QueryPlan::to_plan_steps()`] / `PlanStep::rest_operation()` — instead of
//! re-implementing the step walk from the raw AST. The step rows keep the REST
//! `ExplainStep` wire keys (`step`, `operation`, `description`,
//! `estimated_rows`, `estimation_method`).
//!
//! `EXPLAIN` answers as the read it explains would: the statement has passed
//! that read's gate (`velesql_exec::execute`, core's walk), and a collection
//! the read names that does not exist — a `FROM` or a JOIN's, a MATCH's
//! `_collection` or `@collection`, a `SELECT EDGES` collection — is core's
//! `CollectionNotFound`, as in core's `Database::explain_query`
//! ([`check_read`]).
//!
//! What `EXPLAIN` plans is core's contract
//! ([`velesdb_core::velesql::ensure_plannable`]): a read — a SELECT, each
//! compound operand planned by core, a MATCH, a SELECT EDGES; the grammar
//! admits nothing else after `EXPLAIN`.
//!
//! Only concerns with no core plan node stay local:
//! - the leading scan step's **`estimated_rows`** — the WASM store knows its
//!   real row count, where the core plan without collection stats carries none;
//! - the **NEAR description** — WASM searches brute-force, not via an HNSW
//!   index, so the core wording would overstate the execution.

use velesdb_core::velesql::{DmlStatement, PlanStep, Query, QueryPlan};

use crate::database::DatabaseInner;
use crate::exec_error::ExecError;
use crate::velesql_result::QueryResultRow;
use crate::velesql_value::Params;

/// Builds an EXPLAIN plan as a sequence of synthetic rows (one per step).
///
/// # Errors
///
/// What the explained read answers before it reads a row ([`check_read`]).
pub(crate) fn explain(
    db: &DatabaseInner,
    query: &Query,
    params: &Params,
) -> Result<Vec<QueryResultRow>, ExecError> {
    step_rows(db, query, params)?
        .into_iter()
        .enumerate()
        .map(|(i, row)| QueryResultRow::synthetic(row.to_json(i + 1)))
        .collect()
}

/// One EXPLAIN row, mirroring the REST `ExplainStep` wire shape.
struct StepRow {
    /// Core `rest_operation()` taxonomy string (e.g. `FullScan`, `Filter`).
    operation: String,
    description: String,
    estimated_rows: Option<u64>,
    estimation_method: Option<String>,
}

impl StepRow {
    /// Serializes the row with the REST `ExplainStep` keys, omitting the
    /// optional estimate fields when absent (matching core's `skip_if_none`).
    fn to_json(&self, step: usize) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("step".to_string(), serde_json::json!(step));
        map.insert("operation".to_string(), serde_json::json!(self.operation));
        map.insert(
            "description".to_string(),
            serde_json::json!(self.description),
        );
        if let Some(rows) = self.estimated_rows {
            map.insert("estimated_rows".to_string(), serde_json::json!(rows));
        }
        if let Some(method) = &self.estimation_method {
            map.insert("estimation_method".to_string(), serde_json::json!(method));
        }
        serde_json::Value::Object(map)
    }

    /// Maps a core plan step onto the wire row, rewording the NEAR description
    /// (WASM has no HNSW index — the scan is brute-force).
    fn from_core(step: &PlanStep) -> Self {
        let operation = step.rest_operation();
        let description = if operation == "VectorSearch" {
            "ANN search using NEAR clause (brute-force in WASM)".to_string()
        } else {
            step.description.clone()
        };
        Self {
            operation,
            description,
            estimated_rows: step.estimated_rows,
            estimation_method: step.estimation_method.clone(),
        }
    }
}

fn step_rows(
    db: &DatabaseInner,
    query: &Query,
    params: &Params,
) -> Result<Vec<StepRow>, ExecError> {
    // Core's contract: a read is planned, nothing else (`ensure_plannable`).
    velesdb_core::velesql::ensure_plannable(query)?;
    check_read(db, query, params)?;
    let plan = QueryPlan::from_query(query);
    let mut rows: Vec<StepRow> = plan
        .to_plan_steps()
        .iter()
        .map(StepRow::from_core)
        .collect();
    // A MATCH and SELECT EDGES read a graph, not a collection's rows: no
    // collection scan to count.
    if query.match_clause.is_none() && !query.is_select_edges_query() {
        enrich_leading_scan(&mut rows, db, &query.select.from)?;
    }
    Ok(rows)
}

/// What the read `query` states answers before it reads a row: core's
/// `CollectionNotFound` (`VELES-002`) for a collection it names that does
/// not exist — resolved as the read resolves it, a MATCH's by
/// [`crate::velesql_match::resolve_match_reads`]. The read gate has been
/// asked about every one of them first (`velesql_exec::execute`), so a
/// refused caller learns nothing about which collections exist.
fn check_read(db: &DatabaseInner, query: &Query, params: &Params) -> Result<(), ExecError> {
    if query.is_match_query() {
        return crate::velesql_match::resolve_match_reads(db, query, params);
    }
    if let Some(DmlStatement::SelectEdges(edges)) = &query.dml {
        return Ok(db.existing_graph_store(&edges.collection).map(drop)?);
    }
    for select in crate::velesql_setops::selects(query) {
        db.get_shared_store(&select.from)?;
        for join in &select.joins {
            db.get_shared_store(&join.table)?;
        }
    }
    Ok(())
}

/// Injects the WASM store's real row count into the leading scan step. The
/// core plan (built without collection stats) carries no scan estimate.
fn enrich_leading_scan(
    rows: &mut [StepRow],
    db: &DatabaseInner,
    collection: &str,
) -> Result<(), ExecError> {
    if let Some(scan) = rows
        .first_mut()
        .filter(|r| matches!(r.operation.as_str(), "FullScan" | "VectorSearch"))
    {
        if scan.estimated_rows.is_none() {
            let row_count = db.get_shared_store(collection)?.borrow().ids.len();
            scan.estimated_rows = Some(row_count as u64);
            scan.estimation_method = Some("row count".to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "velesql_explain_tests.rs"]
mod tests;
