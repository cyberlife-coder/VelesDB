//! A statement that selects the rows it writes reads their payloads first:
//! one it cannot read is not an absent one. The statement fails with the
//! error of the read, and nothing of it is written (`collection/core/row_changes.rs`).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::Database;
use crate::collection::graph::GraphSchema;
use crate::error::{Error, Result};
use crate::storage::presence::fault;
use crate::{DistanceMetric, Point, SearchResult};

/// One collection of each kind.
pub(super) const KINDS: [&str; 3] = ["docs", "kg", "items"];

fn payload(id: u64) -> Value {
    json!({ "tag": format!("old{id}"), "keep": id })
}

/// Rows 1 to 3 in each of [`KINDS`].
fn database(dir: &Path) -> Database {
    let db = Database::open(dir).expect("test: database");
    fill(&db, payload);
    db
}

/// Rows 1 to 3 in each of [`KINDS`], created in `db`, `payload` those of
/// their ids.
pub(super) fn fill(db: &Database, payload: impl Fn(u64) -> Value) {
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: docs");
    db.create_graph_collection("kg", GraphSchema::schemaless())
        .expect("test: kg");
    db.create_metadata_collection("items").expect("test: items");
    for name in KINDS {
        let vector = if name == "docs" {
            vec![1.0, 0.0]
        } else {
            Vec::new()
        };
        db.resolve_collection(name)
            .expect("test: registered")
            .upsert((1..=3).map(|id| Point::new(id, vector.clone(), Some(payload(id)))))
            .expect("test: rows");
    }
}

pub(super) fn run(db: &Database, sql: &str) -> Result<Vec<SearchResult>> {
    let query = crate::velesql::Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    db.execute_query(&query, &HashMap::new())
}

pub(super) fn payloads(db: &Database, name: &str) -> Vec<Option<Value>> {
    db.resolve_collection(name)
        .expect("test: registered")
        .get(&[1, 2, 3])
        .expect("test: read")
        .into_iter()
        .map(|row| row.and_then(|row| row.payload))
        .collect()
}

fn all_as_stored() -> Vec<Option<Value>> {
    (1..=3).map(|id| Some(payload(id))).collect()
}

fn assert_refused(answer: Result<Vec<SearchResult>>, what: &str) {
    match answer {
        Err(Error::Io(_)) => {}
        Err(other) => panic!("{what}: not the error of the read: {other}"),
        Ok(rows) => panic!("{what}: answered ok, {} rows", rows.len()),
    }
}

/// The first byte of the tag of a row in its payload log, made one no JSON
/// text holds: the payload is there, and does not decode.
pub(super) struct Damaged {
    log: PathBuf,
    at: u64,
}

impl Damaged {
    pub(super) fn row(dir: &Path, name: &str, id: u64) -> Self {
        let log = dir.join(name).join("payloads.log");
        let mut bytes = Vec::new();
        std::fs::File::open(&log)
            .and_then(|mut file| file.read_to_end(&mut bytes))
            .expect("test: log");
        let tag = format!("old{id}");
        let at = bytes
            .windows(tag.len())
            .position(|window| window == tag.as_bytes())
            .expect("test: the payload is in the log");
        let damaged = Self { log, at: at as u64 };
        damaged.write(b"\x01");
        damaged
    }

    /// Makes the payload whole again, where it is.
    pub(super) fn repair(self) {
        self.write(b"o");
    }

    fn write(&self, byte: &[u8]) {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(&self.log)
            .expect("test: log");
        file.seek(SeekFrom::Start(self.at)).expect("test: seek");
        file.write_all(byte).expect("test: damage");
    }
}

/// Runs `sql` with the payload of row 2 undecodable: it is refused, and
/// each row is as it was, now and after a reopen.
fn refused_whole(name: &str, sql: &str) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let damaged = Damaged::row(dir.path(), name, 2);

    let answer = run(&db, sql);

    damaged.repair();
    assert_eq!(payloads(&db, name), all_as_stored(), "{sql}: in memory");
    assert_refused(answer, sql);
    drop(db);
    let db = Database::open(dir.path()).expect("test: reopen");
    assert_eq!(payloads(&db, name), all_as_stored(), "{sql}: on disk");
}

