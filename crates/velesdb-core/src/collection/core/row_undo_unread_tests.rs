//! An upsert one of its logs refuses is nowhere, at the next open too, when
//! the payload log can neither be cut nor read every payload it replaced.

use std::collections::HashMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use serde_json::{json, Value};

use crate::collection::types::Collection;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::storage::presence::fault::payloads_read;
use crate::storage::VECTOR_LOG;
use crate::DistanceMetric;

fn row(id: u64) -> Point {
    Point::new(
        id,
        vec![1.0, 0.5],
        Some(json!({ "tag": format!("old{id}") })),
    )
}

/// Makes the payload of row 2 one that does not decode.
fn damage_row_2(dir: &Path) {
    let path = dir.join("payloads.log");
    let log = std::fs::read(&path).expect("test: read");
    let at = log.windows(4).position(|w| w == b"old2");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("test: open");
    file.seek(SeekFrom::Start(at.expect("test: row 2") as u64))
        .expect("test: seek");
    file.write_all(&[1]).expect("test: damage");
}

/// Each row's payload as a caller reads it, by id; `Err` where it cannot be.
fn payloads(collection: &Collection) -> Vec<(u64, Result<Option<Value>, String>)> {
    let mut ids = collection.all_point_ids();
    ids.sort_unstable();
    ids.into_iter()
        .map(|id| {
            let read = collection.get(&[id]).map(|mut rows| {
                let row = rows.remove(0).expect("test: a row");
                row.payload
            });
            (id, read.map_err(|error| error.code().to_string()))
        })
        .collect()
}

#[test]
fn a_refused_upsert_over_an_unreadable_payload_does_not_come_back() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().to_path_buf();
    let collection =
        Collection::create(path.clone(), 2, DistanceMetric::Cosine).expect("test: create");
    collection.upsert((1..=3).map(row)).expect("test: rows");
    damage_row_2(&path);

    // Past the size after which the log takes a snapshot of itself, which
    // names the records of the write: they cannot be cut off any more.
    let big = "z".repeat(500_000);
    let refused = |id| {
        Point::new(
            id,
            vec![0.5, 1.0],
            Some(json!({ "refused": id, "big": big })),
        )
    };
    let batch: Vec<Point> = [1, 2].into_iter().chain(10..40).map(refused).collect();
    let fault = fault::fail_next_write(VECTOR_LOG);
    collection.upsert(batch).expect_err("test: refused");
    drop(fault);
    assert!(
        path.join("payloads.snapshot").is_file(),
        "premise: the log took a snapshot"
    );

    let expected = vec![
        (1, Ok(row(1).payload)),
        (2, Err("VELES-011".to_string())),
        (3, Ok(row(3).payload)),
    ];
    assert_eq!(payloads(&collection), expected, "live");
    drop(collection);
    let opened = Collection::open(path).expect("test: reopen");
    assert_eq!(payloads(&opened), expected, "reopened");
}

/// The ids `sql` returns, in its order.
fn found(collection: &Collection, sql: &str) -> Vec<u64> {
    let query = crate::velesql::Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let rows = collection.execute_query(&query, &HashMap::new());
    let rows = rows.unwrap_or_else(|e| panic!("{sql}: {e}"));
    rows.iter().map(|row| row.point.id).collect()
}

fn counted(collection: &Collection, sql: &str) -> Value {
    let query = crate::velesql::Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let answer = collection.execute_aggregate(&query, &HashMap::new());
    answer.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Asserts that a filter on `tag` answers as the rows do: row 2 by `tag`, and
/// by no other of `gone`.
fn assert_indexed(collection: &Collection, tag: &str, gone: &str) {
    let by = |tag: &str| format!("FROM docs WHERE tag = '{tag}'");
    assert_eq!(found(collection, &format!("SELECT * {}", by(tag))), [2]);
    let none: [u64; 0] = [];
    assert_eq!(found(collection, &format!("SELECT * {}", by(gone))), none);
    for (tag, rows) in [(tag, 1), (gone, 0)] {
        let count = counted(collection, &format!("SELECT COUNT(*) AS n {}", by(tag)));
        assert_eq!(count["n"], json!(rows), "{tag}");
    }
    let mut ordered = found(collection, "SELECT * FROM docs ORDER BY tag LIMIT 9");
    ordered.sort_unstable();
    assert_eq!(ordered, [1, 2, 3]);
}

/// A refused write leaves the payload mirror and the index of a field as they
/// were: its undo reads no payload, so none that cannot be read is missing.
#[test]
fn a_refused_write_reads_no_payload_to_undo_itself() {
    for indexed in [false, true] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let collection = Collection::create(dir.path().to_path_buf(), 2, DistanceMetric::Cosine)
            .expect("test: create");
        collection.upsert((1..=3).map(row)).expect("test: rows");
        if indexed {
            collection.create_index("tag").expect("test: index");
        } else {
            collection.build_payload_mirror();
        }
        let refused = Point::new(2, vec![0.5, 1.0], Some(json!({ "tag": "refused" })));
        let log = fault::fail_next_fsync(VECTOR_LOG);
        let before = payloads_read();
        collection.upsert([refused]).expect_err("test: refused");
        drop(log);
        assert_eq!(payloads_read() - before, 1, "the payload it would replace");
        assert_indexed(&collection, "old2", "refused");
    }
}

/// A row stated again over a payload that does not decode leaves no entry
/// under the value the index had for it.
#[test]
fn an_index_forgets_the_value_of_a_payload_that_no_longer_reads() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 2, DistanceMetric::Cosine)
        .expect("test: create");
    collection.upsert((1..=3).map(row)).expect("test: rows");
    collection.create_index("tag").expect("test: index");
    damage_row_2(dir.path());

    let stated = Point::new(2, vec![0.5, 1.0], Some(json!({ "tag": "new2" })));
    collection.upsert([stated]).expect("test: stated again");
    assert_indexed(&collection, "new2", "old2");

    collection.delete(&[2]).expect("test: deleted");
    let count = counted(
        &collection,
        "SELECT COUNT(*) AS n FROM docs WHERE tag = 'old2'",
    );
    assert_eq!(count["n"], json!(0));
}
