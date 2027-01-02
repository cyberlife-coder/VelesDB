use super::*;
use crate::point::Point;
use crate::velesql::Parser;
use crate::DistanceMetric;
use tempfile::tempdir;

// =========================================================================
// execute_query end-to-end
// =========================================================================

#[test]
fn test_execute_query_select_all_returns_inserted_points() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("docs", 4, DistanceMetric::Cosine)
        .unwrap();

    let coll = db.get_vector_collection("docs").unwrap();
    coll.upsert(vec![
        Point::new(
            1,
            vec![1.0, 0.0, 0.0, 0.0],
            Some(serde_json::json!({"title": "alpha"})),
        ),
        Point::new(
            2,
            vec![0.0, 1.0, 0.0, 0.0],
            Some(serde_json::json!({"title": "beta"})),
        ),
    ])
    .unwrap();

    let query = Parser::parse("SELECT * FROM docs").unwrap();
    let results = db
        .execute_query(&query, &std::collections::HashMap::new())
        .unwrap();

    assert_eq!(results.len(), 2);
}

#[test]
fn test_execute_query_with_limit() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("items", 4, DistanceMetric::Cosine)
        .unwrap();

    let coll = db.get_vector_collection("items").unwrap();
    let points: Vec<Point> = (1..=5)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let v = vec![i as f32, 0.0, 0.0, 0.0];
            Point::new(i, v, Some(serde_json::json!({})))
        })
        .collect();
    coll.upsert(points).unwrap();

    let query = Parser::parse("SELECT * FROM items LIMIT 2").unwrap();
    let results = db
        .execute_query(&query, &std::collections::HashMap::new())
        .unwrap();

    assert_eq!(
        results.len(),
        2,
        "LIMIT 2 over 5 inserted points must return exactly 2 rows"
    );
}

#[test]
fn test_execute_query_nonexistent_collection_returns_error() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();

    let query = Parser::parse("SELECT * FROM ghost").unwrap();
    let err = db
        .execute_query(&query, &std::collections::HashMap::new())
        .unwrap_err();

    assert!(matches!(err, crate::Error::CollectionNotFound(_)));
}

#[test]
fn test_execute_query_validation_error_keeps_the_refusal() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection_typed("t", &crate::CollectionType::MetadataOnly)
        .unwrap();
    // Parses fine, but similarity() without a score context (no NEAR / similarity in WHERE)
    // is rejected by QueryValidator -> execute_query keeps its kind and remedy.
    let query = Parser::parse("SELECT similarity() FROM t WHERE name = 'x'").unwrap();
    let err = db
        .execute_query(&query, &std::collections::HashMap::new())
        .unwrap_err();
    let refusal = crate::velesql::QueryValidator::validate(&query).unwrap_err();
    assert_eq!(err.code(), "VELES-010");
    assert_eq!(
        err.to_string(),
        format!("[VELES-010] Query error: {refusal}")
    );
    assert!(matches!(err, crate::Error::InvalidQuery(kept) if kept == refusal));
}

// =========================================================================
// explain_query
// =========================================================================

/// The `EXPLAIN` statement plans a read of a collection: one that does not
/// exist has no plan, and the statement names it as the read itself would.
#[test]
fn test_explain_statement_names_a_missing_collection() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();

    let query = Parser::parse("EXPLAIN SELECT * FROM nope").unwrap();
    let err = db
        .execute_query(&query, &std::collections::HashMap::new())
        .expect_err("no plan for a collection that does not exist");

    assert!(
        matches!(&err, crate::Error::CollectionNotFound(name) if name == "nope"),
        "got {err:?}"
    );
}