#[test]
fn an_update_does_not_write_back_a_row_without_the_payload_it_cannot_read() {
    for name in KINDS {
        refused_whole(name, &format!("UPDATE {name} SET x = 1 WHERE id = 2"));
    }
}

/// Every row is read before one is written: a statement over several rows of
/// which one is unreadable leaves none applied.
#[test]
fn an_update_of_several_rows_applies_none_when_one_cannot_be_read() {
    for name in KINDS {
        refused_whole(name, &format!("UPDATE {name} SET x = 1"));
    }
}

/// `tag IS NULL` holds on a row without a payload: read as one, the row was
/// removed for a field it has.
#[test]
fn a_delete_does_not_remove_a_row_for_the_payload_it_cannot_read() {
    for name in KINDS {
        refused_whole(name, &format!("DELETE FROM {name} WHERE tag IS NULL"));
    }
}

/// A row a secondary index names is read all the same.
#[test]
fn an_update_through_an_index_is_refused_too() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let docs = db.resolve_collection("docs").expect("test: docs");
    docs.create_index("keep").expect("test: index");
    let damaged = Damaged::row(dir.path(), "docs", 2);

    let answer = run(&db, "UPDATE docs SET x = 1 WHERE keep >= 2");

    damaged.repair();
    assert_eq!(payloads(&db, "docs"), all_as_stored());
    assert_refused(answer, "UPDATE through an index");
}

/// The system fails one read, and the next would succeed: the write that
/// follows would store what the statement made of nothing.
#[test]
fn an_update_whose_read_the_system_fails_once_writes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());

    for name in KINDS {
        // The rows it selects, each read once.
        for look in 0..3 {
            let unread = fault::at_a_look_after("a payload", look);
            let answer = run(&db, &format!("UPDATE {name} SET x = 1"));
            drop(unread);
            assert_eq!(payloads(&db, name), all_as_stored(), "{name}: read {look}");
            assert_refused(answer, name);
        }
        run(&db, &format!("UPDATE {name} SET x = 1")).expect("test: readable again");
        let written = payloads(&db, name);
        let expected = json!({ "tag": "old2", "keep": 2, "x": 1 });
        assert_eq!(written[1], Some(expected), "{name}");
    }
}

#[test]
fn a_delete_whose_read_the_system_fails_once_removes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());

    for name in KINDS {
        for look in 0..3 {
            let unread = fault::at_a_look_after("a payload", look);
            let answer = run(&db, &format!("DELETE FROM {name} WHERE tag IS NULL"));
            drop(unread);
            assert_eq!(payloads(&db, name), all_as_stored(), "{name}: read {look}");
            assert_refused(answer, name);
        }
    }
}

/// Only the rows a statement reads can refuse it: what names its ids goes on
/// beside a damaged row, and the damaged row can be stated again or deleted,
/// which is the way out.
#[test]
fn a_damaged_row_refuses_only_what_reads_it() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let _damaged = Damaged::row(dir.path(), name, 2);

        run(&db, &format!("UPDATE {name} SET x = 1 WHERE id = 1")).expect("row 1 is whole");
        let collection = db.resolve_collection(name).expect("test: registered");
        let row = collection.get(&[1]).expect("test: read").remove(0);
        let written = json!({ "tag": "old1", "keep": 1, "x": 1 });
        assert_eq!(row.and_then(|row| row.payload), Some(written));

        run(&db, &format!("DELETE FROM {name} WHERE id = 2")).expect("named, not read");
        run(&db, &format!("UPDATE {name} SET x = 2")).expect("every row left reads");
    }

    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let _damaged = Damaged::row(dir.path(), "items", 2);
    run(&db, "UPSERT INTO items (id, tag) VALUES (2, 'new')").expect("stated, not read");
    run(&db, "UPDATE items SET x = 2").expect("every row reads");
    let expected = json!({ "tag": "new", "x": 2 });
    assert_eq!(payloads(&db, "items")[1], Some(expected));
}
