//! Tests for the REPL query-execution path (`repl_execute`).

use tempfile::TempDir;
use velesdb_core::{Database, DistanceMetric, Point};

use crate::repl_execute::execute_query;
use crate::session::SessionSettings;
use crate::test_fixtures::{seed_docs, seed_docs_refusing_perfect};

/// The default `search.max_results` of a database these tests open.
const CEILING: usize = 1_000;

/// Regression (parity backlog #2): the REPL must route `GROUP BY` / aggregate
/// queries through the aggregate engine, not return raw rows. Previously
/// `execute_query` only forked match-vs-`Database::execute_query`, and the
/// standard SELECT projection returns empty rows for aggregate columns — so
/// `COUNT`/`GROUP BY`/`HAVING` were silently ignored in the REPL.
#[test]
fn test_execute_query_routes_group_by_having_aggregation() {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open db");
    db.create_collection("orders", 2, DistanceMetric::Cosine)
        .expect("create collection");

    let coll = db
        .get_vector_collection("orders")
        .expect("vector collection");
    coll.upsert(vec![
        Point::new(
            1,
            vec![1.0, 0.0],
            Some(serde_json::json!({"category": "a"})),
        ),
        Point::new(
            2,
            vec![0.0, 1.0],
            Some(serde_json::json!({"category": "a"})),
        ),
        Point::new(
            3,
            vec![1.0, 1.0],
            Some(serde_json::json!({"category": "b"})),
        ),
    ])
    .expect("upsert");

    let result = execute_query(
        &db,
        "SELECT category, COUNT(*) AS n FROM orders GROUP BY category HAVING COUNT(*) > 1",
        None,
        None,
    )
    .expect("aggregation query should succeed");

    // Only category 'a' (2 rows) clears HAVING COUNT(*) > 1; 'b' (1 row) drops.
    // Pre-fix the REPL returned all 3 raw rows with no aggregate column.
    assert_eq!(
        result.rows.len(),
        1,
        "expected exactly one aggregated group, got {:?}",
        result.rows
    );
    let row = &result.rows[0];
    assert_eq!(
        row.get("category"),
        Some(&serde_json::json!("a")),
        "group key must be category 'a'; row={row:?}"
    );
    assert_eq!(
        row.get("n").and_then(serde_json::Value::as_u64),
        Some(2),
        "COUNT(*) for category 'a' must be 2; row={row:?}"
    );
}

/// Regression (parity backlog #3): a plain `SELECT <col>` must project only the
/// requested column (matching the REST `/query` API), not return id + score +
/// the full payload. Pre-fix the REPL's `result_to_row` ignored the column list.
#[test]
fn test_execute_query_projects_selected_columns() {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open db");
    db.create_collection("docs", 2, DistanceMetric::Cosine)
        .expect("create collection");
    let coll = db.get_vector_collection("docs").expect("vector collection");
    coll.upsert(vec![Point::new(
        1,
        vec![1.0, 0.0],
        Some(serde_json::json!({"title": "alpha", "category": "x"})),
    )])
    .expect("upsert");

    let result =
        execute_query(&db, "SELECT category FROM docs", None, None).expect("select should succeed");

    assert_eq!(result.rows.len(), 1, "one matching row");
    let row = &result.rows[0];
    assert_eq!(
        row.get("category"),
        Some(&serde_json::json!("x")),
        "the projected column must be present; row={row:?}"
    );
    assert!(
        !row.contains_key("title"),
        "a non-selected payload field must be dropped; row={row:?}"
    );
    assert!(
        !row.contains_key("id") && !row.contains_key("score"),
        "id/score must not be auto-appended for an explicit column list; row={row:?}"
    );
}

/// Regression (parity backlog #18a): a `$parameter` vector query the REPL cannot
/// supply must return `Err` (red error, non-zero exit), not `Ok(empty)` which
/// scripts silently treat as success. The helpful message text is preserved.
#[test]
fn test_param_vector_query_errors_instead_of_empty_ok() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs(&dir, 3);

    let result = execute_query(
        &db,
        "SELECT * FROM docs WHERE vector NEAR $q LIMIT 5",
        None,
        None,
    );

    let err = result.expect_err("a $parameter vector query must error, not return empty Ok");
    assert!(
        err.to_string().contains("$parameter"),
        "the error must keep the helpful $parameter message; got: {err}"
    );
}