/// Every collection the explained read names is resolved, in the order the
/// read resolves them: a JOIN's other side and a set operation's operand, not
/// the `FROM` alone.
#[test]
fn test_explain_names_a_missing_collection_anywhere_in_the_read() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("plans", 4, DistanceMetric::Cosine)
        .unwrap();

    for inner in [
        "SELECT * FROM plans AS p JOIN nope AS n ON p.id = n.id",
        "SELECT * FROM plans UNION SELECT * FROM nope",
        "SELECT * FROM plans UNION SELECT * FROM plans AS p JOIN nope AS n ON p.id = n.id",
    ] {
        let statement = Parser::parse(&format!("EXPLAIN {inner}")).unwrap();
        let err = db
            .execute_query(&statement, &std::collections::HashMap::new())
            .expect_err(inner);
        assert!(
            matches!(&err, crate::Error::CollectionNotFound(name) if name == "nope"),
            "{inner}: got {err:?}"
        );
    }
}

/// The plan API answers as the `EXPLAIN` statement does: REST
/// `/query/explain`, the CLI and Python's `Database.explain` read plans
/// through it.
#[test]
fn test_explain_query_names_a_missing_collection() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();

    let query = Parser::parse("SELECT * FROM nope").unwrap();
    let err = db
        .explain_query(&query)
        .expect_err("no plan for a collection that does not exist");

    assert!(
        matches!(&err, crate::Error::CollectionNotFound(name) if name == "nope"),
        "got {err:?}"
    );
}

/// A `MATCH` reads its target and each `@collection` a node names: a plan
/// for one that does not exist is refused as the traversal would be.
#[test]
fn test_explain_query_names_a_missing_match_collection() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("plans", 4, DistanceMetric::Cosine)
        .unwrap();

    for (statement, target) in [
        ("MATCH (a)-[:KNOWS]->(b) RETURN b LIMIT 5", "nope"),
        (
            "MATCH (a)-[:KNOWS]->(b:Person@nope) RETURN b LIMIT 5",
            "plans",
        ),
    ] {
        let query = Parser::parse(statement).unwrap();
        let params = std::collections::HashMap::from([(
            "_collection".to_string(),
            serde_json::json!(target),
        )]);
        let err = db
            .explain_query_with_params(&query, &params)
            .expect_err(statement);
        assert!(
            matches!(&err, crate::Error::CollectionNotFound(name) if name == "nope"),
            "{statement}: got {err:?}"
        );
    }
}

/// `SELECT EDGES` is a read the gate decides for a plan too: its collection
/// is resolved like any other the plan would read.
#[test]
fn test_explain_query_names_a_missing_select_edges_collection() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();

    let query = Parser::parse("SELECT EDGES FROM nope").unwrap();
    let err = db
        .explain_query(&query)
        .expect_err("no plan for a collection that does not exist");

    assert!(
        matches!(&err, crate::Error::CollectionNotFound(name) if name == "nope"),
        "got {err:?}"
    );
}

/// A scalar subquery is a read of its own, run before the statement that
/// carries it is planned: a plan-only `EXPLAIN` does not run it, but
/// refuses it when its collection does not exist, as the read does
/// (`Query::ensure_reads_exist`, every collection the gate decides).
#[test]
fn test_explain_query_refuses_a_scalar_subquery_reading_no_collection() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("plans", 4, DistanceMetric::Cosine)
        .unwrap();

    let query =
        Parser::parse("SELECT * FROM plans WHERE price > (SELECT AVG(price) FROM nope)").unwrap();

    let planned = db.explain_query(&query).expect_err("the plan refuses it");
    assert!(matches!(&planned, crate::Error::CollectionNotFound(name) if name == "nope"));
    let err = db
        .execute_query(&query, &std::collections::HashMap::new())
        .expect_err("the read runs the subquery");
    assert!(
        matches!(&err, crate::Error::CollectionNotFound(name) if name == "nope"),
        "got {err:?}"
    );
}

