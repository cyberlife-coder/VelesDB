//! BDD integration tests for JOIN in the WASM VelesQL executor (S4-13).

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;

fn db_with_users_orders() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("users").expect("test: users");
    execute(
        &mut db,
        "INSERT INTO users (id, name) VALUES (1, 'Alice'), (2, 'Bob'), (3, 'Carol')",
        None,
    )
    .expect("test: seed users");
    db.create_metadata_collection("orders")
        .expect("test: orders");
    execute(
        &mut db,
        "INSERT INTO orders (id, user_id, total) VALUES (10, 1, 50), (11, 1, 75), (12, 2, 20)",
        None,
    )
    .expect("test: seed orders");
    db
}

// =========================================================================
// INNER JOIN — nominal
// =========================================================================

#[test]
fn test_inner_join_pairs_matching_rows() {
    let mut db = db_with_users_orders();
    let r = execute(
        &mut db,
        "SELECT * FROM users JOIN orders ON users.id = orders.user_id LIMIT 10",
        None,
    )
    .expect("test: inner join");
    // Alice has 2 orders, Bob has 1, Carol has 0. INNER JOIN drops Carol.
    assert_eq!(r.row_count(), 3);
}

#[test]
fn test_inner_join_filters_via_where_on_left_column() {
    let mut db = db_with_users_orders();
    let r = execute(
        &mut db,
        "SELECT * FROM users JOIN orders ON users.id = orders.user_id WHERE name = 'Alice' LIMIT 10",
        None,
    )
    .expect("test: where on left");
    assert_eq!(r.row_count(), 2);
}

#[test]
fn test_inner_join_filters_via_where_on_right_column() {
    let mut db = db_with_users_orders();
    let mut rows = |column: &str| {
        let sql = format!(
            "SELECT * FROM users JOIN orders ON users.id = orders.user_id WHERE {column} > 40"
        );
        execute(&mut db, &sql, None)
            .expect("test: where on right")
            .row_count()
    };
    assert_eq!(rows("orders.total"), 2); // orders 10 and 11

    // A bare name is the FROM side's own, and `users` has no `total`.
    assert_eq!(rows("total"), 0);
}

// =========================================================================
// LEFT JOIN — nominal
// =========================================================================

#[test]
fn test_left_join_keeps_unmatched_left_rows() {
    let mut db = db_with_users_orders();
    let r = execute(
        &mut db,
        "SELECT * FROM users LEFT JOIN orders ON users.id = orders.user_id LIMIT 10",
        None,
    )
    .expect("test: left join");
    // Alice 2 rows + Bob 1 + Carol null-padded = 4
    assert_eq!(r.row_count(), 4);
}

#[test]
fn named_vector_order_sorts_a_null_extended_join_side() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: docs");
    db.create_metadata_collection("tags").expect("test: tags");
    execute(
        &mut db,
        "INSERT INTO docs (id, tag_id) VALUES (1, 10), (2, 20), (3, 30)",
        None,
    )
    .expect("test: docs");
    execute(
        &mut db,
        "INSERT INTO tags (id, emb) VALUES (10, $far), (20, $near)",
        Some(r#"{"far":[0,1], "near":[1,0]}"#),
    )
    .expect("test: tags");
    for (direction, expected) in [("ASC", [1, 2, 3]), ("DESC", [3, 2, 1])] {
        let sql = format!(
            "SELECT * FROM docs AS d LEFT JOIN tags AS t ON d.tag_id = t.id \
                           ORDER BY similarity(t.emb, $q) {direction}"
        );
        let rows = execute(&mut db, &sql, Some(r#"{"q":[1,0]}"#)).expect("test: LEFT JOIN");
        let ids: Vec<_> = (0..rows.row_count() as usize)
            .map(|index| rows.row(index).expect("test: row").id())
            .collect();
        assert_eq!(ids, expected);
    }
}

// =========================================================================
// Edge cases
// =========================================================================

#[test]
fn test_inner_join_between_empty_collections_returns_zero() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("a").expect("test: a");
    db.create_metadata_collection("b").expect("test: b");
    let r = execute(
        &mut db,
        "SELECT * FROM a JOIN b ON a.id = b.id LIMIT 10",
        None,
    )
    .expect("test: empty join");
    assert_eq!(r.row_count(), 0);
}

#[test]
fn test_inner_join_with_limit_caps_result() {
    let mut db = db_with_users_orders();
    let r = execute(
        &mut db,
        "SELECT * FROM users JOIN orders ON users.id = orders.user_id LIMIT 2",
        None,
    )
    .expect("test: limited");
    assert_eq!(r.row_count(), 2);
}

// =========================================================================
// RIGHT / FULL JOIN — core's algorithm
// =========================================================================

/// Every order has a user, so RIGHT JOIN returns the INNER rows: Carol, who
/// has no order, is not kept.
#[test]
fn test_right_join_keeps_every_joined_row() {
    let mut db = db_with_users_orders();
    let r = execute(
        &mut db,
        "SELECT * FROM users RIGHT JOIN orders ON users.id = orders.user_id LIMIT 10",
        None,
    )
    .expect("test: right join");
    assert_eq!(r.row_count(), 3);
}

/// FULL JOIN keeps the user without an order as well.
#[test]
fn test_full_join_keeps_both_unmatched_sides() {
    let mut db = db_with_users_orders();
    let r = execute(
        &mut db,
        "SELECT * FROM users FULL JOIN orders ON users.id = orders.user_id LIMIT 10",
        None,
    )
    .expect("test: full join");
    assert_eq!(r.row_count(), 4);
}

// =========================================================================
// Negative (≥ 20%)
// =========================================================================

#[test]
fn test_join_missing_left_collection_errors() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("orders").expect("test: o");
    let err = execute(
        &mut db,
        "SELECT * FROM ghost JOIN orders ON ghost.id = orders.user_id LIMIT 10",
        None,
    );
    assert!(err.is_err());
}

