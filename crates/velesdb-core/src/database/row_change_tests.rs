//! A statement writes its rows from what it read of them, and another write
//! lands in between. Neither erases the other, and the `WHERE` is true of
//! every row written or removed (`collection/core/row_changes.rs`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::unread_row_tests::{fill, run, KINDS};
use super::Database;
use crate::collection::graph::GraphSchema;
use crate::collection::write_hooks::{self, pause_before_text_wal};
use crate::hook_guard::Armed;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::storage::presence::{self, fault::payloads_read};
use crate::velesql::Parser;
use crate::{DistanceMetric, Point};

const PAYLOAD_WAL: &str = "payload WAL";

/// Rows 1 to 3 in each of [`KINDS`]: `{"tag": "t<id>", "n": <id>}`.
fn database(dir: &Path) -> Arc<Database> {
    let db = Database::open(dir).expect("test: database");
    fill(&db, |id| json!({ "tag": format!("t{id}"), "n": id }));
    Arc::new(db)
}

/// Runs `other` on a thread of its own, to its end, once the next write of
/// this thread has read its rows and before it takes a lock.
fn crossed_by(db: &Arc<Database>, other: impl FnOnce(&Database) + Send + 'static) -> Armed {
    let db = Arc::clone(db);
    pause_before_text_wal(move || {
        let other = std::thread::spawn(move || other(&db));
        other.join().expect("test: the other write");
    })
}

/// [`crossed_by`] the statement `sql`.
fn crossed_by_statement(db: &Arc<Database>, sql: String) -> Armed {
    crossed_by(db, move |db| {
        run(db, &sql).expect("test: the other statement");
    })
}

fn row(db: &Database, name: &str, id: u64) -> Option<Point> {
    let collection = db.resolve_collection(name).expect("test: registered");
    collection.get(&[id]).expect("test: read").pop().flatten()
}

fn payload(db: &Database, name: &str, id: u64) -> Option<Value> {
    row(db, name, id).and_then(|row| row.payload)
}

/// The payloads the collection `name` of `dir` holds once opened again.
fn reopened(dir: &Path, name: &str, id: u64) -> Option<Value> {
    payload(&Database::open(dir).expect("test: reopen"), name, id)
}

#[test]
fn two_updates_of_a_row_both_remain() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let crossing = crossed_by_statement(&db, format!("UPDATE {name} SET b = 2 WHERE id = 2"));

        let answer = run(&db, &format!("UPDATE {name} SET a = 1 WHERE n >= 1")).expect("test");

        drop(crossing);
        assert_eq!(answer.len(), 3, "{name}: the rows it changed");
        let both = json!({ "tag": "t2", "n": 2, "a": 1, "b": 2 });
        assert_eq!(payload(&db, name, 2), Some(both.clone()), "{name}");
        let alone = json!({ "tag": "t1", "n": 1, "a": 1 });
        assert_eq!(payload(&db, name, 1), Some(alone), "{name}");
        drop(db);
        assert_eq!(reopened(dir.path(), name, 2), Some(both), "{name}: on disk");
    }
}

#[test]
fn a_row_its_where_no_longer_keeps_is_neither_updated_nor_deleted() {
    for name in KINDS {
        for sql in [
            format!("UPDATE {name} SET a = 1 WHERE tag = 't2'"),
            format!("DELETE FROM {name} WHERE tag = 't2'"),
        ] {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let db = database(dir.path());
            let moved = format!("UPDATE {name} SET tag = 'moved' WHERE id = 2");
            let crossing = crossed_by_statement(&db, moved);

            let answer = run(&db, &sql).expect("test");

            drop(crossing);
            assert!(answer.is_empty(), "{sql}: {answer:?}");
            let moved = json!({ "tag": "moved", "n": 2 });
            assert_eq!(payload(&db, name, 2), Some(moved), "{sql}");
        }
    }
}

#[test]
fn a_delete_removes_the_changed_row_its_where_still_keeps() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let crossing = crossed_by_statement(&db, format!("UPDATE {name} SET b = 2 WHERE id = 2"));
        run(&db, &format!("DELETE FROM {name} WHERE n >= 2")).expect("test");
        drop(crossing);
        assert!(row(&db, name, 2).is_none(), "{name}");
        assert!(row(&db, name, 3).is_none(), "{name}");
        assert!(row(&db, name, 1).is_some(), "{name}");
    }
}

