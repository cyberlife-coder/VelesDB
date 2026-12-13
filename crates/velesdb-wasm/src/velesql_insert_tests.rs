use super::*;
use crate::database::DatabaseInner;
use crate::velesql_value::parse_params;
use velesdb_core::velesql::{DmlStatement, Parser};

fn parse_insert(sql: &str) -> InsertStatement {
    let q = Parser::parse(sql).expect("test: parse");
    match q.dml.expect("test: has dml") {
        DmlStatement::Insert(s) | DmlStatement::Upsert(s) => s,
        other => panic!("expected INSERT/UPSERT, got {other:?}"),
    }
}

fn empty_params() -> Params {
    parse_params(None).expect("test: empty params")
}

#[test]
fn test_insert_single_metadata_row() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");
    let stmt = parse_insert("INSERT INTO docs (id, title) VALUES (1, 'hello')");
    let n = execute(&db, &stmt, &empty_params()).expect("test: insert");
    assert_eq!(n, 1);
}

#[test]
fn test_insert_multi_row_metadata() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");
    let stmt = parse_insert("INSERT INTO docs (id, title) VALUES (1, 'a'), (2, 'b'), (3, 'c')");
    let n = execute(&db, &stmt, &empty_params()).expect("test: insert");
    assert_eq!(n, 3);
}

#[test]
fn test_insert_missing_id_column_errors() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");
    let stmt = parse_insert("INSERT INTO docs (title) VALUES ('hello')");
    let err = execute(&db, &stmt, &empty_params());
    assert!(err.is_err());
    assert!(err.expect_err("test: err").to_string().contains("'id'"));
}

#[test]
fn test_insert_vector_collection_without_vector_errors() {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 4, "cosine")
        .expect("test: create");
    let stmt = parse_insert("INSERT INTO vecs (id, title) VALUES (1, 'x')");
    let err = execute(&db, &stmt, &empty_params());
    assert!(err.is_err());
    // Core's refusal of a row without a vector on a vector collection.
    assert!(err
        .expect_err("test: err")
        .to_string()
        .contains("VELES-016"));
}

#[test]
fn test_insert_vector_collection_with_param() {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 4, "cosine")
        .expect("test: create");
    let stmt = parse_insert("INSERT INTO vecs (id, vector, tag) VALUES (1, $v, 'a')");
    let params = parse_params(Some(r#"{"v": [1.0, 0.0, 0.0, 0.0]}"#)).expect("test: parse params");
    let n = execute(&db, &stmt, &params).expect("test: insert");
    assert_eq!(n, 1);
}

#[test]
fn test_insert_vector_dimension_mismatch_errors() {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 4, "cosine")
        .expect("test: create");
    let stmt = parse_insert("INSERT INTO vecs (id, vector) VALUES (1, $v)");
    let params = parse_params(Some(r#"{"v": [1.0, 0.0]}"#)).expect("test: parse params");
    let err = execute(&db, &stmt, &params);
    assert!(err.is_err());
    assert!(err
        .expect_err("test: err")
        .to_string()
        .contains("dimension mismatch"));
}

#[test]
fn test_insert_missing_collection_errors() {
    let db = DatabaseInner::new();
    let stmt = parse_insert("INSERT INTO ghost (id, t) VALUES (1, 'x')");
    let err = execute(&db, &stmt, &empty_params());
    assert!(err.is_err());
    assert!(err
        .expect_err("test: err")
        .to_string()
        .contains("Collection 'ghost' not found"));
}

#[test]
fn test_upsert_replaces_existing_row() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");

    // First insert
    let stmt = parse_insert("INSERT INTO docs (id, title) VALUES (1, 'first')");
    execute(&db, &stmt, &empty_params()).expect("test: first insert");

    // Second insert with same id — should replace
    let stmt2 = parse_insert("UPSERT INTO docs (id, title) VALUES (1, 'second')");
    execute(&db, &stmt2, &empty_params()).expect("test: upsert");

    // Verify only one row remains
    let store = db.get_shared_store("docs").expect("test: store");
    assert_eq!(store.borrow().len(), 1);
}

/// A row whose cells do not match its columns is refused by core's binder:
/// the parser refuses such a statement, so this one is built by hand, as an
/// embedder handing the executor a statement could build it.
#[test]
fn test_insert_rejects_row_arity_mismatch_at_parse_time() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: create");
    let mut stmt = parse_insert("INSERT INTO docs (id, title) VALUES (1, 'a')");
    stmt.rows
        .push(vec![velesdb_core::velesql::Value::Integer(2)]);
    let err = execute(&db, &stmt, &empty_params()).expect_err("test: refused");
    assert!(
        err.to_string()
            .contains("INSERT row has 1 values but 2 columns were declared"),
        "{err}"
    );
    let store = db.get_shared_store("docs").expect("test: store");
    assert_eq!(store.borrow().len(), 0, "nothing written");
}

