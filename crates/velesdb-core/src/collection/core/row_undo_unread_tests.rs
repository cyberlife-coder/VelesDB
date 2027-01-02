//! An upsert one of its logs refuses is nowhere, at the next open too, when
//! the payload log can neither be cut nor read every payload it replaced.

use std::collections::HashMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use serde_json::{json, Value};

use crate::collection::types::Collection;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::storage::presence::fault::at_a_look_after;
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
            let read = collection.try_get(&[id]).map(|mut rows| {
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

/// A payload that cannot be read once a refused write is taken back is not one
/// the row lacks: a filter no index answers finds the row by it.
#[test]
fn a_filter_finds_a_row_whose_payload_was_not_read_back() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 2, DistanceMetric::Cosine)
        .expect("test: create");
    collection.upsert((1..=3).map(row)).expect("test: rows");
    collection.build_payload_mirror();
    let refused = Point::new(2, vec![0.5, 1.0], Some(json!({ "tag": "refused" })));
    let log = fault::fail_next_fsync(VECTOR_LOG);
    // The write reads the payload it replaces, and its undo the one it stored,
    // then the one it put back.
    let put_back = at_a_look_after("a payload", 2);
    collection.upsert([refused]).expect_err("test: refused");
    drop((log, put_back));
    let sql = "SELECT * FROM docs WHERE tag = 'old2' LIMIT 9";
    let query = crate::velesql::Parser::parse(sql).expect("test: parse");
    let found = collection
        .execute_query(&query, &HashMap::new())
        .expect("test: found");
    let ids: Vec<u64> = found.iter().map(|row| row.point.id).collect();
    assert_eq!(ids, [2]);
}
