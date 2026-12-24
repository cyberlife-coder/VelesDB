//! Tests for the JOIN-side points cache (CACHE-03).
//!
//! The cache contract: cached points are reused only while the collection's
//! `(schema_version, write_generation)` stamp is unchanged and none of them
//! has expired; any mutation, a drop/recreate under the same name, or a
//! reached expiry must force a rebuild (lazy expiry does not bump
//! `write_generation`).

use super::*;
use crate::point::Point;
use crate::velesql::JoinSide;
use crate::DistanceMetric;
use tempfile::tempdir;

fn open_db_with_collection(dir: &std::path::Path) -> Database {
    let db = Database::open(dir).unwrap();
    db.create_collection("orders", 4, DistanceMetric::Cosine)
        .unwrap();
    upsert_order(&db, 1, "a");
    db
}

fn upsert_order(db: &Database, id: u64, sku: &str) {
    let coll = db.resolve_collection("orders").unwrap();
    coll.upsert([Point::new(
        id,
        vec![0.0, 1.0, 0.0, 0.0],
        Some(serde_json::json!({ "sku": sku })),
    )])
    .unwrap();
}

fn cached_store(db: &Database) -> std::sync::Arc<JoinSide> {
    let coll = db.resolve_collection("orders").unwrap();
    db.cached_join_points("orders", &coll, crate::collection::expiry::now_unix_secs())
}

fn ids(side: &JoinSide) -> Vec<u64> {
    side.points().iter().map(|p| p.id).collect()
}

#[test]
fn unchanged_collection_reuses_the_cached_store() {
    let dir = tempdir().unwrap();
    let db = open_db_with_collection(dir.path());

    let first = cached_store(&db);
    let second = cached_store(&db);
    assert!(
        std::sync::Arc::ptr_eq(&first, &second),
        "two joins without any mutation must share the same cached store"
    );
}

#[test]
fn upsert_invalidates_the_cached_store() {
    let dir = tempdir().unwrap();
    let db = open_db_with_collection(dir.path());

    let first = cached_store(&db);
    upsert_order(&db, 2, "b");
    let second = cached_store(&db);
    assert!(
        !std::sync::Arc::ptr_eq(&first, &second),
        "an upsert bumps write_generation and must force a rebuild"
    );
    assert_eq!(ids(&second), [1, 2]);
}

#[test]
fn delete_and_recreate_never_serves_the_old_store() {
    let dir = tempdir().unwrap();
    let db = open_db_with_collection(dir.path());

    let first = cached_store(&db);
    db.delete_collection("orders").unwrap();
    assert!(
        !db.join_store_cache.read().contains_key("orders"),
        "delete_collection must purge the cache entry eagerly"
    );

    db.create_collection("orders", 4, DistanceMetric::Cosine)
        .unwrap();
    upsert_order(&db, 9, "z");
    let second = cached_store(&db);
    assert!(
        !std::sync::Arc::ptr_eq(&first, &second),
        "a recreated collection must never reuse the deleted collection's store"
    );
    assert_eq!(ids(&second), [9]);
}

/// GIVEN points that expire at two instants, and one that never does
/// WHEN a join reads them again before, at and after the first instant
/// THEN one copy serves until it, and none from it on: the expiry of the
/// point itself decides, `<=` included.
#[test]
fn expiring_points_are_cached_until_the_first_one_expires() {
    let dir = tempdir().unwrap();
    let db = open_db_with_collection(dir.path());
    let coll = db.resolve_collection("orders").unwrap();
    let first_expiry = 4_000_000_000_u64;
    let expiring = [(2, first_expiry + 60), (3, first_expiry)].map(|(id, at)| {
        let payload = serde_json::json!({ crate::collection::expiry::EXPIRES_AT_KEY: at });
        Point::new(id, vec![1.0, 0.0, 0.0, 0.0], Some(payload))
    });
    coll.upsert(expiring.clone()).unwrap();

    let read_at = |now| db.cached_join_points("orders", &coll, now);
    let cached = cached_store(&db);
    assert_eq!(ids(&cached), [1, 2, 3]);
    for (now, serves) in [
        (0, true),
        (first_expiry - 1, true),
        (first_expiry, false),
        (first_expiry + 1, false),
    ] {
        let read = read_at(now);
        let reused = std::sync::Arc::ptr_eq(&read, &cached);
        assert_eq!(reused, serves, "read at {now}");
        let expired =
            crate::collection::expiry::is_payload_expired(expiring[1].payload.as_ref(), now);
        assert_eq!(expired, !serves, "the point itself at {now}");
    }
}