/// A `MATCH` that names no target is planned all the same, where the
/// database-level read refuses it for want of one: the plan has no target
/// to resolve. A `@collection` it names is resolved like any other source.
#[test]
fn test_explain_query_plans_a_match_that_names_no_target() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let no_params = std::collections::HashMap::new();

    let query = Parser::parse("MATCH (a)-[:KNOWS]->(b) RETURN b LIMIT 5").unwrap();
    db.explain_query(&query)
        .expect("the plan of a MATCH with no target");
    let err = db
        .execute_query(&query, &no_params)
        .expect_err("the read needs a target");
    assert!(
        matches!(&err, crate::Error::Query(message)
            if message.contains("MATCH query requires a target collection")),
        "got {err:?}"
    );

    let query = Parser::parse("MATCH (a)-[:KNOWS]->(b:Person@nope) RETURN b LIMIT 5").unwrap();
    let err = db
        .explain_query(&query)
        .expect_err("a source that does not exist");
    assert!(
        matches!(&err, crate::Error::CollectionNotFound(name) if name == "nope"),
        "got {err:?}"
    );
}

#[test]
fn test_explain_query_returns_valid_plan() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("plans", 4, DistanceMetric::Cosine)
        .unwrap();

    let query = Parser::parse("SELECT * FROM plans").unwrap();
    let plan = db.explain_query(&query).unwrap();

    // First call is a cache miss.
    assert_eq!(plan.cache_hit, Some(false));
    assert_eq!(plan.plan_reuse_count, Some(0));
}

#[test]
fn test_explain_query_cache_hit_after_execute() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("cached", 4, DistanceMetric::Cosine)
        .unwrap();

    let query = Parser::parse("SELECT * FROM cached").unwrap();

    // execute_query populates the cache on miss.
    db.execute_query(&query, &std::collections::HashMap::new())
        .unwrap();

    // explain_query should now report a cache hit.
    let plan = db.explain_query(&query).unwrap();
    assert_eq!(plan.cache_hit, Some(true));
}

// =========================================================================
// DML: INSERT / UPDATE via execute_query
// =========================================================================

#[test]
fn test_execute_query_insert_into_metadata_collection() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection_typed("items", &crate::CollectionType::MetadataOnly)
        .unwrap();

    let query =
        Parser::parse("INSERT INTO items (id, tag, score) VALUES (1, 'hello', 42.0)").unwrap();
    let results = db
        .execute_query(&query, &std::collections::HashMap::new())
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].point.id, 1);
    let payload = results[0].point.payload.as_ref().unwrap();
    assert_eq!(payload["tag"], serde_json::json!("hello"));
}

#[test]
fn test_execute_query_update_modifies_payload() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection_typed("items", &crate::CollectionType::MetadataOnly)
        .unwrap();

    let coll = db.get_metadata_collection("items").unwrap();
    coll.upsert_metadata(vec![Point::metadata_only(
        1,
        serde_json::json!({"status": "draft", "count": 0}),
    )])
    .unwrap();

    let query = Parser::parse("UPDATE items SET status = 'published' WHERE id = 1").unwrap();
    let results = db
        .execute_query(&query, &std::collections::HashMap::new())
        .unwrap();
    assert_eq!(results.len(), 1);

    let updated = coll
        .get(&[1])
        .expect("test: read")
        .into_iter()
        .flatten()
        .next()
        .unwrap();
    let payload = updated.payload.unwrap();
    assert_eq!(payload["status"], serde_json::json!("published"));
    // Unmodified fields are preserved.
    assert_eq!(payload["count"], serde_json::json!(0));
}

/// The ids `SPARSE_NEAR {7: 1.0}` returns from `table`.
fn sparse_near_ids(db: &Database, table: &str) -> Vec<u64> {
    let query = Parser::parse(&format!(
        "SELECT * FROM {table} WHERE vector SPARSE_NEAR {{7: 1.0}} LIMIT 5"
    ))
    .unwrap();
    db.execute_query(&query, &std::collections::HashMap::new())
        .unwrap()
        .iter()
        .map(|result| result.point.id)
        .collect()
}

