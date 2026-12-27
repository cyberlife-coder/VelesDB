//! Whether a statement runs at all: every refusal that depends on the
//! statement ALONE, decided once, before anything is read.
//!
//! The run and the plan ask it — core's `Database` and collections, and the
//! WASM executor, for `executeQuery` and its `EXPLAIN` alike — so `EXPLAIN`
//! refuses exactly the statements the run refuses for their shape, with the
//! same words. What a run still refuses reads what the statement does not
//! hold: a parameter (`VELES-038`), a stored vector's dimension
//! (`VELES-004`), an index the collection has not, the rows a scalar
//! subquery returns, a guard rail.
//!
//! The rules themselves stay with their owners — [`QueryValidator`]'s
//! `V0xx`, `validate_vector_predicates`, [`JoinKeys::of`],
//! [`EdgeQuery::from_where`], [`check_dml_where`] — and this module asks each
//! of them about every SELECT the statement holds: its own, each operand of
//! its compound, each scalar subquery, at any depth.

use super::condition_tree::any_subtree;
use super::grouping::select_aggregations;
use super::join_where::{
    check_joined_vectors, check_side_names, check_sorted_vectors, resolve_join_text_matches,
    JoinWhere,
};
use super::similarity_route::needs_exact_similarity_scan;
use super::text_match::{check_similarity_node, match_statement_id};
use super::{
    check_dml_where, resolve_names, validate_vector_predicates, Condition, DmlStatement, EdgeQuery,
    JoinKeys, MatchClause, Query, QueryValidator, ReadSite, SelectColumns, SelectStatement,
    Subquery,
};
use crate::error::{Error, Result};

/// Maximum scalar-subquery nesting depth. Guards against runaway recursion on
/// deeply (or pathologically) nested subqueries.
const MAX_SUBQUERY_DEPTH: u32 = 8;

/// Refuses a statement no execution runs, whatever its parameters and
/// whatever the collections it names hold (module docs). The read an
/// `EXPLAIN` carries is refused as the read itself.
///
/// ```
/// use velesdb_core::velesql::{ensure_runnable, Parser};
///
/// let refused = |sql| ensure_runnable(&Parser::parse(sql).expect("parses")).is_err();
/// assert!(!refused("SELECT cat, COUNT(*) FROM docs GROUP BY cat"));
/// // A JOIN matches on one equality.
/// assert!(refused("SELECT * FROM docs JOIN other USING (id, x)"));
/// assert!(refused("EXPLAIN SELECT * FROM docs JOIN other USING (id, x)"));
/// // A scalar subquery selects one column.
/// assert!(refused("SELECT * FROM docs WHERE x = (SELECT * FROM other)"));
/// ```
///
/// # Errors
///
/// [`Error::Query`] (`VELES-010`): [`QueryValidator`]'s refusal, else the
/// first rule the statement breaks, its scalar subqueries before itself.
pub fn ensure_runnable(query: &Query) -> Result<()> {
    check_runnable(&resolve_names(query))
}

/// `query` as it runs, its names resolved ([`resolve_names`]), once nothing
/// it alone decides refuses it: what a `Database` entry point runs.
///
/// # Errors
///
/// [`ensure_runnable`]'s.
#[cfg(feature = "persistence")]
pub(crate) fn runnable(query: &Query) -> Result<std::borrow::Cow<'_, Query>> {
    let resolved = resolve_names(query);
    check_runnable(&resolved)?;
    Ok(resolved)
}

/// [`ensure_runnable`] for a statement whose names are resolved.
///
/// # Errors
///
/// [`ensure_runnable`]'s.
pub(crate) fn check_runnable(resolved: &Query) -> Result<()> {
    if !holds_one_statement(resolved) {
        return refuse("a query holds one statement, and this one holds two");
    }
    if let Some(explained) = resolved.explained() {
        return ensure_runnable(explained);
    }
    QueryValidator::validate_resolved(resolved)?;
    check_statement(resolved, 0)
}