/// `DELETE ... WHERE id = N` names its row: it judges nothing the row holds.
#[test]
fn a_delete_that_names_its_row_removes_it_whatever_it_became() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let crossing = crossed_by_statement(&db, format!("UPDATE {name} SET b = 2 WHERE id = 2"));
        run(&db, &format!("DELETE FROM {name} WHERE id = 2")).expect("test");
        drop(crossing);
        assert!(row(&db, name, 2).is_none(), "{name}");
    }
}

/// A `DELETE` removes the rows a `SELECT` with its `WHERE` returns, whatever
/// form the ids take.
#[test]
fn a_delete_by_id_removes_what_a_select_returns() {
    for ids in [
        "= 1.0",
        "IN (1, 3, 'a')",
        "IN (2.0, 99)",
        "= 'a'",
        "= -1",
        "= 1.5",
        "IN (1, NULL)",
    ] {
        for name in KINDS {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let db = database(dir.path());
            let selected = run(&db, &format!("SELECT * FROM {name} WHERE id {ids}"));
            let selected = selected.expect("test: selected");
            let selected: Vec<u64> = selected.iter().map(|row| row.point.id).collect();

            run(&db, &format!("DELETE FROM {name} WHERE id {ids}"))
                .unwrap_or_else(|error| panic!("{name}, {ids}: {error}"));

            for id in 1..=3 {
                let kept = row(&db, name, id).is_some();
                assert_eq!(kept, !selected.contains(&id), "{name}, {ids}: row {id}");
            }
        }
    }
}

#[test]
fn an_update_brings_back_no_row_deleted_meanwhile() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let crossing = crossed_by_statement(&db, format!("DELETE FROM {name} WHERE id = 2"));
        let answer = run(&db, &format!("UPDATE {name} SET a = 1 WHERE n >= 2")).expect("test");
        drop(crossing);
        assert!(row(&db, name, 2).is_none(), "{name}");
        assert_eq!(answer.len(), 1, "{name}: row 3 alone");
    }
}

#[test]
fn an_update_changes_the_row_stored_again_meanwhile() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let crossing = crossed_by(&db, move |db| {
            run(db, &format!("DELETE FROM {name} WHERE id = 2")).expect("test: deleted");
            let vector = if name == "docs" {
                vec![0.0, 1.0]
            } else {
                Vec::new()
            };
            let again = Point::new(2, vector, Some(json!({ "n": 2, "life": "second" })));
            let collection = db.resolve_collection(name).expect("test: registered");
            collection.upsert([again]).expect("test: stored again");
        });
        run(&db, &format!("UPDATE {name} SET a = 1 WHERE n = 2")).expect("test");
        drop(crossing);
        let row = row(&db, name, 2).expect("test: row 2");
        let second = json!({ "n": 2, "life": "second", "a": 1 });
        assert_eq!(row.payload, Some(second), "{name}");
        if name == "docs" {
            assert_eq!(row.vector, [0.0, 1.0], "the vector stored with it");
        }
    }
}

#[test]
fn a_row_expired_meanwhile_is_left_as_it_is() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let expired = format!("UPDATE {name} SET _veles_expires_at = 1 WHERE id = 2");
        let crossing = crossed_by_statement(&db, expired);
        let answer = run(&db, &format!("UPDATE {name} SET a = 1 WHERE n = 2")).expect("test");
        drop(crossing);
        assert!(answer.is_empty(), "{name}: {answer:?}");
        assert!(row(&db, name, 2).is_none(), "{name}: still expired");
    }
}

#[test]
fn a_row_without_a_payload_takes_both_changes() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let docs = db.resolve_collection("docs").expect("test: docs");
    docs.upsert([Point::without_payload(9, vec![1.0, 0.0])])
        .expect("test: row 9");
    let crossing = crossed_by_statement(&db, "UPDATE docs SET b = 2 WHERE id = 9".to_owned());
    run(&db, "UPDATE docs SET a = 1 WHERE id = 9").expect("test");
    drop(crossing);
    assert_eq!(payload(&db, "docs", 9), Some(json!({ "a": 1, "b": 2 })));
}