/// An UPDATE rewrites the rows it read, and a read returns no sparse
/// vectors: it used to upsert them back, which dropped the sparse vectors
/// of every row it touched — `SPARSE_NEAR` no longer found them. It keeps
/// them now, on a vector collection, a metadata collection and a graph.
#[test]
fn test_execute_query_update_keeps_sparse_vectors() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("docs", 2, DistanceMetric::Cosine)
        .unwrap();
    db.create_collection_typed("notes", &crate::CollectionType::MetadataOnly)
        .unwrap();
    db.create_collection_typed(
        "nodes",
        &crate::CollectionType::Graph {
            dimension: Some(2),
            metric: DistanceMetric::Cosine,
            schema: crate::collection::GraphSchema::schemaless(),
        },
    )
    .unwrap();
    let sparse = crate::index::sparse::SparseVector::new(vec![(7, 1.0)]);
    let tables = [
        ("docs", vec![1.0, 0.0]),
        ("notes", vec![]),
        ("nodes", vec![]),
    ];
    for (table, vector) in tables {
        db.get_any_collection(table)
            .unwrap()
            .upsert(vec![Point::with_sparse(
                1,
                vector,
                Some(serde_json::json!({"status": "draft"})),
                Some(std::collections::BTreeMap::from([(
                    String::new(),
                    sparse.clone(),
                )])),
            )])
            .unwrap();
        assert_eq!(sparse_near_ids(&db, table), vec![1], "{table}: seeded");

        let update = format!("UPDATE {table} SET status = 'published' WHERE id = 1");
        let updated = db
            .execute_query(
                &Parser::parse(&update).unwrap(),
                &std::collections::HashMap::new(),
            )
            .unwrap();
        assert_eq!(updated.len(), 1, "{table}");
        assert_eq!(
            updated[0].point.payload.as_ref().unwrap()["status"],
            serde_json::json!("published"),
            "{table}"
        );
        assert_eq!(sparse_near_ids(&db, table), vec![1], "{table}: updated");
    }
}

// =========================================================================
// Schema version interaction with plan cache
// =========================================================================

#[test]
fn test_schema_version_increments_on_create_and_delete() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let v0 = db.schema_version();

    db.create_collection("a", 4, DistanceMetric::Cosine)
        .unwrap();
    let v1 = db.schema_version();
    assert!(v1 > v0, "schema_version should increment after create");

    db.delete_collection("a").unwrap();
    let v2 = db.schema_version();
    assert!(v2 > v1, "schema_version should increment after delete");
}

// =========================================================================
// join_row_budget: LIMIT must NOT bound joined INPUT rows for shapes where
// downstream stages aggregate/dedup/reorder (GROUP BY / HAVING / DISTINCT /
// ORDER BY). SQL LIMIT bounds output groups/rows, not input rows.
// =========================================================================

use crate::collection::search::query::JOIN_ROW_CEILING;

fn select_of(sql: &str) -> crate::velesql::SelectStatement {
    Parser::parse(sql).unwrap().select
}

#[test]
fn test_join_row_budget_plain_limit_uses_limit() {
    // No GROUP BY / DISTINCT / HAVING / ORDER BY: LIMIT bounds input rows.
    let select = select_of("SELECT d.id FROM docs AS d JOIN meta AS m ON d.id = m.id LIMIT 5");
    let budget = Database::join_row_budget(&select, &[]);
    assert_eq!(budget, 5);
}

#[test]
fn test_join_row_budget_group_by_uses_ceiling() {
    // GROUP BY ... LIMIT n bounds GROUPS, not input rows: must NOT truncate to n.
    let select = select_of(
        "SELECT m.tag FROM docs AS d JOIN meta AS m ON d.id = m.id GROUP BY m.tag LIMIT 2",
    );
    let budget = Database::join_row_budget(&select, &[]);
    assert_eq!(budget, JOIN_ROW_CEILING);
}