/// Whether `query` is one statement, as every parsed one is. Built by hand it
/// may hold two: it is checked as one of them, and the other would run
/// unchecked. A SELECT is one by its FROM; beside a MATCH that is where a
/// handle names the collection to match in, and no entry point runs it
/// ([`ensure_aggregated`]).
fn holds_one_statement(query: &Query) -> bool {
    let others = [
        query.match_clause.is_some(),
        query.dml.is_some(),
        query.train.is_some(),
        query.ddl.is_some(),
        query.introspection.is_some(),
        query.admin.is_some(),
    ];
    match others.into_iter().filter(|held| *held).count() {
        0 => true,
        1 => query.is_match_query() || query.select.from.is_empty(),
        _ => false,
    }
}

/// Refuses, for the aggregate engine, a statement that is no SELECT.
///
/// # Errors
///
/// [`Error::Query`] saying where it runs.
#[cfg(feature = "persistence")]
pub(crate) fn ensure_aggregated(query: &Query) -> Result<()> {
    if query.is_select_query() {
        return Ok(());
    }
    refuse(
        "execute_aggregate aggregates a SELECT, and this statement is none: run it through \
         Database::execute_statement",
    )
}

/// [`ensure_runnable`] for a bare `MATCH` clause, which the entry points
/// that take one rather than a statement run.
///
/// # Errors
///
/// [`QueryValidator::validate_match_clause`]'s refusal, then that of a text
/// `MATCH` or a `similarity()` naming no node that holds what it reads
/// ([`match_statement_id`], [`check_similarity_node`]).
#[cfg(feature = "persistence")]
pub(crate) fn ensure_match_runnable(clause: &MatchClause) -> Result<()> {
    QueryValidator::validate_match_clause(clause)?;
    check_match_where(clause)
}

fn check_statement(query: &Query, depth: u32) -> Result<()> {
    check_subqueries(query, depth)?;
    let binds_let = !query.let_bindings.is_empty();
    if let Some(clause) = &query.match_clause {
        return check_match(clause, binds_let);
    }
    if let Some(dml) = &query.dml {
        return check_dml(dml);
    }
    if !query.is_select_query() {
        return Ok(());
    }
    check_select(&query.select, binds_let)?;
    let mut operands = query.compound.iter().flat_map(|c| &c.operations);
    operands.try_for_each(|(_, select)| {
        check_select(select, false)?;
        // The ORDER BY after an operand names the first one's columns.
        check_sorted_vectors(&query.select, select.order_by.as_deref())
    })
}

/// Asks [`check_subquery`] about each scalar subquery `query` holds, one
/// inside another left to it.
fn check_subqueries(query: &Query, depth: u32) -> Result<()> {
    for site in query.read_sites() {
        if let ReadSite::Subquery {
            subquery,
            nested: false,
            ..
        } = site
        {
            check_subquery(subquery, depth)?;
        }
    }
    Ok(())
}

/// Refuses a scalar subquery that can answer no scalar: one nested past
/// [`MAX_SUBQUERY_DEPTH`], one that selects anything but one column, one no
/// execution runs.
fn check_subquery(subquery: &Subquery, depth: u32) -> Result<()> {
    if depth >= MAX_SUBQUERY_DEPTH {
        return Err(Error::Query(format!(
            "scalar subquery nesting exceeds the maximum depth of {MAX_SUBQUERY_DEPTH}"
        )));
    }
    let inner = Query::from_select(subquery.select.clone());
    let inner = resolve_names(&inner);
    QueryValidator::validate_resolved(&inner)?;
    check_statement(&inner, depth + 1)?;
    check_scalar_columns(&inner.select)
}

/// Refuses a scalar subquery that answers no single column. An aggregation
/// answers its aggregates and window functions, never the plain columns
/// beside them, and one row per group under a `GROUP BY`.
fn check_scalar_columns(select: &SelectStatement) -> Result<()> {
    if !select.is_aggregation_query() {
        return match &select.columns {
            SelectColumns::Columns(columns) if columns.len() == 1 => Ok(()),
            _ => refuse(
                "scalar subquery must select exactly one column (e.g. \
                 (SELECT amount FROM t WHERE ...) or an aggregate like (SELECT AVG(amount) FROM t))",
            ),
        };
    }
    if select.group_by.is_some() {
        return refuse("scalar subquery aggregate did not return an object");
    }
    let windows = select.columns.window_functions().len();
    if select_aggregations(&select.columns).len() + windows != 1 {
        return refuse("scalar subquery must return exactly one column");
    }
    Ok(())
}