/// Regression (parity backlog #19): setting `ef_search=512` in the session must
/// inject `ef_search=512` into the AST WITH-options before execution.
#[test]
fn test_session_ef_search_injected_into_ast() {
    let mut session = SessionSettings::new();
    session.set("ef_search", "512").expect("set ef_search");

    let mut parsed =
        velesdb_core::velesql::Parser::parse("SELECT * FROM docs WHERE vector NEAR [1.0, 2.0]")
            .expect("parse");
    crate::repl_execute::apply_session_settings(&mut parsed, &session, CEILING);

    let with = parsed
        .select
        .with_clause
        .as_ref()
        .expect("session ef_search must add a WITH clause");
    assert_eq!(
        with.get_ef_search(),
        Some(512),
        "session ef_search must reach the AST WITH-options"
    );
}

/// An inline `quality` that is not a string is an override too: the session
/// mode must not be injected over it, so the query still fails with `V013`
/// instead of running at the session mode (#2267).
#[test]
fn test_session_mode_is_not_injected_over_an_inline_quality() {
    let session = SessionSettings::new();
    for query in [
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] WITH (quality = 5)",
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] WITH (quality = true)",
    ] {
        let mut parsed = velesdb_core::velesql::Parser::parse(query).expect("parse");
        crate::repl_execute::apply_session_settings(&mut parsed, &session, CEILING);
        let with = parsed
            .select
            .with_clause
            .as_ref()
            .expect("the WITH clause stays");
        assert!(with.get("mode").is_none(), "no session mode over {query}");
        assert!(with.search_quality().is_err(), "{query} must still fail");
    }
}

/// An inline `ef_search` the validator refuses is an override too: the
/// session value must not be injected next to it, so the query still fails
/// with `V014` (#2274).
#[test]
fn test_session_ef_search_is_not_injected_over_an_inline_bad_value() {
    let mut session = SessionSettings::new();
    session.set("ef_search", "512").expect("set ef_search");
    for query in [
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] WITH (ef_search = 'high')",
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] WITH (ef_search = true)",
    ] {
        let mut parsed = velesdb_core::velesql::Parser::parse(query).expect("parse");
        crate::repl_execute::apply_session_settings(&mut parsed, &session, CEILING);
        let with = parsed
            .select
            .with_clause
            .as_ref()
            .expect("the WITH clause stays");
        let given = with
            .options
            .iter()
            .filter(|opt| opt.key.eq_ignore_ascii_case("ef_search"))
            .count();
        assert_eq!(given, 1, "no session ef_search next to {query}");
        assert!(with.ef_search().is_err(), "{query} must still fail");
    }
}

/// Regression (parity backlog #19): an inline `WITH(ef_search=N)` must win over
/// the session value (the session injects only when no inline override exists).
#[test]
fn test_inline_ef_search_wins_over_session() {
    let mut session = SessionSettings::new();
    session.set("ef_search", "512").expect("set ef_search");

    let mut parsed = velesdb_core::velesql::Parser::parse(
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] WITH(ef_search=64)",
    )
    .expect("parse");
    crate::repl_execute::apply_session_settings(&mut parsed, &session, CEILING);

    let with = parsed.select.with_clause.as_ref().expect("inline WITH");
    assert_eq!(
        with.get_ef_search(),
        Some(64),
        "inline WITH(ef_search) must win over the session value"
    );
}

/// A vector search with no `WITH` clause of its own.
const NEAR: &str = "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0]";

/// The quality options (`mode`, `quality`, `ef_search`) `query` carries once
/// the REPL has applied `session` to it, in order.
fn quality_options_after(
    query: &str,
    session: &SessionSettings,
) -> Vec<(String, velesdb_core::velesql::WithValue)> {
    let mut parsed = velesdb_core::velesql::Parser::parse(query).expect("parse");
    crate::repl_execute::apply_session_settings(&mut parsed, session, CEILING);
    let options = parsed.select.with_clause.map(|with| with.options);
    options
        .unwrap_or_default()
        .into_iter()
        .filter(|opt| {
            ["mode", "quality", "ef_search"]
                .iter()
                .any(|key| opt.key.eq_ignore_ascii_case(key))
        })
        .map(|opt| (opt.key, opt.value))
        .collect()
}