#[test]
fn test_join_row_budget_distinct_uses_ceiling() {
    // DISTINCT dedups output rows: LIMIT must not truncate the join input.
    let select =
        select_of("SELECT DISTINCT m.tag FROM docs AS d JOIN meta AS m ON d.id = m.id LIMIT 2");
    let budget = Database::join_row_budget(&select, &[]);
    assert_eq!(budget, JOIN_ROW_CEILING);
}

#[test]
fn test_join_row_budget_window_reads_the_partition_before_limit() {
    let select = select_of(
        "SELECT d.id, ROW_NUMBER() OVER (ORDER BY m.tag DESC) AS r \
         FROM docs d LEFT JOIN meta m ON d.id=m.id LIMIT 1",
    );
    assert_eq!(Database::join_row_budget(&select, &[]), JOIN_ROW_CEILING);
}

#[test]
fn test_join_row_budget_order_by_uses_ceiling() {
    // ORDER BY can reorder past the window: still falls back to the ceiling.
    let select =
        select_of("SELECT d.id FROM docs AS d JOIN meta AS m ON d.id = m.id ORDER BY d.id LIMIT 3");
    let budget = Database::join_row_budget(&select, &[]);
    assert_eq!(budget, JOIN_ROW_CEILING);
}

// =========================================================================
// Database::execute_aggregate (single-source aggregation entry)
// =========================================================================

/// `Database::execute_aggregate` reads its target from the query's `FROM`
/// alone: `_collection` addresses a top-level MATCH
/// (`velesql::collection_target`), so an aggregate AST without `FROM` — one
/// the grammar never builds — is refused as naming no collection, whatever
/// `_collection` says.
#[test]
fn test_execute_aggregate_is_not_addressed_by_the_collection_param() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("orders", 2, DistanceMetric::Cosine)
        .unwrap();

    let mut query =
        Parser::parse("SELECT category, COUNT(*) AS n FROM orders GROUP BY category").unwrap();
    query.select.from = String::new();
    let params = std::collections::HashMap::from([(
        crate::velesql::COLLECTION_PARAM.to_string(),
        serde_json::Value::String("orders".to_string()),
    )]);

    let err = db.execute_aggregate(&query, &params).unwrap_err();
    assert_eq!(err.code(), "VELES-010", "{err}");
    assert!(
        err.to_string().contains("requires a target collection"),
        "{err}"
    );
}

/// `Database::execute_aggregate` surfaces a `CollectionNotFound` error for an
/// unresolved target rather than silently returning an empty result.
#[test]
fn test_execute_aggregate_unknown_collection_errors() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let query = Parser::parse("SELECT COUNT(*) AS n FROM ghost").unwrap();
    let params = std::collections::HashMap::new();
    let err = db.execute_aggregate(&query, &params).unwrap_err();
    assert!(
        matches!(err, crate::Error::CollectionNotFound(_)),
        "expected CollectionNotFound, got {err:?}"
    );
}

// =========================================================================
// Read-gate zero-overhead guard (Requirement 8.2 — Quality Bar Gate 2).
//
// Gate 2 requires search p50 ≤ 450 µs to be preserved once the control-plane
// read hook is wired. The wall-clock p50 contract itself is enforced by the
// `Perf Gate (E2E)` workflow (`.github/workflows/perf-gate-e2e.yml`), which
// runs `benchmarks/velesdb_benchmark.py` and gates p50 on the reference
// machine. Wall-clock thresholds are flaky inside the unit suite, so here we
// pin the *structural* invariant the latency claim rests on: when no observer
// is registered, the read gate is a single `Option` presence check that
// returns `Cow::Borrowed` pointing at the caller's own query — no clone, no
// allocation, no observer call. This is the "no measurable overhead" half of
// the gate, asserted deterministically and CI-safe.
// =========================================================================

/// Allow-all observer used to prove the `AccessDecision::Allow` read-path arm
/// also borrows (no query clone) rather than reallocating.
struct AllowAllObserver;
impl crate::observer::DatabaseObserver for AllowAllObserver {}

