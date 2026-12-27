//! Query execution logic for the REPL.
//!
//! Extracted from `repl.rs` to keep module size under 500 NLOC.

use anyhow::{Context, Result};
use instant::Instant;
use std::collections::HashMap;
use velesdb_core::Database;

use crate::repl::{QueryKind, QueryResult};
use crate::session::SessionSettings;

/// The context a core query error is wrapped in: the typed error stays in
/// the chain, where `output::exit_code` reads it (exit 5 for a query to
/// fix), and `{:#}` prints both.
const QUERY_ERROR: &str = "Query error";

/// Execute a `VelesQL` query and return results.
///
/// Delegates to [`Database::execute_query`] for SELECT/DML/TRAIN queries.
/// MATCH queries are routed through [`route_match_query`], which also goes
/// through [`Database::execute_query`] so cross-collection `@collection`
/// annotations are enriched (the active collection set via `.use` is injected
/// as the `_collection` param when the query has no explicit `FROM`).
pub fn execute_query(
    db: &Database,
    query: &str,
    active_collection: Option<&str>,
    session: Option<&SessionSettings>,
) -> Result<QueryResult> {
    let start = Instant::now();

    // Parse the query
    let mut parsed = velesdb_core::velesql::Parser::parse(query)
        .map_err(|e| anyhow::Error::new(velesdb_core::Error::from(e)))?;

    // $parameter vectors can't be supplied from the REPL (use the REST API).
    // Returning Err (not Ok-empty) makes the REPL print a red error and scripts
    // exit non-zero instead of silently treating 0 rows as success.
    if has_param_vector(&parsed) {
        return Err(param_vector_unsupported_error());
    }

    // Apply REPL session settings (the session's search quality, timeout_ms
    // and rerank into the AST WITH-options of the SELECTs that read them,
    // max_results as the default LIMIT of a read written without one). What
    // the user wrote always wins.
    let default_limit = session.and_then(|session| {
        apply_session_settings(&mut parsed, session, db.config().search.max_results)
    });

    // Aggregation (GROUP BY / COUNT / SUM / ...) routes through the dedicated
    // aggregate engine; the standard SELECT projection path returns empty rows
    // for aggregate columns, so without this the REPL would print raw rows.
    let result = if parsed.is_aggregation() {
        run_aggregation_query(db, &parsed, start)
    } else {
        run_row_query(db, &parsed, active_collection, start)
    };
    result.map(|result| QueryResult {
        default_limit,
        ..result
    })
}

/// Applies REPL session settings to a parsed query before execution, and
/// returns the `LIMIT` it added, if any, for the REPL to announce.
///
/// Every SELECT of the statement — the statement itself and each operand of
/// a `UNION` / `INTERSECT` / `EXCEPT` — is given the session's options it
/// reads ([`inject_session_with_options`]). A read written without a `LIMIT`
/// gets the session `max_results`, at most `ceiling` (the database's
/// `search.max_results`), as core's [`Query::default_read_limit`] gives it:
/// never one that turns an accepted statement into a refusal, none for a
/// scalar aggregate or a statement that reads no rows. A `LIMIT` the user
/// wrote is never changed: one above the ceiling is the database's to
/// refuse. An `EXPLAIN` describes the statement the session would run.
///
/// [`Query::default_read_limit`]: velesdb_core::velesql::Query::default_read_limit
pub fn apply_session_settings(
    parsed: &mut velesdb_core::velesql::Query,
    session: &SessionSettings,
    ceiling: usize,
) -> Option<u64> {
    use velesdb_core::velesql::IntrospectionStatement;
    if let Some(IntrospectionStatement::Explain(inner)) = parsed.introspection.as_mut() {
        return apply_session_settings(inner, session, ceiling);
    }
    if parsed.is_select_query() {
        let options = session_with_options(session);
        let operands = parsed.compound.iter_mut().flat_map(|c| &mut c.operations);
        let selects = std::iter::once(&mut parsed.select).chain(operands.map(|(_, s)| s));
        for select in selects {
            inject_session_with_options(select, &options);
        }
    }
    let wanted = u64::try_from(session.max_results().min(ceiling)).unwrap_or(u64::MAX);
    let limit = parsed.default_read_limit(wanted)?;
    parsed.set_read_limit(limit);
    Some(limit)
}