/// `\set ef_search` reaches the search when the session also holds a mode.
/// An untouched session injects nothing (#2303); a session holding only its
/// mode injects that mode alone; once it also holds an `ef_search` it injects
/// that alone, so a session at `perfect` then `ef_search = 512` runs where
/// `perfect` alone is refused (#2274).
#[test]
fn test_session_ef_search_reaches_the_search() {
    use velesdb_core::velesql::WithValue;
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_refusing_perfect(&dir, 3);
    let mut session = SessionSettings::new();
    assert_eq!(quality_options_after(NEAR, &session), []);
    session.set("mode", "perfect").expect("set mode");
    let refused = execute_query(&db, NEAR, None, Some(&session)).expect_err("perfect is refused");
    assert!(
        format!("{refused:#}").contains("max_perfect_mode_vectors"),
        "{refused:#}"
    );
    session.set("ef_search", "512").expect("set ef_search");
    execute_query(&db, NEAR, None, Some(&session)).expect("the session ef_search runs");
    assert_eq!(
        quality_options_after(NEAR, &session),
        [("ef_search".to_string(), WithValue::Integer(512))]
    );
}

/// A session that never ran `\set` adds no quality to a query, not even an
/// empty `WITH` (the `max_results` `LIMIT` cap aside), so the search runs at
/// the database's configured default (the `[search]` of the `--config` file or
/// of `./velesdb.toml`, #2400), as the configuration priority order says; before #2303 it injected
/// `mode = 'balanced'` over it. `\show` printing that default is
/// `repl_config_cmds_tests`'s.
#[test]
fn test_an_untouched_session_leaves_the_configured_quality_in_force() {
    let mut parsed = velesdb_core::velesql::Parser::parse(NEAR).expect("parse");
    crate::repl_execute::apply_session_settings(&mut parsed, &SessionSettings::new(), CEILING);
    assert!(
        parsed.select.with_clause.is_none(),
        "an untouched session injected {:?}",
        parsed.select.with_clause
    );
}

/// An inline `ef_search` beats the session mode: the REPL injects no session
/// quality next to it, so it runs where the session's `perfect` is refused
/// (#2274).
#[test]
fn test_inline_ef_search_beats_the_session_mode() {
    use velesdb_core::velesql::WithValue;
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_refusing_perfect(&dir, 3);
    let mut session = SessionSettings::new();
    session.set("mode", "perfect").expect("set mode");
    let query = "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] WITH (ef_search = 64)";
    execute_query(&db, query, None, Some(&session)).expect("the inline ef_search runs");
    assert_eq!(
        quality_options_after(query, &session),
        [("ef_search".to_string(), WithValue::Integer(64))]
    );
}

/// An inline `mode` beats a session `ef_search`: the REPL injects no session
/// quality next to it, so the inline `perfect` is what the search refuses
/// (#2274).
#[test]
fn test_inline_mode_beats_a_session_ef_search() {
    use velesdb_core::velesql::WithValue;
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_refusing_perfect(&dir, 3);
    let mut session = SessionSettings::new();
    session.set("ef_search", "64").expect("set ef_search");
    let query = "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] WITH (mode = 'perfect')";
    let refused =
        execute_query(&db, query, None, Some(&session)).expect_err("the inline perfect applies");
    assert!(
        format!("{refused:#}").contains("max_perfect_mode_vectors"),
        "{refused:#}"
    );
    assert_eq!(
        quality_options_after(query, &session),
        [("mode".to_string(), WithValue::String("perfect".to_string()))]
    );
}