#[test]
fn test_join_missing_right_collection_errors() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("users").expect("test: u");
    let err = execute(
        &mut db,
        "SELECT * FROM users JOIN ghost ON users.id = ghost.user_id LIMIT 10",
        None,
    );
    assert!(err.is_err());
}

// =========================================================================
// Alias-qualified WHERE (finding D) — nominal
// =========================================================================

fn db_with_orders_products() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("orders")
        .expect("test: orders");
    execute(
        &mut db,
        "INSERT INTO orders (id, product_id, total) VALUES \
         (1, 100, 30), (2, 100, 50), (3, 200, 75), (4, 200, 20)",
        None,
    )
    .expect("test: seed orders");
    db.create_metadata_collection("products")
        .expect("test: products");
    execute(
        &mut db,
        "INSERT INTO products (id, name) VALUES (100, 'Widget'), (200, 'Gadget')",
        None,
    )
    .expect("test: seed products");
    db
}

#[test]
fn test_join_where_qualified_column_on_left_table() {
    // `orders.total > 40` must traverse the alias-scoped nested mirror,
    // not literally match a flat `"orders.total"` key (which existed in
    // the pre-fix behaviour and silently failed).
    let mut db = db_with_orders_products();
    let r = execute(
        &mut db,
        "SELECT * FROM orders JOIN products ON orders.product_id = products.id \
         WHERE orders.total > 40 LIMIT 10",
        None,
    )
    .expect("test: qualified left");
    // Orders 2 (50) and 3 (75) pass the threshold.
    assert_eq!(r.row_count(), 2);
}

#[test]
fn test_join_where_qualified_column_on_right_table() {
    let mut db = db_with_orders_products();
    let r = execute(
        &mut db,
        "SELECT * FROM orders JOIN products ON orders.product_id = products.id \
         WHERE products.name = 'Widget' LIMIT 10",
        None,
    )
    .expect("test: qualified right");
    // Orders 1 and 2 are linked to product 100 (Widget).
    assert_eq!(r.row_count(), 2);
}

#[test]
fn test_join_where_qualified_multiple_tables_with_and() {
    let mut db = db_with_orders_products();
    let r = execute(
        &mut db,
        "SELECT * FROM orders JOIN products ON orders.product_id = products.id \
         WHERE orders.total > 40 AND products.name = 'Gadget' LIMIT 10",
        None,
    )
    .expect("test: qualified and");
    // Order 3 (total=75, product=Gadget) is the only match.
    assert_eq!(r.row_count(), 1);
}

#[test]
fn test_join_where_unqualified_still_works() {
    // Non-regression: bare `total` still resolves via the flat mirror.
    let mut db = db_with_orders_products();
    let r = execute(
        &mut db,
        "SELECT * FROM orders JOIN products ON orders.product_id = products.id \
         WHERE total > 40 LIMIT 10",
        None,
    )
    .expect("test: unqualified");
    assert_eq!(r.row_count(), 2);
}

#[test]
fn test_join_where_qualified_unbound_alias_returns_zero() {
    // Unbound alias prefix (`unknown.col`) silently fails per the WASM
    // WHERE "missing column returns false" convention — no rows match.
    let mut db = db_with_orders_products();
    let r = execute(
        &mut db,
        "SELECT * FROM orders JOIN products ON orders.product_id = products.id \
         WHERE unknown.col = 1 LIMIT 10",
        None,
    )
    .expect("test: unbound alias");
    assert_eq!(r.row_count(), 0);
}

// =========================================================================
// A column the FROM side's name qualifies is the base row's own (core parity)
// =========================================================================

#[test]
fn a_base_qualified_condition_reads_the_base_rows_columns() {
    let mut db = db_with_users_orders();
    for sql in [
        // An unaliased FROM keeps its table's name beside an aliased JOIN.
        "SELECT * FROM users JOIN orders o ON users.id = o.user_id WHERE users.name = 'Alice' LIMIT 10",
        "SELECT * FROM users u JOIN orders o ON u.id = o.user_id WHERE u.name = 'Alice' LIMIT 10",
    ] {
        let r = execute(&mut db, sql, None).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(r.row_count(), 2, "{sql}");
    }
    for sql in [
        "SELECT * FROM users u WHERE u.name = 'Alice' LIMIT 10",
        "SELECT * FROM users WHERE users.name = 'Alice' LIMIT 10",
    ] {
        let r = execute(&mut db, sql, None).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(r.row_count(), 1, "{sql}");
    }
    let counted = execute(
        &mut db,
        "SELECT COUNT(*) FROM users u WHERE u.name = 'Alice'",
        None,
    )
    .expect("test: count");
    assert!(
        counted.rows_json().contains("\"count\":1"),
        "{}",
        counted.rows_json()
    );
    // A qualifier naming no side stays a payload path: none of these rows
    // nests a `users` object under the alias `u`.
    let r = execute(
        &mut db,
        "SELECT * FROM users u WHERE users.name = 'Alice' LIMIT 10",
        None,
    )
    .expect("test: no side");
    assert_eq!(r.row_count(), 0);
}