fn refuse(message: &str) -> Result<()> {
    Err(Error::Query(message.to_string()))
}

/// Refuses a SELECT no engine runs. `binds_let`: the statement holds `LET`
/// bindings, which its first SELECT evaluates.
fn check_select(select: &SelectStatement, binds_let: bool) -> Result<()> {
    check_side_names(select)?;
    check_joined_vectors(select)?;
    check_sorted_vectors(select, select.order_by.as_deref())?;
    check_search(select, binds_let)?;
    for join in &select.joins {
        if JoinKeys::of(join).is_none() {
            return Err(Error::join_without_key(&join.table));
        }
    }
    Ok(())
}

/// Refuses the search of `select` ([`searched_where`]) no engine runs.
fn check_search(select: &SelectStatement, binds_let: bool) -> Result<()> {
    let searched = searched_where(select)?;
    if let Some(condition) = &searched {
        validate_vector_predicates(condition)?;
        if binds_let {
            check_aggregated_lets(select, condition)?;
        }
    }
    // The validator read the whole WHERE; a JOIN's base read scores by its
    // own part only.
    QueryValidator::validate_similarity_context(select, searched.as_ref())?;
    Ok(())
}

/// The WHERE the search of `select` runs: its own, or, beside a JOIN, the
/// part its base read answers (`join_where.rs`).
fn searched_where(select: &SelectStatement) -> Result<Option<Condition>> {
    if select.joins.is_empty() {
        return Ok(select.where_clause.clone());
    }
    let condition = resolve_join_text_matches(select)?;
    Ok(JoinWhere::split(select, condition.as_ref())?.base)
}

/// Refuses the `LET` bindings of an aggregation over one of the searches that
/// hold no row back for them: an aggregate's rows are not the search's, so it
/// reads no binding.
fn check_aggregated_lets(select: &SelectStatement, searched: &Condition) -> Result<()> {
    let holds = |leaf: fn(&Condition) -> bool| any_subtree(searched, &leaf);
    let shape = if !select.is_aggregation_query() {
        return Ok(());
    } else if holds(|c| matches!(c, Condition::SparseVectorSearch(_))) {
        "a SPARSE_NEAR"
    } else if holds(|c| matches!(c, Condition::VectorFusedSearch(_))) {
        "a NEAR_FUSED"
    } else if needs_exact_similarity_scan(searched) {
        "an exhaustive similarity() scan"
    } else {
        return Ok(());
    };
    refuse(&format!(
        "LET bindings are not supported beside an aggregate over {shape}: it reads none of them"
    ))
}

fn check_match(clause: &MatchClause, binds_let: bool) -> Result<()> {
    if binds_let {
        return refuse("LET bindings are not supported with MATCH queries in this version");
    }
    check_match_where(clause)
}

fn check_match_where(clause: &MatchClause) -> Result<()> {
    let condition = clause.where_clause.as_ref();
    condition.map_or(Ok(()), |condition| check_match_nodes(clause, condition))
}

/// Refuses a predicate on what a node holds outside its payload — its
/// indexed text, its own vector — that names no node holding it.
fn check_match_nodes(clause: &MatchClause, condition: &Condition) -> Result<()> {
    match condition {
        Condition::And(left, right) | Condition::Or(left, right) => {
            check_match_nodes(clause, left)?;
            check_match_nodes(clause, right)
        }
        Condition::Not(inner) | Condition::Group(inner) => check_match_nodes(clause, inner),
        Condition::Match(leaf) => match_statement_id(clause, leaf).map(|_| ()),
        Condition::Similarity(leaf) => check_similarity_node(clause, &leaf.field),
        _ => Ok(()),
    }
}

fn check_dml(dml: &DmlStatement) -> Result<()> {
    match dml {
        DmlStatement::SelectEdges(edges) => {
            EdgeQuery::from_where(edges.where_clause.as_ref()).map(|_| ())
        }
        DmlStatement::Update(update) => check_dml_where("UPDATE", update.where_clause.as_ref()),
        DmlStatement::Delete(delete) => check_dml_where("DELETE", Some(&delete.where_clause)),
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "runnable_tests.rs"]
mod tests;