/// One option a session adds to a statement's `WITH`: its key and value, and
/// the inline keys that are the statement's own choice of the same thing.
struct SessionOption {
    key: &'static str,
    value: velesdb_core::velesql::WithValue,
    inline: &'static [&'static str],
}

impl SessionOption {
    /// The option as the statement's `WITH` clause carries it.
    fn to_with_option(&self) -> velesdb_core::velesql::WithOption {
        velesdb_core::velesql::WithOption {
            key: self.key.to_string(),
            value: self.value.clone(),
        }
    }
}

/// The options this session adds, from what was `\set`: its search quality
/// (its `ef_search` when set — `\set mode` resets it — else its `mode`), its
/// `timeout_ms`, its `rerank`. A session that set none of them adds nothing,
/// so the configured default applies wherever the engine honours it (the
/// `[search]` of the `--config`/`VELESDB_CONFIG` file, else of
/// `./velesdb.toml` when it exists, #2400; see #2430), as the configuration
/// priority order says (#2303).
fn session_with_options(session: &SessionSettings) -> Vec<SessionOption> {
    use velesdb_core::velesql::WithValue;

    const QUALITY: &[&str] = &["mode", "quality", "ef_search"];
    let integer = |n: u64| WithValue::Integer(i64::try_from(n).unwrap_or(i64::MAX));
    let quality = match (session.ef_search(), session.mode_str()) {
        (Some(ef), _) => Some(("ef_search", integer(ef as u64))),
        (None, Some(mode)) => Some(("mode", WithValue::String(mode))),
        (None, None) => None,
    };
    let quality = quality.map(|(key, value)| SessionOption {
        key,
        value,
        inline: QUALITY,
    });
    let timeout = session.timeout_ms().map(|ms| SessionOption {
        key: "timeout_ms",
        value: integer(ms),
        inline: &["timeout_ms"],
    });
    let rerank = session.rerank().map(|rerank| SessionOption {
        key: "rerank",
        value: WithValue::Boolean(rerank),
        inline: &["rerank"],
    });
    quality.into_iter().chain(timeout).chain(rerank).collect()
}

/// Adds to one SELECT the session options it reads and does not name.
///
/// "Reads" is core's answer (`velesql::reads_with_option`), the one the
/// validator refuses an option by: a search quality or a `rerank` goes to a
/// vector search only, so a session at `\set mode fast` does not turn a plain
/// `SELECT` into a statement the engine refuses. An inline option of any
/// value is the statement's own, so the session adds nothing next to it, and
/// one the validator refuses still fails the query instead of running at the
/// session's (#2267, #2274): an inline `mode`, `quality` or `ef_search`
/// stands for the whole search quality, so no statement the REPL rewrites
/// carries two of them and none depends on which wins.
///
/// Nor does the session make an option the statement already carries one
/// the validator refuses: `rerank` is not read beside a search that runs
/// `perfect` (an exhaustive exact scan has nothing to rerank), so a session
/// `rerank` is not added next to a `perfect` mode, the statement's or the
/// session's, and a session `perfect` is not added next to an inline
/// `rerank`, which then runs at the configured quality. An inline
/// `ef_search` wins over an inline `perfect`: that search walks the graph,
/// reads the session's `rerank`, and is given it.
fn inject_session_with_options(
    select: &mut velesdb_core::velesql::SelectStatement,
    options: &[SessionOption],
) {
    use velesdb_core::velesql::{reads_with_option, WithClause};

    for option in options {
        let named = select.with_clause.as_ref().is_some_and(|with| {
            let own = |key: &&str| with.get(key).is_some();
            option.inline.iter().any(own)
        });
        if named || !reads_with_option(select, option.key) {
            continue;
        }
        let mut injected = select.clone();
        injected
            .with_clause
            .get_or_insert_with(WithClause::new)
            .options
            .push(option.to_with_option());
        let still_read = select
            .with_clause
            .iter()
            .flat_map(|with| &with.options)
            .all(|own| reads_with_option(&injected, &own.key));
        if still_read {
            *select = injected;
        }
    }
}