/// GIVEN a joined point that expires while its side is cached
/// WHEN the JOIN runs before and after
/// THEN the second run does not return it.
#[test]
fn a_join_stops_returning_a_point_that_expired_in_the_cache() {
    let dir = tempdir().unwrap();
    let db = open_db_with_collection(dir.path());
    let coll = db.resolve_collection("orders").unwrap();
    let soon = crate::collection::expiry::now_unix_secs() + 3;
    let payload = serde_json::json!({
        "sku": "a", crate::collection::expiry::EXPIRES_AT_KEY: soon,
    });
    coll.upsert([Point::new(2, vec![1.0, 0.0, 0.0, 0.0], Some(payload))])
        .unwrap();
    let joined = || {
        let sql = "SELECT * FROM orders o JOIN orders p ON o.sku = p.sku WHERE o.id = 1";
        let rows = run_sql(&db, sql).unwrap();
        rows.len()
    };
    let before = joined();
    if crate::collection::expiry::now_unix_secs() < soon {
        assert_eq!(before, 2);
        assert!(db.join_store_cache.read().contains_key("orders"));
    }
    while crate::collection::expiry::now_unix_secs() < soon {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(joined(), 1);
}

/// GIVEN a chain whose last join is on the `id` of an earlier side
/// WHEN it runs
/// THEN it reads the points those rows name, whichever side it is, and not
/// the whole side; a qualifier that names no side is a payload path, whose
/// value may equal an id without being one, so that side is read whole.
#[test]
fn a_join_on_the_id_of_an_earlier_side_reads_the_points_it_names() {
    for (on, whole) in [
        ("a.id = c.id", false),
        ("b.id = c.id", false),
        ("meta.id = c.id", true),
    ] {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        for name in ["a", "b", "c"] {
            db.create_metadata_collection(name).unwrap();
            let points = (1..=3u32).map(|id| {
                let meta = serde_json::json!({ "id": f64::from(id) });
                let payload = serde_json::json!({ "k": 4 - id, "meta": meta });
                Point::metadata_only(u64::from(id), payload)
            });
            let collection = db.get_metadata_collection(name).unwrap();
            collection.upsert(points).unwrap();
        }
        let sql = format!("SELECT * FROM a JOIN b ON a.k = b.id JOIN c ON {on} WHERE a.id < 3");
        let rows = run_sql(&db, &sql).unwrap();
        let id = |row: &crate::SearchResult, side: &str| {
            row.point.payload.as_ref().unwrap()[side]["id"].as_u64()
        };
        let mut read: Vec<_> = rows
            .iter()
            .map(|row| (id(row, "a"), id(row, "c")))
            .collect();
        read.sort_unstable();
        let named = |a: u64| if on.starts_with("a.") { a } else { 4 - a };
        assert_eq!(read, [1, 2].map(|a| (Some(a), Some(named(a)))), "{on}");
        let cached = db.join_store_cache.read().contains_key("c");
        assert_eq!(cached, whole, "{on}: whether the whole side was read");
    }
}

// =========================================================================
// Indexed non-PK JOIN — served from a secondary index, no ColumnStore
// =========================================================================

fn run_sql(db: &Database, sql: &str) -> crate::Result<Vec<crate::SearchResult>> {
    let query =
        crate::velesql::Parser::parse(sql).map_err(|e| crate::Error::Query(e.to_string()))?;
    db.execute_query(&query, &std::collections::HashMap::new())
}

/// `products(id, sku) JOIN inventory ON inventory.sku = products.sku`, with
/// a secondary index on `inventory.sku`. One product sku matches TWO inventory
/// rows — a shape the PK-only path cannot express.
fn seed_indexed_join_fixtures(db: &Database) {
    db.create_collection("products", 4, DistanceMetric::Cosine)
        .unwrap();
    db.create_collection("inventory", 4, DistanceMetric::Cosine)
        .unwrap();
    let products = db.resolve_collection("products").unwrap();
    products
        .upsert([
            Point::new(
                1,
                vec![1.0, 0.0, 0.0, 0.0],
                Some(serde_json::json!({"sku": "a"})),
            ),
            Point::new(
                2,
                vec![0.0, 1.0, 0.0, 0.0],
                Some(serde_json::json!({"sku": "zz"})),
            ),
        ])
        .unwrap();
    let inventory = db.resolve_collection("inventory").unwrap();
    inventory
        .upsert([
            Point::new(
                10,
                vec![0.0; 4],
                Some(serde_json::json!({"sku": "a", "wh": "paris"})),
            ),
            Point::new(
                11,
                vec![0.0; 4],
                Some(serde_json::json!({"sku": "a", "wh": "lyon"})),
            ),
            Point::new(
                12,
                vec![0.0; 4],
                Some(serde_json::json!({"sku": "b", "wh": "nice"})),
            ),
        ])
        .unwrap();
    inventory.create_index("sku").unwrap();
}

#[test]
fn joined_aggregates_charge_the_scalar_or_the_returned_groups() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);
    let run = |columns: &str, tail: &str| {
        let sql =
            format!("SELECT {columns} FROM products p JOIN inventory i ON i.sku = p.sku {tail}");
        let query = crate::velesql::Parser::parse(&sql).unwrap();
        db.execute_aggregate(&query, &std::collections::HashMap::new())
    };
    let scalar = "COUNT(*) AS n";
    let groups = "i.wh, COUNT(*) AS n";
    let two = "WHERE p.id = 1 GROUP BY i.wh";
    assert_eq!(run(groups, two).unwrap().as_array().unwrap().len(), 2);
    db.update_guardrails(&crate::guardrails::QueryLimits::new().with_max_cardinality(1));
    assert_eq!(run(scalar, "").unwrap()["n"], 2);
    assert_eq!(
        run(groups, "GROUP BY i.wh ORDER BY i.wh LIMIT 1 OFFSET 1")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        run(groups, two),
        Err(crate::Error::GuardRail {
            kind: crate::error::GuardRailKind::Cardinality,
            ..
        })
    ));
    db.update_guardrails(&crate::guardrails::QueryLimits::new().with_max_cardinality(0));
    assert_eq!(
        run(groups, "WHERE p.id = 99 GROUP BY i.wh").unwrap(),
        serde_json::json!([])
    );
    assert!(matches!(
        run(scalar, "WHERE p.id = 99"),
        Err(crate::Error::GuardRail {
            kind: crate::error::GuardRailKind::Cardinality,
            ..
        })
    ));
}

