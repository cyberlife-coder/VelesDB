//! The per-request result ceiling, `search.max_results` (#2591).
//!
//! One rule for every surface a `Database` serves: a `VelesQL` statement
//! run through the database or through a collection handle, the `k` of a
//! search, a MATCH. A request for more rows than the ceiling, or a
//! statement that would hand back more, is refused with
//! [`GuardRailKind::Capacity`]; no row is cut. A collection opened without
//! a `Database` has no such ceiling.

use crate::error::{Error, GuardRailKind, Result};
use crate::velesql::{MatchClause, Query};

/// `rows`, when it is within `ceiling`; otherwise the refusal, which names
/// the ceiling and how to raise it.
pub(crate) fn admit_result_rows(rows: usize, ceiling: usize) -> Result<usize> {
    if rows <= ceiling {
        return Ok(rows);
    }
    Err(Error::GuardRail {
        kind: GuardRailKind::Capacity,
        message: format!(
            "{rows} rows exceed search.max_results ({ceiling}), the most rows one request \
             returns: ask for at most {ceiling} (LIMIT, k, top_k), or raise \
             search.max_results (at most 10000) in the configuration"
        ),
    })
}

/// Refuses `query` when its own `LIMIT` asks for more rows than `ceiling`:
/// the window of a SELECT or a compound, the `RETURN` of a MATCH.
pub(crate) fn admit_statement(query: &Query, ceiling: usize) -> Result<()> {
    match &query.match_clause {
        Some(clause) => admit_match_clause(clause, ceiling),
        None => admit_limit(crate::velesql::compound_window(query).limit, ceiling),
    }
}

/// Refuses a MATCH whose `RETURN` `LIMIT` asks for more rows than `ceiling`.
pub(crate) fn admit_match_clause(clause: &MatchClause, ceiling: usize) -> Result<()> {
    admit_limit(clause.return_clause.limit, ceiling)
}

fn admit_limit(limit: Option<u64>, ceiling: usize) -> Result<()> {
    let Some(limit) = limit else {
        return Ok(());
    };
    admit_result_rows(usize::try_from(limit).unwrap_or(usize::MAX), ceiling).map(drop)
}