/// Regression (parity backlog #19): `max_results` caps the effective LIMIT. A
/// query with no LIMIT and a session `max_results=2` must return at most 2 rows.
#[test]
fn test_session_max_results_caps_limit() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs(&dir, 5);
    let mut session = SessionSettings::new();
    session.set("max_results", "2").expect("set max_results");

    let result = execute_query(&db, "SELECT category FROM docs", None, Some(&session))
        .expect("select should succeed");

    assert!(
        result.rows.len() <= 2,
        "max_results=2 must cap the result count; got {} rows",
        result.rows.len()
    );
}

/// The `WITH` options of each SELECT of `query` — the statement, then every
/// operand of its compound — once the REPL has applied `session` to it.
fn with_options_after(
    query: &str,
    session: &SessionSettings,
) -> Vec<Vec<(String, velesdb_core::velesql::WithValue)>> {
    let mut parsed = velesdb_core::velesql::Parser::parse(query).expect("parse");
    crate::repl_execute::apply_session_settings(&mut parsed, session, CEILING);
    let operands = parsed.compound.into_iter().flat_map(|c| c.operations);
    std::iter::once(parsed.select)
        .chain(operands.map(|(_, select)| select))
        .map(|select| {
            let options = select.with_clause.map(|with| with.options);
            options
                .unwrap_or_default()
                .into_iter()
                .map(|opt| (opt.key, opt.value))
                .collect()
        })
        .collect()
}

/// A session that set a time budget and a rerank choice.
fn session_with_timeout_and_rerank() -> SessionSettings {
    let mut session = SessionSettings::new();
    session.set("timeout_ms", "250").expect("set timeout_ms");
    session.set("rerank", "off").expect("set rerank");
    session
}

/// `\set timeout_ms` and `\set rerank` were stored and shown, with a note
/// that nothing applied them. They now reach the statement: both go into
/// the `WITH` options of a vector search that names neither.
#[test]
fn test_session_timeout_and_rerank_are_injected_into_ast() {
    use velesdb_core::velesql::WithValue;
    let options = with_options_after(NEAR, &session_with_timeout_and_rerank());
    assert_eq!(
        options,
        [vec![
            ("timeout_ms".to_string(), WithValue::Integer(250)),
            ("rerank".to_string(), WithValue::Boolean(false)),
        ]]
    );
    // A session that set neither adds neither: the collection's limit and
    // the engine's own rerank choice stay in force.
    assert_eq!(with_options_after(NEAR, &SessionSettings::new()), [vec![]]);
}

/// An inline `timeout_ms` or `rerank` is the statement's own, in whatever
/// case it is written (the parser reads option keys in lower case): the
/// session adds only the one the statement does not name.
#[test]
fn test_inline_timeout_and_rerank_win_over_the_session() {
    use velesdb_core::velesql::WithValue;
    let query = format!("{NEAR} WITH (TIMEOUT_MS = 9000, rerank = true)");
    assert_eq!(
        with_options_after(&query, &session_with_timeout_and_rerank()),
        [vec![
            ("timeout_ms".to_string(), WithValue::Integer(9000)),
            ("rerank".to_string(), WithValue::Boolean(true)),
        ]]
    );
    let query = format!("{NEAR} WITH (rerank = true)");
    assert_eq!(
        with_options_after(&query, &session_with_timeout_and_rerank()),
        [vec![
            ("rerank".to_string(), WithValue::Boolean(true)),
            ("timeout_ms".to_string(), WithValue::Integer(250)),
        ]]
    );
}

/// `rerank` is not read beside `mode = 'perfect'` (`V022`): the exhaustive
/// scan has nothing to rerank. A session holding both adds the mode alone; an
/// inline `perfect` keeps the session's `rerank` out; an inline `rerank`
/// keeps the session's `perfect` out. Every rewritten statement still runs.
#[test]
fn test_a_session_never_pairs_rerank_with_a_perfect_mode() {
    use velesdb_core::velesql::WithValue;
    let mut session = session_with_timeout_and_rerank();
    session.set("mode", "perfect").expect("set mode");
    let perfect = || ("mode".to_string(), WithValue::String("perfect".to_string()));
    let timeout = || ("timeout_ms".to_string(), WithValue::Integer(250));
    assert_eq!(
        with_options_after(NEAR, &session),
        [vec![perfect(), timeout()]]
    );
    let inline_perfect = format!("{NEAR} WITH (mode = 'perfect')");
    assert_eq!(
        with_options_after(&inline_perfect, &session),
        [vec![perfect(), timeout()]]
    );
    let inline_rerank = format!("{NEAR} WITH (rerank = true)");
    assert_eq!(
        with_options_after(&inline_rerank, &session),
        [vec![
            ("rerank".to_string(), WithValue::Boolean(true)),
            timeout(),
        ]]
    );
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs(&dir, 5);
    for query in [
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] LIMIT 2",
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] LIMIT 2 WITH (rerank = false)",
    ] {
        execute_query(&db, query, None, Some(&session))
            .unwrap_or_else(|e| panic!("`{query}` must run under the session: {e:#}"));
    }
}