/// Returns `true` when a SELECT or MATCH `WHERE` references a `$parameter`
/// vector, which the REPL cannot supply (the user must use the REST API).
fn has_param_vector(parsed: &velesdb_core::velesql::Query) -> bool {
    parsed
        .select
        .where_clause
        .as_ref()
        .is_some_and(contains_param_vector)
        || parsed
            .match_clause
            .as_ref()
            .and_then(|m| m.where_clause.as_ref())
            .is_some_and(contains_param_vector)
}

/// The error returned when a query needs a `$parameter` vector the REPL cannot
/// supply. Surfaced as an `Err` so the REPL prints it red and scripts exit
/// non-zero rather than seeing an empty (silently-successful) result.
fn param_vector_unsupported_error() -> anyhow::Error {
    anyhow::anyhow!(
        "Vector search with $parameter requires the REST API. \
         Use literal vectors or metadata-only queries."
    )
}

/// Runs a row-returning query (MATCH, plain SELECT, or DML/DDL) and builds the
/// display rows. Plain `SELECT`s are projected through the core projection
/// engine (column selection, `AS` aliases, window functions) for parity with the
/// REST `/query` API; MATCH and DML/DDL keep the raw id+score+payload rendering.
fn run_row_query(
    db: &Database,
    parsed: &velesdb_core::velesql::Query,
    active_collection: Option<&str>,
    start: Instant,
) -> Result<QueryResult> {
    let kind = query_kind(parsed);
    let rows = if parsed.is_match_query() {
        let results = route_match_query(db, parsed, active_collection)?;
        results.into_iter().map(result_to_row).collect()
    } else {
        let results = db
            .execute_query(parsed, &HashMap::new())
            .context(QUERY_ERROR)?;
        if matches!(kind, QueryKind::Select) {
            project_select_rows(&results, parsed)
        } else {
            results.into_iter().map(result_to_row).collect()
        }
    };
    Ok(QueryResult {
        rows,
        duration_ms: start.elapsed().as_secs_f64() * 1000.0,
        kind,
        default_limit: None,
    })
}

/// Projects plain `SELECT` results through the core projection engine, matching
/// the REST API (only the requested columns, with `AS` aliases and window
/// functions) instead of always emitting id+score+full payload.
fn project_select_rows(
    results: &[velesdb_core::SearchResult],
    query: &velesdb_core::velesql::Query,
) -> Vec<HashMap<String, serde_json::Value>> {
    velesdb_core::collection::search::query::projection::project_query_results(results, query)
        .into_iter()
        .map(json_object_to_row)
        .collect()
}

/// Determine the [`QueryKind`] of a parsed query for display purposes.
fn query_kind(parsed: &velesdb_core::velesql::Query) -> QueryKind {
    if parsed.is_ddl_query() {
        QueryKind::Ddl
    } else if parsed.is_introspection_query() {
        QueryKind::Introspection
    } else if parsed.is_admin_query() {
        QueryKind::Admin
    } else if parsed.is_dml_query() {
        QueryKind::Dml
    } else if parsed.is_train() {
        QueryKind::Train
    } else {
        QueryKind::Select
    }
}

