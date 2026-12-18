//! V010: the scalar subqueries no engine runs.
//!
//! The database resolves a SELECT's or a write's scalar subqueries before
//! the statement runs (`database/subquery_resolver.rs`), each to a literal.
//! Two kinds it cannot resolve are refused here, before any row is read,
//! rather than reach an engine that compares them with nothing: a
//! correlated one (referencing the clause it sits in), and any one in a
//! graph clause — a MATCH `WHERE` or node property, a graph `MATCH`
//! predicate, `SELECT EDGES`' `WHERE` — which the graph engine runs none
//! of. Both are read from the one walk of what a statement reads
//! (`Query::read_sites`), the walk the resolver and the read gate use.

use super::ast::Query;
use super::validation_types::{ValidationError, ValidationErrorKind};
use super::ReadSite;

/// Refuses a statement holding a scalar subquery the database cannot
/// resolve (module docs): one in a graph clause first, naming what it
/// reads, then a correlated one.
pub(super) fn reject_subqueries(query: &Query) -> Result<(), ValidationError> {
    let sites = query.read_sites();
    reject_graph_subqueries(&sites)?;
    if sites
        .iter()
        .any(|site| site.resolvable_subquery() == Some(false))
    {
        return Err(ValidationError::new(
            ValidationErrorKind::SubqueryNotExecutable,
            None,
            "subquery",
            "correlated subqueries (referencing an outer column) are not supported; \
             rewrite the predicate without a reference to the outer query",
        ));
    }
    Ok(())
}

/// Refuses a scalar subquery in a graph clause (module docs): the graph
/// engine compared it with nothing (`=` never held, `!=` always did) and
/// never read the collection it names.
pub(super) fn reject_graph_subqueries(sites: &[ReadSite<'_>]) -> Result<(), ValidationError> {
    let Some(collection) = sites.iter().find_map(ReadSite::graph_subquery) else {
        return Ok(());
    };
    Err(ValidationError::new(
        ValidationErrorKind::SubqueryNotExecutable,
        None,
        "subquery",
        format!(
            "the scalar subquery on '{collection}' sits in a graph clause (a MATCH WHERE or \
             node property, a graph MATCH predicate, SELECT EDGES' WHERE), which runs no \
             subquery; run it as its own SELECT and pass its value as a parameter"
        ),
    ))
}
