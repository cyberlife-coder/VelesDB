//! The per-request result ceiling, `search.max_results` (#2591).
//!
//! One rule for every surface a `Database` serves: a `VelesQL` statement
//! run through the database or through a collection handle, the `k` of a
//! search, a MATCH. A read asking for more rows than the ceiling, or one
//! that would hand back more, is refused with [`GuardRailKind::Capacity`];
//! no row is cut. A collection opened without a `Database` has no such
//! ceiling.
//!
//! The ceiling bounds reads only. A statement that writes (INSERT, UPSERT,
//! UPDATE, DELETE, an edge or node write) or hands back no read rows (SHOW,
//! DESCRIBE, EXPLAIN, DDL, TRAIN, FLUSH) is never measured, before or after
//! it runs: a write refused after it committed would report a failure for
//! rows it had written.

use crate::error::{Error, GuardRailKind, Result};
use crate::velesql::Query;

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
             search.max_results (at most {bound}) in the configuration",
            bound = crate::config::SearchConfig::MAX_RESULTS_BOUND
        ),
    })
}

/// Runs `read`, the whole statement `query`, within `ceiling`: a read's
/// `LIMIT` above it is refused before `read` runs, and a read whose answer
/// holds more rows than it (`rows` counts them) after; any other statement
/// runs unmeasured. Every statement entry point a `Database` serves, and
/// every collection it serves, bounds its statements here.
pub(crate) fn within_ceiling<T>(
    query: &Query,
    ceiling: usize,
    read: impl FnOnce() -> Result<T>,
    rows: impl FnOnce(&T) -> usize,
) -> Result<T> {
    match query.read_limit() {
        Some(stated) => within_limit(stated, ceiling, read, rows),
        None => read(),
    }
}

/// Runs `read`, a read whose written `LIMIT` is `limit`, within `ceiling`:
/// the `LIMIT` before `read` runs, the rows `rows` counts after. The one
/// place both checks fire, for a statement ([`within_ceiling`]) and for a
/// MATCH run through its own API.
pub(crate) fn within_limit<T>(
    limit: Option<u64>,
    ceiling: usize,
    read: impl FnOnce() -> Result<T>,
    rows: impl FnOnce(&T) -> usize,
) -> Result<T> {
    admit_limit(limit, ceiling)?;
    let answer = read()?;
    admit_result_rows(rows(&answer), ceiling)?;
    Ok(answer)
}

/// The rows an aggregation's answer hands back: one per group of a
/// `GROUP BY`, one for a scalar aggregate.
pub(crate) fn aggregate_rows(answer: &serde_json::Value) -> usize {
    answer.as_array().map_or(1, Vec::len)
}

/// Refuses a written `LIMIT` above `ceiling`, naming that `LIMIT`.
fn admit_limit(limit: Option<u64>, ceiling: usize) -> Result<()> {
    match limit {
        Some(limit) if usize::try_from(limit).unwrap_or(usize::MAX) > ceiling => {
            Err(Error::GuardRail {
                kind: GuardRailKind::Capacity,
                message: format!(
                    "LIMIT {limit} asks for more rows than search.max_results ({ceiling}), \
                     the most rows one request returns: ask for at most {ceiling}, or raise \
                     search.max_results (at most {bound}) in the configuration",
                    bound = crate::config::SearchConfig::MAX_RESULTS_BOUND
                ),
            })
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "result_ceiling_tests.rs"]
mod tests;