#[test]
fn joined_window_charges_the_returned_page() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);
    db.update_guardrails(&crate::guardrails::QueryLimits::new().with_max_cardinality(1));
    let sql = "SELECT i.id AS child, ROW_NUMBER() OVER (ORDER BY i.id) AS rn FROM products p \
               JOIN inventory i ON i.sku = p.sku ORDER BY i.id DESC LIMIT 1";
    let rows = run_sql(&db, sql).expect("two inputs can supply a one-row window");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].point.payload.as_ref().unwrap()["rn"], 2);
}

#[test]
fn joined_window_counts_every_returned_child_of_one_base_row() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);
    let sql = "SELECT i.id AS child, ROW_NUMBER() OVER (ORDER BY i.id) AS rn FROM products p \
               JOIN inventory i ON i.sku = p.sku WHERE p.id = 1 ORDER BY i.id LIMIT 2";
    assert_eq!(run_sql(&db, sql).unwrap().len(), 2);
    db.update_guardrails(&crate::guardrails::QueryLimits::new().with_max_cardinality(1));
    let products = db.resolve_collection("products").unwrap();
    let breaker = &products.guard_rails().circuit_breaker;
    breaker.reconfigure(2, 60);
    breaker.record_failure();
    assert!(matches!(
        run_sql(&db, sql),
        Err(crate::Error::GuardRail {
            kind: crate::error::GuardRailKind::Cardinality,
            ..
        })
    ));
    breaker.record_failure();
    assert!(
        matches!(
            run_sql(&db, "SELECT * FROM products LIMIT 1"),
            Err(crate::Error::GuardRail {
                kind: crate::error::GuardRailKind::CircuitOpen,
                ..
            })
        ),
        "a refused joined page must preserve the previous failure"
    );
}