#[test]
fn test_read_gate_no_observer_is_borrowed_single_pointer_check() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection("docs", 4, DistanceMetric::Cosine)
        .unwrap();

    let query = Parser::parse("SELECT * FROM docs WHERE title = 'alpha'").unwrap();
    let params = std::collections::HashMap::new();
    let decisions = crate::database::read_authorization::GateDecisions::default();
    let gated = db
        .read_gate_cow_for_test(&query, &params, &decisions)
        .unwrap();

    // No observer ⇒ the gate must borrow, never clone.
    assert!(
        matches!(gated, std::borrow::Cow::Borrowed(_)),
        "no-observer read gate must return Cow::Borrowed (no query clone)"
    );
    // Single pointer check: the borrowed query is the *same object* as the
    // input, proving no clone/allocation occurred on the fast path.
    assert!(
        std::ptr::eq(&raw const *gated, &raw const query),
        "no-observer read gate must return the caller's own query by reference"
    );
}

#[test]
fn test_read_gate_allow_observer_is_borrowed_no_clone() {
    let dir = tempdir().unwrap();
    let observer: std::sync::Arc<dyn crate::observer::DatabaseObserver> =
        std::sync::Arc::new(AllowAllObserver);
    let db = Database::open_with_observer(dir.path(), observer).unwrap();
    db.create_collection("docs", 4, DistanceMetric::Cosine)
        .unwrap();

    let query = Parser::parse("SELECT * FROM docs").unwrap();
    let params = std::collections::HashMap::new();
    let decisions = crate::database::read_authorization::GateDecisions::default();
    let gated = db
        .read_gate_cow_for_test(&query, &params, &decisions)
        .unwrap();

    // Allow decision ⇒ borrowed, unmodified query (Requirement 1.6): the only
    // arm that clones is AllowWithScope, so the common allow path stays
    // zero-copy and preserves the p50 latency budget.
    assert!(
        matches!(gated, std::borrow::Cow::Borrowed(_)),
        "Allow-returning observer must keep the read gate borrowed (no clone)"
    );
    assert!(
        std::ptr::eq(&raw const *gated, &raw const query),
        "Allow read path must return the caller's own query by reference"
    );
}

// =========================================================================
// gated_search — the non-VelesQL read gate (REST /search, memory recall).
// Proves the read-path governance gap (CORE-1/CORE-2) is closed: a Deny
// observer fails the raw search closed with zero results, an Allow observer
// runs it, and the no-observer path stays a plain search.
// =========================================================================

/// Denies every read request — models an out-of-tenant / unauthorized principal.
struct DenyObserver;
impl crate::observer::DatabaseObserver for DenyObserver {
    fn on_query_request(
        &self,
        _ctx: &crate::observer::QueryAccessContext,
    ) -> crate::Result<crate::observer::AccessDecision> {
        Ok(crate::observer::AccessDecision::Deny(crate::Error::Config(
            "read denied by policy".to_string(),
        )))
    }
}

fn seed_docs(db: &Database) {
    db.create_collection("docs", 4, DistanceMetric::Cosine)
        .unwrap();
    let coll = db.get_vector_collection("docs").unwrap();
    coll.upsert(vec![
        Point::new(
            1,
            vec![1.0, 0.0, 0.0, 0.0],
            Some(serde_json::json!({"title": "alpha"})),
        ),
        Point::new(
            2,
            vec![0.0, 1.0, 0.0, 0.0],
            Some(serde_json::json!({"title": "beta"})),
        ),
    ])
    .unwrap();
}