/// A vector on a metadata-only collection is refused, as core refuses it,
/// rather than dropped.
#[test]
fn a_vector_on_a_metadata_only_collection_is_refused() {
    let mut db = crate::database::DatabaseInner::new();
    db.create_metadata_collection("m").expect("test: create");
    let err = crate::velesql_exec::execute(
        &mut db,
        "INSERT INTO m (id, vector, k) VALUES (1, $v, 'x')",
        Some(r#"{"v": [1.0, 0.0]}"#),
    )
    .map(|_| ())
    .expect_err("test: refused");
    assert!(
        err.to_string()
            .contains("[VELES-014] Vector not allowed on 'm': this write stores no vector"),
        "{err}"
    );
}

/// All or nothing, as core's single batch upsert: a refused row leaves the
/// rows before it unwritten. Point 1 used to be stored before row 2 failed.
#[test]
fn test_a_refused_row_writes_none_of_the_statement() {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 4, "cosine")
        .expect("test: create");
    let params = parse_params(Some(r#"{"a": [1.0, 0.0, 0.0, 0.0], "b": [1.0, 0.0]}"#))
        .expect("test: parse params");
    for sql in [
        "INSERT INTO vecs (id, vector) VALUES (1, $a), (2, $b)",
        "INSERT INTO vecs (id, vector) VALUES (1, $a), (2, $unbound)",
        "INSERT INTO vecs (id, vector) VALUES (1, $a), (-1, $a)",
    ] {
        assert!(execute(&db, &parse_insert(sql), &params).is_err(), "{sql}");
        let store = db.get_shared_store("vecs").expect("test: store");
        assert_eq!(store.borrow().len(), 0, "{sql}: nothing written");
    }
}

/// A VelesQL INSERT checks a vector as `VectorStore.insert` does: a JSON
/// weight past `f32` (infinite once narrowed) is refused, not stored.
#[test]
fn test_insert_refuses_a_non_finite_vector() {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 2, "cosine")
        .expect("test: create");
    let params = parse_params(Some(r#"{"v": [1e300, 0.0]}"#)).expect("test: parse params");
    let stmt = parse_insert("INSERT INTO vecs (id, vector) VALUES (1, $v)");
    assert!(execute(&db, &stmt, &params).is_err());
}

/// An `INSERT` or `UPSERT` states the whole row, and a row states no sparse
/// vector: the postings the replaced row had are retired, as core's upsert
/// retires them, on a vector collection and on a metadata-only one.
#[test]
fn test_upsert_retires_the_sparse_postings_of_the_row_it_replaces() {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 4, "cosine")
        .expect("test: create");
    db.create_metadata_collection("docs").expect("test: create");
    let params = parse_params(Some(r#"{"v": [1.0, 0.0, 0.0, 0.0]}"#)).expect("test: parse params");
    let statements = [
        ("vecs", "UPSERT INTO vecs (id, vector) VALUES (1, $v)"),
        ("docs", "UPSERT INTO docs (id, title) VALUES (1, 'a')"),
    ];

    for (collection, sql) in statements {
        let stmt = parse_insert(sql);
        execute(&db, &stmt, &params).expect("test: first write");
        let store = db.get_shared_store(collection).expect("test: store");
        store
            .borrow_mut()
            .sparse_insert(1, &[7], &[1.0])
            .expect("test: sparse insert");

        execute(&db, &stmt, &params).expect("test: second write");

        assert!(
            !store.borrow_mut().sparse_remove(1),
            "{collection}: the replaced row's postings must be gone"
        );
    }
}