#[test]
fn joined_cardinality_observes_the_deployment_page() {
    let dir = tempdir().unwrap();
    let mut config = crate::config::VelesConfig::default();
    config.search.max_results = 1;
    let db = Database::open_with_config(dir.path(), config).unwrap();
    seed_indexed_join_fixtures(&db);
    db.update_guardrails(&crate::guardrails::QueryLimits::new().with_max_cardinality(1));
    let sql = "SELECT i.id AS child, ROW_NUMBER() OVER (ORDER BY i.id) AS rn FROM products p \
               JOIN inventory i ON i.sku = p.sku WHERE p.id = 1 ORDER BY i.id DESC LIMIT 2";
    let rows = run_sql(&db, sql).expect("the deployment returns one joined row");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].point.payload.as_ref().unwrap()["rn"], 2);
}

#[test]
fn joined_operand_cardinality_observes_the_compound_page() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);
    let arm = "SELECT i.id AS child, ROW_NUMBER() OVER (ORDER BY i.id) AS rn FROM products p \
               JOIN inventory i ON i.sku = p.sku WHERE p.id = 1";
    let run = |limit| {
        run_sql(
            &db,
            &format!("{arm} UNION ALL {arm} ORDER BY child DESC LIMIT {limit}"),
        )
    };
    assert_eq!(run(4).unwrap().len(), 4);
    db.update_guardrails(&crate::guardrails::QueryLimits::new().with_max_cardinality(1));
    assert_eq!(
        run(1).expect("the compound returns one joined row").len(),
        1
    );
    assert!(matches!(
        run(2),
        Err(crate::Error::GuardRail {
            kind: crate::error::GuardRailKind::Cardinality,
            ..
        })
    ));
}

#[test]
fn a_later_operand_on_the_same_collection_keeps_its_client_timeout() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);
    let products = db.resolve_collection("products").unwrap();
    let _clock = crate::guardrails::QueryClockSkewGuard::activate(products.guard_rails(), 10);
    let sql = "SELECT p.id FROM products p JOIN inventory i ON i.sku = p.sku \
               UNION ALL SELECT id FROM products LIMIT 2";
    assert_eq!(run_sql(&db, sql).unwrap().len(), 2);
    assert!(matches!(
        run_sql(&db, &format!("{sql} WITH (timeout_ms=1)")),
        Err(crate::Error::GuardRail {
            kind: crate::error::GuardRailKind::Timeout(crate::error::TimeoutBudget::Client),
            ..
        })
    ));
}

#[test]
fn the_second_collection_records_its_successful_compound_read() {
    use crate::guardrails::CircuitState;
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);
    let inventory = db.resolve_collection("inventory").unwrap();
    let breaker = &inventory.guard_rails().circuit_breaker;
    breaker.reconfigure(1, 0);
    breaker.record_failure();
    assert_eq!(breaker.state(), CircuitState::Open);
    let sql = "SELECT p.id FROM products p JOIN inventory i ON i.sku = p.sku \
               UNION ALL SELECT id FROM inventory LIMIT 2";
    assert_eq!(run_sql(&db, sql).unwrap().len(), 2);
    assert_eq!(breaker.state(), CircuitState::Closed);
}

#[test]
fn indexed_inner_join_emits_one_row_per_match() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);

    let rows = run_sql(
        &db,
        "SELECT * FROM products JOIN inventory ON inventory.sku = products.sku LIMIT 10",
    )
    .unwrap();
    // sku "a" matches two inventory rows; sku "zz" matches none (INNER drops it).
    assert_eq!(rows.len(), 2, "one merged row per indexed match");
    let mut warehouses: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.point
                .payload
                .as_ref()?
                .get("wh")?
                .as_str()
                .map(String::from)
        })
        .collect();
    warehouses.sort();
    assert_eq!(warehouses, ["lyon", "paris"]);
}