#[test]
fn test_gated_search_deny_fails_closed_with_zero_results() {
    let dir = tempdir().unwrap();
    let observer: std::sync::Arc<dyn crate::observer::DatabaseObserver> =
        std::sync::Arc::new(DenyObserver);
    let db = Database::open_with_observer(dir.path(), observer).unwrap();
    seed_docs(&db);

    let q = vec![1.0, 0.0, 0.0, 0.0];
    let res = db.gated_search(
        "docs",
        Some("mallory"),
        None,
        GatedRead::Dense {
            query: &q,
            k: 2,
            ef: None,
            quality: None,
            filter: None,
        },
    );
    // A denied read must NOT reach the data plane: error out, zero results.
    assert!(
        res.is_err(),
        "Deny observer must make gated_search fail closed (no results leaked)"
    );
}

#[test]
fn test_gated_search_allow_returns_results() {
    let dir = tempdir().unwrap();
    let observer: std::sync::Arc<dyn crate::observer::DatabaseObserver> =
        std::sync::Arc::new(AllowAllObserver);
    let db = Database::open_with_observer(dir.path(), observer).unwrap();
    seed_docs(&db);

    let q = vec![1.0, 0.0, 0.0, 0.0];
    let res = db
        .gated_search(
            "docs",
            Some("alice"),
            None,
            GatedRead::Dense {
                query: &q,
                k: 2,
                ef: None,
                quality: None,
                filter: None,
            },
        )
        .unwrap();
    assert!(
        !res.is_empty(),
        "Allow observer must let the search return neighbours"
    );
}

#[test]
fn test_gated_search_no_observer_runs_search() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_docs(&db);

    let q = vec![1.0, 0.0, 0.0, 0.0];
    let res = db
        .gated_search(
            "docs",
            None,
            None,
            GatedRead::Dense {
                query: &q,
                k: 2,
                ef: None,
                quality: None,
                filter: None,
            },
        )
        .unwrap();
    // No observer ⇒ zero-overhead allow ⇒ plain search results.
    assert_eq!(res.len(), 2);
}

/// CORE-6: `EXPLAIN ANALYZE MATCH` routes through `execute_query_counted` →
/// `execute_match_routed`, which historically skipped the read gate that the
/// non-EXPLAIN path applies in `execute_query`. With identical setup an Allow
/// observer lets the analyzed MATCH run while a Deny observer refuses it, so the
/// gate — not some setup error — is provably what blocks the read.
#[test]
fn test_explain_analyze_match_is_gated() {
    fn setup(
        observer: std::sync::Arc<dyn crate::observer::DatabaseObserver>,
    ) -> (tempfile::TempDir, Database) {
        let dir = tempdir().unwrap();
        let db = Database::open_with_observer(dir.path(), observer).unwrap();
        db.create_collection("docs", 2, DistanceMetric::Cosine)
            .unwrap();
        let coll = db.get_vector_collection("docs").unwrap();
        coll.upsert(vec![
            Point::new(
                1,
                vec![1.0, 0.0],
                Some(serde_json::json!({"_labels": ["Doc"], "name": "Alice"})),
            ),
            Point::new(
                2,
                vec![1.0, 0.0],
                Some(serde_json::json!({"_labels": ["Doc"], "name": "Bob"})),
            ),
        ])
        .unwrap();
        (dir, db)
    }

    let query = Parser::parse("MATCH (d:Doc) RETURN d.name LIMIT 5").unwrap();
    let mut params = std::collections::HashMap::new();
    params.insert("_collection".to_string(), serde_json::json!("docs"));

    // Allow: the analyzed MATCH executes and yields an ExplainOutput.
    let (_d1, allow_db) = setup(std::sync::Arc::new(AllowAllObserver));
    let allowed = allow_db.explain_analyze_query(&query, &params);
    assert!(
        allowed.is_ok(),
        "AllowAll observer must let EXPLAIN ANALYZE MATCH run: {allowed:?}"
    );

    // Deny: the read gate refuses it (CORE-6) rather than letting it bypass.
    let (_d2, deny_db) = setup(std::sync::Arc::new(DenyObserver));
    let denied = deny_db.explain_analyze_query(&query, &params);
    assert!(
        denied.is_err(),
        "Deny observer must refuse EXPLAIN ANALYZE MATCH — no gate bypass"
    );
}
