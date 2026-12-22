//! The one admission of a VelesQL statement: whether this executor runs it,
//! decided before anything runs, for a run and for its `EXPLAIN` alike.
//!
//! Every shape the executor does not run is refused here and nowhere deeper:
//! an executor that refused one itself would refuse a run whose `EXPLAIN`
//! had planned, or only once a row reached the check. What an executor still
//! refuses reads a value the shape does not hold: a parameter, a stored
//! vector, a row.

use velesdb_core::velesql::{
    check_dml_where, validate_vector_predicates, Condition, DmlStatement, EdgeQuery, MatchClause,
    OrderByExpr, Query, QueryValidator, ReadAccess, SelectOrderBy, SelectStatement,
    SparseVectorSearch,
};

use crate::database::DatabaseInner;
use crate::exec_error::ExecError;
use crate::velesql_aggregate::needs_aggregation_pipeline;
use crate::velesql_value::Params;

/// Whether the executor runs `query` — asked by `executeQuery` and
/// `executeMatch` of every statement, the read an `EXPLAIN` carries with it
/// (each step below reads it through the `EXPLAIN`):
///
/// 1. core's semantic validation ([`QueryValidator`]);
/// 2. the features this engine does not have ([`refuse_unavailable`]);
/// 3. the read gate, asked about every read the statement makes — the rows an
///    `UPDATE` or a `DELETE` selects and the edge a `DELETE EDGE` removes
///    with them — before any collection is looked up (audit F-5.4, #1392):
///    the executors read past it, and a refused write writes nothing;
/// 4. core's rule for a read naming a collection that does not exist
///    ([`Query::ensure_reads_exist`], `VELES-002`), after the gate, so a
///    refused caller learns nothing about which collections exist;
/// 5. the statement's shape ([`refuse_shape`]).
///
/// # Errors
///
/// The first refusal, in that order.
pub(crate) fn admit(db: &DatabaseInner, query: &Query, params: &Params) -> Result<(), ExecError> {
    QueryValidator::validate(query).map_err(velesdb_core::Error::from)?;
    let statement = query.explained().unwrap_or(query);
    refuse_unavailable(statement)?;
    db.check_statement_access(query, params)?;
    query.ensure_reads_exist(params, |read| {
        db.contains(read.collection)
            || (read.access == ReadAccess::GraphTraversal
                && db.get_graph_store(read.collection).is_some())
    })?;
    refuse_shape(db, statement)
}