#[test]
fn indexed_left_join_keeps_unmatched_left_rows() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);

    let rows = run_sql(
        &db,
        "SELECT * FROM products LEFT JOIN inventory ON inventory.sku = products.sku LIMIT 10",
    )
    .unwrap();
    // Two matches for "a", then "zz" without one: every inventory column null.
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|r| {
        let p = r.point.payload.as_ref().unwrap();
        p["products"]["sku"] == "zz" && ["sku", "wh"].iter().all(|c| p[c].is_null())
    }));
}

/// A non-PK join column WITHOUT a secondary index runs the generic hash
/// join (D014): `products.sku` carries no index, and each inventory row
/// pairs with the product of its sku.
#[test]
fn unindexed_non_pk_join_column_runs_the_hash_join() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);

    let rows = run_sql(
        &db,
        "SELECT * FROM inventory JOIN products ON inventory.sku = products.sku \
         ORDER BY inventory.id ASC LIMIT 10",
    )
    .unwrap();
    let pairs: Vec<(u64, Option<u64>)> = rows
        .iter()
        .map(|r| {
            let payload = r.point.payload.as_ref().unwrap();
            (r.point.id, payload["products"]["id"].as_u64())
        })
        .collect();
    assert_eq!(pairs, [(10, Some(1)), (11, Some(1))]);
}

/// An indexed join column whose base value is an array runs the hash join:
/// the secondary index keys scalars only, so its shortcut found no match
/// for an array that the joined point holds as is.
#[test]
fn an_array_join_key_matches_though_the_column_is_indexed() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);
    db.resolve_collection("products")
        .unwrap()
        .upsert([Point::new(
            3,
            vec![0.0, 0.0, 1.0, 0.0],
            Some(serde_json::json!({"sku": ["a", "b"]})),
        )])
        .unwrap();
    db.resolve_collection("inventory")
        .unwrap()
        .upsert([Point::new(
            13,
            vec![0.0; 4],
            Some(serde_json::json!({"sku": ["a", "b"], "wh": "metz"})),
        )])
        .unwrap();

    let rows = run_sql(
        &db,
        "SELECT * FROM products JOIN inventory ON products.sku = inventory.sku LIMIT 10",
    )
    .unwrap();
    let mut pairs: Vec<(u64, Option<u64>)> = rows
        .iter()
        .map(|r| {
            let payload = r.point.payload.as_ref().unwrap();
            (r.point.id, payload["inventory"]["id"].as_u64())
        })
        .collect();
    pairs.sort_unstable();
    assert_eq!(pairs, [(1, Some(10)), (1, Some(11)), (3, Some(13))]);
}

// =========================================================================
// Base side of a join — the FROM table, whatever the JOINs are aliased
// =========================================================================

/// An unaliased FROM is read under its table name even when the JOIN is
/// aliased: `from_alias` lists the JOIN alias too, and taking its first
/// entry scoped the base rows under `p`, leaving `inventory.*` unreadable.
#[test]
fn an_unaliased_base_reads_under_its_table_beside_an_aliased_join() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);

    let rows = run_sql(
        &db,
        "SELECT * FROM inventory JOIN products AS p ON inventory.sku = p.sku \
         ORDER BY inventory.id ASC LIMIT 10",
    )
    .unwrap();
    let sides: Vec<(Option<u64>, Option<u64>)> = rows
        .iter()
        .map(|r| {
            let payload = r.point.payload.as_ref().unwrap();
            (
                payload["inventory"]["id"].as_u64(),
                payload["p"]["id"].as_u64(),
            )
        })
        .collect();
    assert_eq!(sides, [(Some(10), Some(1)), (Some(11), Some(1))]);
}