/// An inline `ef_search` wins over an inline `mode = 'perfect'`: the search
/// walks the graph at that ef, so the session's `rerank` is read there and
/// the REPL adds it instead of silently dropping it.
#[test]
fn test_a_session_rerank_reaches_a_perfect_mode_an_ef_search_overrides() {
    use velesdb_core::velesql::WithValue;
    let session = session_with_timeout_and_rerank();
    let query = format!("{NEAR} WITH (mode = 'perfect', ef_search = 64)");
    assert_eq!(
        with_options_after(&query, &session),
        [vec![
            ("mode".to_string(), WithValue::String("perfect".to_string())),
            ("ef_search".to_string(), WithValue::Integer(64)),
            ("timeout_ms".to_string(), WithValue::Integer(250)),
            ("rerank".to_string(), WithValue::Boolean(false)),
        ]]
    );
}

/// The session reaches every operand of a compound, and each is given only
/// what it reads: the time budget goes to both, the search quality and the
/// rerank to the vector search alone. The second operand would be refused
/// (`V022`) with a `mode` it does not read.
#[test]
fn test_session_settings_reach_every_operand_that_reads_them() {
    use velesdb_core::velesql::WithValue;
    let mut session = session_with_timeout_and_rerank();
    session.set("mode", "fast").expect("set mode");
    let query = format!("{NEAR} UNION SELECT * FROM docs WHERE category = 'a'");
    assert_eq!(
        with_options_after(&query, &session),
        [
            vec![
                ("mode".to_string(), WithValue::String("fast".to_string())),
                ("timeout_ms".to_string(), WithValue::Integer(250)),
                ("rerank".to_string(), WithValue::Boolean(false)),
            ],
            vec![("timeout_ms".to_string(), WithValue::Integer(250))],
        ]
    );
}

/// A statement the session rewrote still runs: a plain `SELECT`, an
/// aggregation and a compound under a session holding every setting, none of
/// them given a search option it would be refused for.
#[test]
fn test_a_session_holding_every_setting_refuses_no_valid_statement() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs(&dir, 5);
    let mut session = session_with_timeout_and_rerank();
    session.set("mode", "fast").expect("set mode");
    for query in [
        "SELECT category FROM docs",
        "SELECT category, COUNT(*) FROM docs GROUP BY category",
        "SELECT category FROM docs UNION SELECT category FROM docs",
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] LIMIT 2",
    ] {
        execute_query(&db, query, None, Some(&session))
            .unwrap_or_else(|e| panic!("`{query}` must run under the session: {e:#}"));
    }
}

/// An observer that scopes every read of `orders` to category `a`, or denies
/// it, so the REPL's aggregate route can be checked against the read gate.
struct OrdersPolicy {
    deny: bool,
}

impl velesdb_core::DatabaseObserver for OrdersPolicy {
    fn on_query_request(
        &self,
        ctx: &velesdb_core::QueryAccessContext,
    ) -> velesdb_core::Result<velesdb_core::AccessDecision> {
        if ctx.collection != "orders" {
            return Ok(velesdb_core::AccessDecision::Allow);
        }
        if self.deny {
            return Ok(velesdb_core::AccessDecision::Deny(
                velesdb_core::Error::Query("orders are off limits".to_string()),
            ));
        }
        #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
        let mut scope = velesdb_core::AccessScope::default();
        scope.filter =
            velesdb_core::velesql::Parser::parse("SELECT * FROM orders WHERE category = 'a'")
                .expect("scope predicate parses")
                .select
                .where_clause;
        Ok(velesdb_core::AccessDecision::AllowWithScope(scope))
    }
}