/// The row is read and computed again, and the log refuses the write: the
/// other write's row stays, whole, now and after a reopen.
#[test]
fn an_update_refused_after_it_read_a_row_again_writes_nothing() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let crossing = crossed_by_statement(&db, format!("UPDATE {name} SET b = 2 WHERE id = 2"));
        let refusal = fault::fail_next_fsync(PAYLOAD_WAL);

        let answer = run(&db, &format!("UPDATE {name} SET a = 1 WHERE n >= 1"));

        drop((crossing, refusal));
        assert!(answer.is_err(), "{name}: {answer:?}");
        let rows = || [1, 2, 3].map(|id| payload(&db, name, id));
        let held = [
            Some(json!({ "tag": "t1", "n": 1 })),
            Some(json!({ "tag": "t2", "n": 2, "b": 2 })),
            Some(json!({ "tag": "t3", "n": 3 })),
        ];
        assert_eq!(rows(), held, "{name}");
        drop(db);
        for (id, held) in (1..).zip(held) {
            assert_eq!(reopened(dir.path(), name, id), held, "{name}: on disk");
        }
    }
}

/// The system fails the second read of a row another write changed: the
/// statement would store what it made of nothing.
#[test]
fn a_write_that_cannot_read_a_row_again_writes_nothing() {
    for name in KINDS {
        for sql in ["UPDATE {} SET a = 1", "DELETE FROM {} WHERE n >= 1"] {
            let sql = sql.replace("{}", name);
            let dir = tempfile::tempdir().expect("test: tempdir");
            let db = database(dir.path());
            let crossing =
                crossed_by_statement(&db, format!("UPDATE {name} SET b = 2 WHERE id = 2"));
            let unread = presence::fault::at_a_look_after("a payload", 3);

            let answer = run(&db, &sql);

            drop((crossing, unread));
            assert!(answer.is_err(), "{sql}: {answer:?}");
            let crossed = json!({ "tag": "t2", "n": 2, "b": 2 });
            assert_eq!(payload(&db, name, 2), Some(crossed), "{sql}");
            let whole = json!({ "tag": "t1", "n": 1 });
            assert_eq!(payload(&db, name, 1), Some(whole), "{sql}");
        }
    }
}

/// What a change of payloads alone must leave: the vectors stored and
/// indexed, and the sparse vectors.
fn vector_work(db: &Database, name: &str) -> (u64, u64, Vec<(u64, f32)>) {
    let collection = db.resolve_collection(name).expect("test: registered");
    let (stored, indexed) = write_hooks::vector_work(&collection);
    let postings = match collection.sparse_indexes().read().get("") {
        Some(index) => index.get_all_postings(7),
        None => Vec::new(),
    };
    let postings = postings.into_iter();
    let mut postings: Vec<_> = postings.map(|p| (p.doc_id, p.weight)).collect();
    postings.sort_by_key(|&(id, _)| id);
    (stored, indexed, postings)
}

#[test]
fn an_update_without_a_vector_stores_and_indexes_none() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    fill(&db, |id| json!({ "n": id }));
    db.create_graph_collection_with_embeddings(
        "places",
        GraphSchema::schemaless(),
        2,
        DistanceMetric::Cosine,
    )
    .expect("test: places");
    for name in ["docs", "kg", "items", "places"] {
        let embedded = ["docs", "places"].contains(&name);
        let sparse = [(String::new(), SparseVector::new(vec![(7, 0.5)]))];
        let vector = if embedded { vec![0.6, 0.8] } else { Vec::new() };
        let point = Point::with_sparse(1, vector, Some(json!({ "n": 1 })), Some(sparse.into()));
        let collection = db.resolve_collection(name).expect("test: registered");
        collection.upsert([point]).expect("test: row 1");
        let (before, vector) = (vector_work(&db, name), row(&db, name, 1).map(|r| r.vector));
        assert_eq!(before.2, [(1, 0.5)], "{name}: the sparse vector");

        run(&db, &format!("UPDATE {name} SET a = 1 WHERE n = 1")).expect("test");

        assert_eq!(vector_work(&db, name), before, "{name}");
        let now = row(&db, name, 1).expect("test: row 1");
        assert_eq!(Some(now.vector), vector, "{name}");
        assert_eq!(now.payload, Some(json!({ "n": 1, "a": 1 })), "{name}");
    }
}