/// A predicate on a LEFT JOIN's alias holds on the joined rows. Read as a
/// base-collection name (`from_alias` lists JOIN aliases too), it ran on the
/// base rows, where `p` is absent, so `p.id IS NULL` let every row through.
#[test]
fn an_outer_join_alias_predicate_holds_on_the_joined_rows() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_indexed_join_fixtures(&db);

    let rows = run_sql(
        &db,
        "SELECT * FROM inventory LEFT JOIN products AS p ON inventory.sku = p.sku \
         WHERE p.id IS NULL LIMIT 10",
    )
    .unwrap();
    let ids: Vec<u64> = rows.iter().map(|r| r.point.id).collect();
    assert_eq!(ids, [12], "only the `nice` row has no product");
}

// =========================================================================
// A text MATCH in a JOIN: the side its qualifier names
// =========================================================================

/// `docs` (texts ranking "apple apple apple" (6) above "apple pie" (1) above
/// "Apple banana smoothie" (3)) and `tags`, one row per doc id.
fn seed_text_join_fixtures(db: &Database) {
    db.create_collection("docs", 2, DistanceMetric::Cosine)
        .unwrap();
    db.create_collection("tags", 2, DistanceMetric::Cosine)
        .unwrap();
    let texts = [
        (1, "apple pie"),
        (2, "banana bread"),
        (3, "Apple banana smoothie"),
        (4, "pineapple juice"),
        (5, "cherry tart"),
        (6, "apple apple apple"),
    ];
    #[allow(clippy::cast_precision_loss)]
    let docs = texts.iter().map(|&(id, content)| {
        Point::new(
            id,
            vec![1.0, id as f32],
            Some(serde_json::json!({"content": content})),
        )
    });
    db.resolve_collection("docs").unwrap().upsert(docs).unwrap();
    let tags =
        (1..=6).map(|id| Point::new(id, vec![1.0, 0.0], Some(serde_json::json!({"tag": id}))));
    db.resolve_collection("tags").unwrap().upsert(tags).unwrap();
}

fn result_ids(results: &[crate::SearchResult]) -> Vec<u64> {
    results.iter().map(|r| r.point.id).collect()
}

/// The AND-required MATCH ranks the base rows by BM25 however its column is
/// written — unqualified, or qualified by the base side's name, the table's
/// or its alias — as it does without a JOIN.
#[test]
fn a_base_side_match_ranks_the_joined_rows_however_it_is_qualified() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_text_join_fixtures(&db);

    for sql in [
        "SELECT * FROM docs JOIN tags ON docs.id = tags.id WHERE content MATCH 'apple' LIMIT 2",
        "SELECT * FROM docs JOIN tags ON docs.id = tags.id WHERE docs.content MATCH 'apple' LIMIT 2",
        "SELECT * FROM docs AS d JOIN tags AS t ON d.id = t.id WHERE d.content MATCH 'apple' LIMIT 2",
    ] {
        let rows = run_sql(&db, sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(result_ids(&rows), [6, 1], "{sql}");
    }
}

/// A qualifier naming no side of the JOIN — the table name of an aliased
/// FROM — is refused: no text index answers it, and the base's must not.
#[test]
fn a_match_qualified_by_no_side_of_the_join_is_refused() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_text_join_fixtures(&db);

    for sql in [
        "SELECT * FROM docs AS d JOIN tags AS t ON d.id = t.id WHERE docs.content MATCH 'apple' LIMIT 2",
        "SELECT * FROM docs AS d JOIN tags AS t ON d.id = t.id \
         WHERE nowhere.content MATCH 'apple' OR t.tag = 2 LIMIT 2",
    ] {
        let err = run_sql(&db, sql).expect_err(sql);
        assert!(err.to_string().contains("names no side"), "{sql}: {err}");
    }
}

/// A MATCH on a joined side tests that side's hits for the joined row.
#[test]
fn a_joined_side_match_tests_that_sides_hits() {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    seed_text_join_fixtures(&db);

    for sql in [
        "SELECT * FROM tags AS t JOIN docs AS d ON t.id = d.id WHERE d.content MATCH 'apple' \
         ORDER BY id LIMIT 10",
        "SELECT * FROM tags LEFT JOIN docs AS d ON tags.id = d.id WHERE d.content MATCH 'apple' \
         ORDER BY tags.id LIMIT 10",
    ] {
        let rows = run_sql(&db, sql).expect(sql);
        assert_eq!(result_ids(&rows), [1, 3, 6], "{sql}");
    }
}
