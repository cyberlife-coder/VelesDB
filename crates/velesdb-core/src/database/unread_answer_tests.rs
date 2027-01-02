//! An answer that depends on a row which is there and cannot be read is the
//! error of that read (`storage/answer_reads.rs`): not an answer without the
//! row, nor one that takes it for a row without a payload.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::{json, Value};

use super::unread_row_tests::{fill, run, Damaged, KINDS};
use super::Database;
use crate::collection::graph::GraphEdge;
use crate::error::{Error, Result};
use crate::sparse_index::SparseVector;
use crate::storage::presence::fault;
use crate::{DistanceMetric, Point, SearchResult};

fn payload(id: u64) -> Value {
    json!({ "tag": format!("old{id}"), "text": "word", "keep": id, "_labels": ["N"] })
}

/// The collections of [`KINDS`], and `all`: three rows that every kind of
/// read finds, each linked to the next, `keep` indexed.
fn database(dir: &Path) -> Database {
    let db = Database::open(dir).expect("test: database");
    fill(&db, payload);
    db.create_vector_collection("all", 2, DistanceMetric::Cosine)
        .expect("test: all");
    let all = db.resolve_collection("all").expect("test: registered");
    let sparse = BTreeMap::from([(String::new(), SparseVector::new(vec![(7, 1.0)]))]);
    let row = |id| Point::with_sparse(id, vec![1.0, 0.0], Some(payload(id)), Some(sparse.clone()));
    all.upsert((1..=3).map(row)).expect("test: rows");
    all.create_index("keep").expect("test: index");
    for (from, to) in [(1, 2), (2, 3), (3, 1)] {
        let edge = GraphEdge::new(from, from, to, "LINK").expect("test: edge");
        all.add_edge(edge).expect("test: linked");
    }
    db
}

/// Statements whose answer depends on every row of `all`, one per way of
/// reading the rows.
const OVER_ALL: [&str; 21] = [
    "SELECT * FROM all",
    "SELECT * FROM all WHERE text = 'word'",
    "SELECT * FROM all WHERE tag IS NULL",
    "SELECT * FROM all WHERE keep >= 1",
    "SELECT * FROM all WHERE id IN (1, 2, 3)",
    "SELECT * FROM all ORDER BY keep DESC",
    "SELECT * FROM all ORDER BY keep, tag",
    "SELECT * FROM all WHERE text = 'word' ORDER BY keep",
    "SELECT * FROM all WHERE text MATCH 'word'",
    "SELECT * FROM all WHERE vector NEAR [1.0, 0.0]",
    "SELECT * FROM all WHERE vector NEAR [1.0, 0.0] AND text = 'word'",
    "SELECT * FROM all WHERE vector NEAR [1.0, 0.0] AND text MATCH 'word'",
    "SELECT * FROM all WHERE similarity(vector, [1.0, 0.0]) > 0.5",
    "SELECT * FROM all WHERE text = 'word' OR similarity(vector, [1.0, 0.0]) > 0.5",
    "SELECT * FROM all WHERE vector SPARSE_NEAR {7: 1.0}",
    "SELECT * FROM all WHERE vector NEAR [1.0, 0.0] AND vector SPARSE_NEAR {7: 1.0}",
    "SELECT * FROM all AS d WHERE MATCH (d)-[:LINK]->(x)",
    "SELECT * FROM all AS d WHERE vector NEAR [1.0, 0.0] AND MATCH (d)-[:LINK]->(x)",
    "SELECT * FROM all AS d JOIN all AS e ON d.keep = e.keep",
    "SELECT * FROM all AS d LEFT JOIN items AS e ON d.keep = e.keep",
    "SELECT text, keep FROM all UNION SELECT text, keep FROM items",
];

const AGGREGATES: [&str; 4] = [
    "SELECT SUM(keep) FROM all",
    "SELECT COUNT(*) FROM all WHERE text = 'word'",
    "SELECT text, COUNT(*) FROM all GROUP BY text",
    "SELECT COUNT(*) FROM all WHERE text = 'word' OR similarity(vector, [1.0, 0.0]) > 0.5",
];

const MATCHES: [&str; 4] = [
    "MATCH (a:N)-[:LINK]->(b) RETURN a.tag, b.tag",
    "MATCH (a)-[:LINK]->(b) WHERE b.text = 'word' RETURN a.keep",
    "MATCH (a)-[:LINK]->(b) RETURN b.keep ORDER BY b.keep",
    "MATCH (a)-[:LINK*1..2]->(b) RETURN b",
];

/// What a statement answers, in one form whichever engine runs it.
fn answer(db: &Database, sql: &str) -> Result<String> {
    let parsed = || crate::velesql::Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let none = HashMap::new();
    let rows = |rows: Vec<SearchResult>| {
        let shown = rows
            .iter()
            .map(|row| (row.point.id, row.point.payload.clone(), row.score));
        format!("{:?}", shown.collect::<Vec<_>>())
    };
    if AGGREGATES.contains(&sql) {
        db.execute_aggregate(&parsed(), &none)
            .map(|value| value.to_string())
    } else if MATCHES.contains(&sql) {
        let all = db.resolve_collection("all")?;
        all.execute_query(&parsed(), &none).map(rows)
    } else {
        run(db, sql).map(rows)
    }
}

fn every_statement() -> impl Iterator<Item = &'static str> {
    OVER_ALL.into_iter().chain(AGGREGATES).chain(MATCHES)
}