/// Once to change it, and once to answer with it.
#[test]
fn an_update_reads_a_row_no_write_crossed_once() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let before = payloads_read();
        let answer = run(&db, &format!("UPDATE {name} SET a = 1")).expect("test");
        assert_eq!(answer.len(), 3, "{name}");
        assert_eq!(payloads_read() - before, 3 + 3, "{name}");
    }
}

#[test]
fn a_delete_reads_a_row_no_write_crossed_once() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let before = payloads_read();
        run(&db, &format!("DELETE FROM {name} WHERE n >= 1")).expect("test");
        assert_eq!(payloads_read() - before, 3, "{name}");
        assert_eq!(db.resolve_collection(name).expect("test").len(), 0);
    }
}

#[test]
fn an_update_of_a_vector_keeps_what_another_wrote_in_the_payload() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let crossing = crossed_by_statement(&db, "UPDATE docs SET b = 2 WHERE id = 2".to_owned());
    let update = Parser::parse("UPDATE docs SET vector = $v WHERE id = 2").expect("test: parse");
    let params = HashMap::from([("v".to_owned(), json!([0.0, 1.0]))]);
    db.execute_query(&update, &params).expect("test");
    drop(crossing);
    let row = row(&db, "docs", 2).expect("test: row 2");
    assert_eq!(row.vector, [0.0, 1.0]);
    assert_eq!(row.payload, Some(json!({ "tag": "t2", "n": 2, "b": 2 })));
}

/// The indexes derived from the payloads follow the row as it was left.
#[test]
fn every_index_follows_a_row_two_updates_changed() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    run(&db, "CREATE INDEX ON docs (tag)").expect("test: index");
    let crossing = crossed_by_statement(
        &db,
        "UPDATE docs SET tag = 'crossed', b = 2 WHERE id = 2".to_owned(),
    );
    run(&db, "UPDATE docs SET note = 'kept' WHERE n = 2").expect("test");
    drop(crossing);
    let ids = |sql: &str| -> Vec<u64> {
        let rows = run(&db, sql).expect("test: read");
        rows.iter().map(|row| row.point.id).collect()
    };
    assert_eq!(ids("SELECT * FROM docs WHERE tag = 'crossed' LIMIT 9"), [2]);
    assert!(ids("SELECT * FROM docs WHERE tag = 't2' LIMIT 9").is_empty());
    let docs = db.resolve_collection("docs").expect("test: docs");
    let found = |word: &str| docs.text_search(word, 9).expect("test: text").len();
    assert_eq!((found("crossed"), found("kept"), found("t2")), (1, 1, 0));
}

/// A statement over many rows ends, though one of them never stops changing.
#[test]
fn an_update_ends_while_one_of_its_rows_is_written_without_a_pause() {
    const ROWS: u64 = 1_000;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    db.create_metadata_collection("items").expect("test: items");
    let items = db.resolve_collection("items").expect("test: items");
    items
        .upsert((1..=ROWS).map(|id| Point::metadata_only(id, json!({ "n": id }))))
        .expect("test: rows");
    let done = Arc::new(AtomicBool::new(false));
    let writer = std::thread::spawn({
        let (db, done) = (Arc::clone(&db), Arc::clone(&done));
        move || {
            let mut round = 0;
            while !done.load(Ordering::Relaxed) {
                round += 1;
                run(
                    &db,
                    &format!("UPDATE items SET round = {round} WHERE id = 500"),
                )
                .expect("test: the busy row");
            }
            round
        }
    });
    for a in 0..5 {
        let answer = run(&db, &format!("UPDATE items SET a = {a}")).expect("test");
        assert_eq!(answer.len(), 1_000);
    }
    done.store(true, Ordering::Relaxed);
    let round = writer.join().expect("test: the busy writer");
    let fields: Map<String, Value> =
        serde_json::from_value(payload(&db, "items", 500).expect("test: row 500")).expect("test");
    assert_eq!(fields.get("a"), Some(&json!(4)));
    assert_eq!(
        fields.get("round"),
        (round > 0).then(|| json!(round)).as_ref()
    );
}