/// Opens a database under `policy` holding `orders`: two rows in category
/// `a`, one in `b`.
fn orders_under(policy: OrdersPolicy) -> (TempDir, Database) {
    let dir = TempDir::new().expect("temp dir");
    let db =
        Database::open_with_observer(dir.path(), std::sync::Arc::new(policy)).expect("open db");
    db.create_collection("orders", 2, DistanceMetric::Cosine)
        .expect("create collection");
    let coll = db
        .get_vector_collection("orders")
        .expect("vector collection");
    coll.upsert(vec![
        Point::new(
            1,
            vec![1.0, 0.0],
            Some(serde_json::json!({"category": "a"})),
        ),
        Point::new(
            2,
            vec![0.0, 1.0],
            Some(serde_json::json!({"category": "a"})),
        ),
        Point::new(
            3,
            vec![1.0, 1.0],
            Some(serde_json::json!({"category": "b"})),
        ),
    ])
    .expect("upsert");
    (dir, db)
}

/// GIVEN a database whose observer scopes `orders` to category `a`
/// WHEN the REPL runs `COUNT(*)` and a `GROUP BY` on `orders`
/// THEN both see only the scoped rows: 2, and the `a` group alone.
#[test]
fn test_execute_query_aggregation_honours_the_read_scope() {
    let (_dir, db) = orders_under(OrdersPolicy { deny: false });

    let count = execute_query(&db, "SELECT COUNT(*) AS n FROM orders", None, None)
        .expect("scoped COUNT runs");
    assert_eq!(
        count.rows[0].get("n").and_then(serde_json::Value::as_u64),
        Some(2),
        "COUNT(*) under the scope; rows={:?}",
        count.rows
    );

    let groups = execute_query(
        &db,
        "SELECT category, COUNT(*) AS n FROM orders GROUP BY category",
        None,
        None,
    )
    .expect("scoped GROUP BY runs");
    assert_eq!(
        groups.rows.len(),
        1,
        "only the scoped group; rows={:?}",
        groups.rows
    );
}

/// GIVEN a database whose observer denies `orders`
/// WHEN the REPL runs an aggregate on `orders`
/// THEN it fails with the observer's message.
#[test]
fn test_execute_query_aggregation_refuses_a_denied_read() {
    let (_dir, db) = orders_under(OrdersPolicy { deny: true });

    let err = execute_query(&db, "SELECT COUNT(*) AS n FROM orders", None, None)
        .expect_err("a denied aggregate must fail");

    assert!(
        format!("{err:#}").contains("orders are off limits"),
        "the observer's denial reaches the REPL: {err:#}"
    );
}

/// A query refused by core keeps core's typed error through every REPL path
/// — row query, MATCH and aggregate — so `velesdb query execute` exits 5 (a
/// query to fix), not 1. The paths used to flatten the error into a string
/// (`anyhow!("Query error: {e}")`), which nothing can downcast.
#[test]
fn a_core_query_refusal_keeps_its_type_and_exits_5() {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open db");
    db.create_collection("docs", 2, DistanceMetric::Cosine)
        .expect("create collection");
    for (query, active) in [
        ("DELETE FROM docs WHERE name = $nope", None),
        ("SELECT * FROM docs WHERE name = $nope", None),
        ("SELECT COUNT(*) FROM docs WHERE name = $nope", None),
        ("MATCH (a {name: $nope}) RETURN a", Some("docs")),
    ] {
        let err = execute_query(&db, query, active, None).expect_err(query);
        let core = err
            .chain()
            .find_map(|cause| cause.downcast_ref::<velesdb_core::Error>())
            .unwrap_or_else(|| panic!("{query}: no typed core error in {err:#}"));
        assert_eq!(core.code(), "VELES-038", "{query}: {err:#}");
        assert_eq!(crate::output::exit_code(&err), 5, "{query}: {err:#}");
        assert!(
            format!("{err:#}").contains("[VELES-038]"),
            "{query}: {err:#}"
        );
    }
}