fn is_the_error_of_a_read<T>(answer: &Result<T>) -> bool {
    matches!(answer, Err(Error::Io(_)))
}

#[test]
fn a_statement_that_needs_a_row_it_cannot_read_fails() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let whole: Vec<_> = every_statement().map(|sql| answer(&db, sql)).collect();
    for (sql, answer) in every_statement().zip(&whole) {
        assert!(answer.is_ok(), "{sql}: {answer:?}");
    }
    let damaged = Damaged::row(dir.path(), "all", 2);

    let wrong: Vec<_> = every_statement()
        .map(|sql| (sql, answer(&db, sql)))
        .filter(|(_, answer)| !is_the_error_of_a_read(answer))
        .collect();
    assert!(wrong.is_empty(), "answered without row 2: {wrong:#?}");

    damaged.repair();
    for (sql, before) in every_statement().zip(whole) {
        let after = answer(&db, sql).expect("test: readable again");
        assert_eq!(after, before.expect("test: whole"), "{sql}");
    }
}

/// The system fails one read, whichever: the answer is the whole one, when
/// that read was not for it, or the error.
#[test]
fn an_answer_is_whole_or_an_error_whichever_read_fails() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let mut wrong = Vec::new();
    for sql in every_statement() {
        let whole = answer(&db, sql).expect("test: whole");
        let before = fault::payloads_read();
        answer(&db, sql).expect("test: whole again");
        let looks = fault::payloads_read() - before;
        let mut refused = 0;
        for look in 0..looks {
            let fault = fault::at_a_look_after("a payload", look);
            let given = answer(&db, sql);
            drop(fault);
            // The system's failures count, and would close the collection.
            for name in ["all", "items"] {
                let read = db.resolve_collection(name).expect("test: registered");
                read.guard_rails().circuit_breaker.record_success();
            }
            if is_the_error_of_a_read(&given) {
                refused += 1;
            } else if given.as_ref().ok() != Some(&whole) {
                wrong.push((sql, look, given));
            }
        }
        assert!(refused > 0, "{sql}: reads no payload");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A read by id, a scroll and a statement, on each kind of collection: a row
/// beside the damaged one is still read.
#[test]
fn a_damaged_row_is_an_error_where_it_is_read_and_nowhere_else() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let collection = db.resolve_collection(name).expect("test: registered");
        let _damaged = Damaged::row(dir.path(), name, 2);

        assert!(is_the_error_of_a_read(&collection.get(&[1, 2])), "{name}");
        let read = collection.get(&[1, 3, 9]).expect("test: the others");
        let ids: Vec<_> = read.iter().map(|row| row.as_ref().map(|r| r.id)).collect();
        assert_eq!(ids, [Some(1), Some(3), None], "{name}");

        let page = |cursor, size| collection.scroll_batch(cursor, size, None);
        assert_eq!(page(None, 1).expect("test: row 1").points.len(), 1);
        assert!(is_the_error_of_a_read(&page(None, 2)), "{name}");
        assert_eq!(page(Some(2), 2).expect("test: row 3").points.len(), 1);

        let all = format!("SELECT * FROM {name}");
        assert!(is_the_error_of_a_read(&run(&db, &all)), "{all}");
        let one = run(&db, &format!("{all} WHERE id = 1")).expect("test: row 1");
        assert_eq!(one.len(), 1, "{name}");
    }
}

/// The error says what to do and does not name the row: the caller may have
/// asked for others, or have no right to know of it.
#[test]
fn the_error_does_not_name_the_row_and_the_log_does() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let _damaged = Damaged::row(dir.path(), "docs", 2);

    let (answer, log) = crate::test_fixtures::fixtures::capture_warns(|| {
        let error = run(&db, "SELECT * FROM docs").expect_err("test: refused");
        error.to_string()
    });

    assert!(answer.contains("cannot be read"), "{answer}");
    assert!(
        !answer.contains("id=2") && !answer.contains("row 2"),
        "{answer}"
    );
    assert!(format!("{log:?}").contains("id=2"), "{log:?}");
}

/// A row an index rules out is not read: a statement that does not need it is
/// answered.
#[test]
fn a_row_an_index_rules_out_costs_the_answer_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let _damaged = Damaged::row(dir.path(), "all", 2);

    for sql in [
        "SELECT * FROM all WHERE keep = 1",
        "SELECT * FROM all WHERE id IN (1, 3)",
        "SELECT * FROM all ORDER BY keep LIMIT 1",
        "SELECT * FROM all ORDER BY keep DESC LIMIT 1",
    ] {
        let rows = run(&db, sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(rows.iter().all(|row| row.point.id != 2), "{sql}");
        assert!(!rows.is_empty(), "{sql}");
    }
}

/// A quantizer is trained on vectors: a payload that cannot be read is no
/// reason to refuse it.
#[test]
fn training_reads_no_payload() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let docs = db.resolve_collection("docs").expect("test: registered");
    let row = |id: u64| {
        let angle = f32::from(u16::try_from(id).expect("test: small"));
        Point::new(id, vec![angle.cos(), angle.sin()], None)
    };
    docs.upsert((10..310).map(row)).expect("test: rows");
    let _damaged = Damaged::row(dir.path(), "docs", 2);

    run(&db, "TRAIN QUANTIZER ON docs WITH (m=2, k=16)").expect("test: trained");
}