/// Refuses what this engine has nothing to run with: `TRAIN`, and
/// `WITH (timeout_ms = N)`, on the statement or on an operand of its
/// compound — a statement runs to completion on the calling thread and this
/// executor keeps no clock, so the option would be accepted and bound
/// nothing. The recall hints (`mode`, `quality`, `ef_search`, `rerank`) are
/// accepted, their values checked as core checks them: every search here is
/// exact, which meets any of them.
fn refuse_unavailable(statement: &Query) -> Result<(), ExecError> {
    if statement.is_train() {
        return Err(ExecError::refused(
            "TRAIN QUANTIZER requires the persistence feature; not available in WASM",
        ));
    }
    let named = selects(statement)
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

/// The statement's SELECT, then each later operand of its compound.
fn selects(statement: &Query) -> impl Iterator<Item = &SelectStatement> {
    let operands = statement.compound.iter().flat_map(|c| &c.operations);
    std::iter::once(&statement.select).chain(operands.map(|(_, select)| select))
}

/// Refuses a statement whose shape this executor does not run.
fn refuse_shape(db: &DatabaseInner, statement: &Query) -> Result<(), ExecError> {
    if statement.has_subquery() {
        return Err(ExecError::refused(
            "scalar subqueries are not supported by the WASM executor: run the subquery \
             first and pass its value as a parameter",
        ));
    }
    if let Some(clause) = &statement.match_clause {
        return refuse_match_shape(clause);
    }
    if let Some(dml) = &statement.dml {
        return refuse_dml_shape(dml);
    }
    if statement.is_select_query() {
        return refuse_select_shape(db, statement);
    }
    Ok(())
}

/// Refuses several comma-separated patterns, which a walk of the first alone
/// would answer wrongly, a variable-length relationship, and a WHERE leaf
/// the walk cannot evaluate. Its ORDER BY is core's to refuse (`V015`).
fn refuse_match_shape(clause: &MatchClause) -> Result<(), ExecError> {
    if clause.patterns.len() > 1 {
        return Err(ExecError::refused(format!(
            "Multi-pattern MATCH is not yet supported in WASM ({} patterns in this query). \
             Use a single pattern or use core (persistence-enabled) for multi-pattern MATCH.",
            clause.patterns.len()
        )));
    }
    let mut relationships = clause.patterns.iter().flat_map(|p| &p.relationships);
    if relationships.any(|rel| rel.range.is_some()) {
        return Err(ExecError::refused(
            "Variable-length relationships (e.g. [*1..3]) are not yet supported in WASM. \
             Spell the hops out, or use core (persistence-enabled).",
        ));
    }
    refuse_where(clause.where_clause.as_ref(), VectorLeaves::Scored)
}

/// Refuses the WHERE of an `UPDATE` or a `DELETE` by core's rule
/// ([`check_dml_where`], `VELES-010`), then by this executor's scope; and
/// that of a `SELECT EDGES` by core's [`EdgeQuery`].
fn refuse_dml_shape(dml: &DmlStatement) -> Result<(), ExecError> {
    let (statement, condition) = match dml {
        DmlStatement::Update(update) => ("UPDATE", update.where_clause.as_ref()),
        DmlStatement::Delete(delete) => ("DELETE", Some(&delete.where_clause)),
        DmlStatement::SelectEdges(edges) => {
            EdgeQuery::from_where(edges.where_clause.as_ref())?;
            return Ok(());
        }
        _ => return Ok(()),
    };
    check_dml_where(statement, condition)?;
    refuse_where(condition, VectorLeaves::Refused)
}

/// Refuses a SELECT, alone or as an operand of a compound.
fn refuse_select_shape(db: &DatabaseInner, query: &Query) -> Result<(), ExecError> {
    if !query.let_bindings.is_empty() {
        return Err(ExecError::refused("LET bindings are not supported in WASM"));
    }
    if query.compound.is_some()
        && selects(query).any(|s| !s.joins.is_empty() || needs_aggregation_pipeline(s))
    {
        return Err(ExecError::refused(
            "a JOIN or an aggregation in a UNION / INTERSECT / EXCEPT operand is not \
             supported in WASM",
        ));
    }
    selects(query).try_for_each(|stmt| {
        if stmt.joins.is_empty() {
            refuse_scan(db, stmt)?;
        } else {
            refuse_join(stmt)?;
        }
        refuse_order_by(stmt)
    })
}

/// Refuses a JOIN with no single equality to match on, and any leaf of its
/// WHERE that is no row filter: the joined rows are no collection's points.
fn refuse_join(stmt: &SelectStatement) -> Result<(), ExecError> {
    for join in &stmt.joins {
        crate::velesql_join::join_keys(join)?;
    }
    refuse_where(stmt.where_clause.as_ref(), VectorLeaves::Refused)
}

/// Refuses a single-table SELECT the scans do not run: a combination of
/// vector predicates core refuses ([`validate_vector_predicates`]), a sparse
/// search without its index, a fusion with a text search, and a WHERE leaf
/// no scan evaluates.
fn refuse_scan(db: &DatabaseInner, stmt: &SelectStatement) -> Result<(), ExecError> {
    let condition = stmt.where_clause.as_ref();
    if let Some(condition) = condition {
        validate_vector_predicates(condition)?;
    }
    match crate::velesql_sparse::find_sparse_search(condition) {
        Some(sparse) => refuse_unindexed(db, stmt, sparse)?,
        None => refuse_fusion_beside_a_near(stmt)?,
    }
    refuse_where(condition, VectorLeaves::Scored)
}

/// Refuses a `SPARSE_NEAR` naming an index the store does not have; an
/// aggregation reads every kept point, not the index.
fn refuse_unindexed(
    db: &DatabaseInner,
    stmt: &SelectStatement,
    sparse: &SparseVectorSearch,
) -> Result<(), ExecError> {
    if stmt.is_aggregation_query() {
        return Ok(());
    }
    let store = db.get_shared_store(&stmt.from)?;
    let borrowed = store.borrow();
    crate::velesql_sparse::sparse_index(&borrowed, sparse).map(|_| ())
}

/// Refuses the one `USING FUSION` that core's validator lets through to a
/// single `NEAR`: the one whose second branch is a text `MATCH`. A lone
/// `NEAR` is refused before (V012), a second `NEAR` too (V023), and a
/// `SPARSE_NEAR` runs its own fusion (`velesql_sparse`). This engine has no
/// text search to fuse with.
fn refuse_fusion_beside_a_near(stmt: &SelectStatement) -> Result<(), ExecError> {
    let near = crate::velesql_select::find_vector_search(stmt.where_clause.as_ref());
    if near.is_none() || stmt.fusion_clause.is_none() {
        return Ok(());
    }
    Err(ExecError::refused(
        "USING FUSION over a vector NEAR and a text MATCH is not available in the browser \
         engine: it runs no BM25 text search to fuse with. Remove the MATCH and the USING \
         FUSION clause, or fuse a NEAR with a SPARSE_NEAR",
    ))
}

/// Refuses an ORDER BY key the rows cannot be sorted by: an aggregate over
/// rows that are no groups, and `similarity(field, $v)` over groups, which
/// hold no vector. The other GROUP BYs' keys are core's to refuse (`V016`),
/// and one aggregate row has no order.
fn refuse_order_by(stmt: &SelectStatement) -> Result<(), ExecError> {
    let keys = stmt.order_by.as_deref().unwrap_or_default();
    if !needs_aggregation_pipeline(stmt) {
        return keys.iter().try_for_each(refuse_row_key);
    }
    let by_vector = |key: &SelectOrderBy| matches!(key.expr, OrderByExpr::Similarity(_));
    if stmt.is_vector_group_by() && keys.iter().any(by_vector) {
        return Err(ExecError::refused(
            "ORDER BY similarity(field, $vec) needs the rows of a collection: it is not \
             supported over grouped rows. Use ORDER BY similarity() (the search score) \
             or a column.",
        ));
    }
    Ok(())
}

/// Refuses a key that orders no ungrouped row.
fn refuse_row_key(key: &SelectOrderBy) -> Result<(), ExecError> {
    match &key.expr {
        OrderByExpr::Field(_)
        | OrderByExpr::SimilarityBare
        | OrderByExpr::Similarity(_)
        | OrderByExpr::Arithmetic(_) => Ok(()),
        // Core sorts such a key as a tie; WASM refuses it rather than
        // silently ignore it. No core rule to raise.
        OrderByExpr::Aggregate(_) => Err(ExecError::refused(
            "ORDER BY aggregate is only valid in an aggregation (GROUP BY) query",
        )),
        // `OrderByExpr` is non_exhaustive: any future variant is unproven
        // on the WASM surface, so reject rather than silently no-op.
        _ => Err(ExecError::refused(
            "ORDER BY expression is not supported in WASM",
        )),
    }
}

/// What a WHERE's vector leaves are to the statement holding it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VectorLeaves {
    /// The search it runs, or a score it computes per row.
    Scored,
    /// Nothing it can evaluate.
    Refused,
}