/// Route a MATCH query through [`Database::execute_query`] so cross-collection
/// `@collection` annotations are enriched.
///
/// The REPL selects the target via `.use <collection>`: core's rule
/// ([`velesdb_core::velesql::with_collection_param`]) fills it in as the
/// `_collection` param of a top-level MATCH, and
/// [`velesdb_core::velesql::collection_target`] says whether the statement
/// then names a collection at all — without one the REPL says how to set it.
fn route_match_query(
    db: &Database,
    parsed: &velesdb_core::velesql::Query,
    active_collection: Option<&str>,
) -> Result<Vec<velesdb_core::SearchResult>> {
    let no_params = HashMap::new();
    let params =
        velesdb_core::velesql::with_collection_param(parsed, &no_params, active_collection);
    if velesdb_core::velesql::collection_target(parsed, &params)?.is_none() {
        anyhow::bail!("MATCH queries require an active collection. Use: .use <collection_name>");
    }
    db.execute_query(parsed, &params).context(QUERY_ERROR)
}

/// Routes a `GROUP BY` / scalar-aggregate SELECT through the aggregate engine and
/// renders the JSON result (object or array-of-groups) into display rows. An
/// aggregate names its collection in its `FROM`, which the grammar requires.
fn run_aggregation_query(
    db: &Database,
    parsed: &velesdb_core::velesql::Query,
    start: Instant,
) -> Result<QueryResult> {
    let value = db
        .execute_aggregate(parsed, &HashMap::new())
        .context(QUERY_ERROR)?;
    Ok(QueryResult {
        rows: aggregate_value_to_rows(value),
        duration_ms: start.elapsed().as_secs_f64() * 1000.0,
        kind: QueryKind::Select,
        default_limit: None,
    })
}

/// Converts the JSON from [`Database::execute_aggregate`] into display rows: a
/// top-level array yields one row per group; any other value is a single row.
fn aggregate_value_to_rows(value: serde_json::Value) -> Vec<HashMap<String, serde_json::Value>> {
    match value {
        serde_json::Value::Array(items) => items.into_iter().map(json_object_to_row).collect(),
        other => vec![json_object_to_row(other)],
    }
}

/// Flattens a JSON object into a display row; non-objects map to a `value` cell.
fn json_object_to_row(value: serde_json::Value) -> HashMap<String, serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        other => HashMap::from([("value".to_string(), other)]),
    }
}

/// Convert a single [`velesdb_core::SearchResult`] into a display row.
fn result_to_row(r: velesdb_core::SearchResult) -> HashMap<String, serde_json::Value> {
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(r.point.id));
    row.insert("score".to_string(), serde_json::json!(r.score));

    if let Some(serde_json::Value::Object(map)) = &r.point.payload {
        for (k, v) in map {
            row.insert(k.clone(), v.clone());
        }
    }
    row
}

pub(crate) fn contains_param_vector(condition: &velesdb_core::velesql::Condition) -> bool {
    use velesdb_core::velesql::{Condition, SparseVectorExpr, VectorExpr};
    match condition {
        Condition::VectorSearch(vs) => matches!(vs.vector, VectorExpr::Parameter(_)),
        Condition::VectorFusedSearch(vfs) => vfs
            .vectors
            .iter()
            .any(|v| matches!(v, VectorExpr::Parameter(_))),
        Condition::SparseVectorSearch(svs) => {
            matches!(svs.vector, SparseVectorExpr::Parameter(_))
        }
        Condition::Similarity(sim) => matches!(sim.vector, VectorExpr::Parameter(_)),
        Condition::And(left, right) | Condition::Or(left, right) => {
            contains_param_vector(left) || contains_param_vector(right)
        }
        Condition::Not(inner) | Condition::Group(inner) => contains_param_vector(inner),
        Condition::Comparison(_)
        | Condition::In(_)
        | Condition::Between(_)
        | Condition::Like(_)
        | Condition::IsNull(_)
        | Condition::Match(_)
        | Condition::GraphMatch(_)
        | Condition::Contains(_)
        | Condition::ContainsText(_)
        | Condition::GeoDistance(_)
        | Condition::GeoBbox(_) => false,
        _ => false,
    }
}

#[cfg(test)]
#[path = "repl_execute_tests.rs"]
mod repl_execute_tests;

#[cfg(test)]
#[path = "repl_default_limit_tests.rs"]
mod repl_default_limit_tests;

#[cfg(test)]
#[path = "repl_default_window_tests.rs"]
mod repl_default_window_tests;