/// A MATCH without `FROM` reads the active collection through core's rule
/// (`velesql::with_collection_param`), and with none set the REPL says how to
/// set one.
#[test]
fn a_match_reads_the_active_collection_or_asks_for_one() {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open db");
    db.create_collection("docs", 2, DistanceMetric::Cosine)
        .expect("create collection");
    let rows = execute_query(&db, "MATCH (a) RETURN a", Some("docs"), None)
        .expect("test: MATCH on the active collection");
    assert!(rows.rows.is_empty());
    let err = execute_query(&db, "MATCH (a) RETURN a", None, None)
        .expect_err("test: no active collection");
    assert!(
        format!("{err:#}").contains(".use <collection_name>"),
        "{err:#}"
    );
}

/// GIVEN two collections
/// WHEN the REPL runs a compound of aggregates
/// THEN it is refused (`V019`): routed to the aggregate engine, it used to
/// answer for the first operand alone and drop the others.
#[test]
fn test_execute_query_refuses_a_compound_of_aggregates() {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open db");
    for name in ["a", "b"] {
        db.create_collection(name, 2, DistanceMetric::Cosine)
            .expect("create collection");
    }

    let refused = execute_query(
        &db,
        "SELECT COUNT(*) FROM a UNION ALL SELECT COUNT(*) FROM b",
        None,
        None,
    );

    let Err(error) = refused else {
        panic!("a compound of aggregates must be refused");
    };
    assert!(format!("{error:#}").contains("V019"), "{error:#}");
}

/// A session changes how a SELECT runs, and nothing of any other statement:
/// each kind the REPL takes runs with one as it does without.
#[test]
fn test_a_statement_of_every_kind_runs_in_a_session() {
    let dir = TempDir::new().expect("temp dir");
    let db = Database::open(dir.path()).expect("open db");
    let mut session = SessionSettings::new();
    session.set("max_results", "2").expect("set max_results");
    for statement in [
        "CREATE COLLECTION docs (dimension = 2, metric = 'cosine')",
        "CREATE METADATA COLLECTION tags",
        "SHOW COLLECTIONS",
        "INSERT INTO tags (id, k) VALUES (1, 5)",
        "UPDATE tags SET k = 6 WHERE id = 1",
        "DESCRIBE COLLECTION docs",
        "CREATE INDEX ON docs (k)",
        "SELECT EDGES FROM docs",
        "EXPLAIN SELECT * FROM docs",
        "FLUSH docs",
        "DELETE FROM tags WHERE id = 1",
        "DROP COLLECTION tags",
    ] {
        let ran = execute_query(&db, statement, None, Some(&session));
        assert!(ran.is_ok(), "{statement}: {:#}", ran.unwrap_err());
    }
}

/// The session's `max_results` is the default `LIMIT` of the rows a compound
/// returns, not of those its first operand gives it: `EXCEPT` and `INTERSECT`
/// lost rows to it. A `LIMIT` the user wrote after the last operand stays.
#[test]
fn test_session_max_results_limits_the_rows_of_a_compound() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs(&dir, 5);
    let mut session = SessionSettings::new();
    let rows = |statement: &str, session: &SessionSettings| {
        let result = execute_query(&db, statement, None, Some(session)).expect(statement);
        result.rows
    };
    for statement in [
        "SELECT * FROM docs EXCEPT SELECT * FROM docs WHERE id <= 2",
        "SELECT * FROM docs INTERSECT SELECT * FROM docs WHERE id >= 3",
        "SELECT * FROM docs UNION ALL SELECT * FROM docs",
    ] {
        session.set("max_results", "100").expect("set max_results");
        let mut all = rows(statement, &session);
        session.set("max_results", "2").expect("set max_results");
        all.truncate(2);
        assert_eq!(all.len(), 2, "{statement}");
        assert_eq!(rows(statement, &session), all, "{statement}");
    }
    let limited = "SELECT * FROM docs UNION SELECT * FROM docs LIMIT 4";
    assert_eq!(rows(limited, &session).len(), 4, "{limited}");
}