/// Refuses, by name, the first leaf of a WHERE that is neither a row filter
/// this executor evaluates nor, per `vectors`, a vector leaf it scores.
fn refuse_where(condition: Option<&Condition>, vectors: VectorLeaves) -> Result<(), ExecError> {
    let Some(condition) = condition else {
        return Ok(());
    };
    match condition {
        Condition::Comparison(_)
        | Condition::In(_)
        | Condition::Between(_)
        | Condition::Like(_)
        | Condition::IsNull(_) => Ok(()),
        Condition::And(l, r) | Condition::Or(l, r) => {
            refuse_where(Some(l), vectors)?;
            refuse_where(Some(r), vectors)
        }
        Condition::Not(inner) | Condition::Group(inner) => refuse_where(Some(inner), vectors),
        Condition::VectorSearch(_)
        | Condition::VectorFusedSearch(_)
        | Condition::SparseVectorSearch(_)
        | Condition::Similarity(_)
            if vectors == VectorLeaves::Scored =>
        {
            Ok(())
        }
        other => Err(out_of_scope(other)),
    }
}

/// The refusal of a leaf no row filter evaluates, naming what it is.
fn out_of_scope(condition: &Condition) -> ExecError {
    ExecError::refused(match condition {
        Condition::VectorSearch(_)
        | Condition::VectorFusedSearch(_)
        | Condition::SparseVectorSearch(_) => {
            "Vector NEAR clauses over joined rows are not supported in WASM"
        }
        Condition::Similarity(_) => {
            "similarity() threshold filters over joined rows are not supported in WASM"
        }
        Condition::GraphMatch(_) => "Graph MATCH predicates are not supported in WASM",
        Condition::Match(_) => "MATCH (BM25) conditions are not supported in WASM",
        Condition::Contains(_) | Condition::ContainsText(_) => {
            "CONTAINS / CONTAINS_TEXT conditions are not supported in WASM"
        }
        Condition::GeoDistance(_) | Condition::GeoBbox(_) => {
            "Geospatial conditions are not supported in WASM"
        }
        // Defensive catch-all: `Condition` is `#[non_exhaustive]`; any new
        // variant added upstream is rejected until explicitly mapped here.
        _ => {
            return ExecError::refused(format!(
                "Unsupported condition variant in WASM WHERE clause: {condition:?}"
            ))
        }
    })
}

#[cfg(test)]
#[path = "velesql_admission_tests.rs"]
mod tests;
