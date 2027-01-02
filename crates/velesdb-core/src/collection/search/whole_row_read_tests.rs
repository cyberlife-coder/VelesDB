//! A read finds a row as one write left it: never the vector of one with the
//! payload of another, nor anything of a write that was refused.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;

use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::Result;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::velesql::Parser;

const ROWS: [u64; 4] = [1, 2, 3, 4];
const READS: usize = 400;
/// A write of this many or more is refused.
const REFUSED: u16 = 1000;

/// The rows of a write numbered `n`: in the vector as in the payload.
fn rows(n: u16) -> Vec<Point> {
    let row = |id| Point::new(id, vec![f32::from(n), 1.0], Some(json!({ "n": n })));
    ROWS.map(row).to_vec()
}

type Read = (&'static str, fn(&Collection) -> Vec<Point>);

/// Every way to read a vector and its payload.
const READ_BY: [Read; 6] = [
    ("get", |col| {
        let rows = col.get(&ROWS).expect("test: read");
        rows.into_iter().flatten().collect()
    }),
    ("scroll", |col| {
        let page = col.scroll_batch(None, 10, None).expect("test: scroll");
        page.points
    }),
    ("SELECT", |col| select(col, "SELECT * FROM c LIMIT 10")),
    ("SELECT, filtered", |col| {
        select(col, "SELECT * FROM c WHERE n >= 0 LIMIT 10")
    }),
    ("NEAR", |col| {
        select(col, "SELECT * FROM c WHERE vector NEAR $v LIMIT 10")
    }),
    ("NEAR, filtered", |col| {
        select(
            col,
            "SELECT * FROM c WHERE vector NEAR $v AND n >= 0 LIMIT 10",
        )
    }),
];

fn select(col: &Collection, sql: &str) -> Vec<Point> {
    let query = Parser::parse(sql).expect("test: parse");
    let params = HashMap::from([("v".to_owned(), json!([0.0, 0.0]))]);
    let found = col.execute_query(&query, &params).expect("test: select");
    found.into_iter().map(|row| row.point).collect()
}

/// Stops the writer when the reads end, by a panic too.
struct Stops<'a>(&'a AtomicBool);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Rewrites every row with `write`, one time in two refused by the vector log
/// once the payloads are stored.
fn keep_writing(col: &Collection, write: Write, stop: &AtomicBool) {
    let mut n = 0;
    while !stop.load(Ordering::Relaxed) {
        n = (n + 1) % REFUSED;
        write(col, &rows(n)).expect("test: write");
        let refusal = fault::fail_next_fsync("vector WAL");
        write(col, &rows(REFUSED + n)).expect_err("test: refused");
        drop(refusal);
    }
}

type Write = fn(&Collection, &[Point]) -> Result<()>;

fn wrong(page: &[Point]) -> Option<String> {
    if page.len() != ROWS.len() {
        return Some(format!("{} rows", page.len()));
    }
    page.iter().find_map(|row| {
        let of_payload = row.payload.as_ref().and_then(|p| p["n"].as_f64());
        let of_vector = f64::from(*row.vector.first()?);
        let whole = of_payload == Some(of_vector) && of_vector < f64::from(REFUSED);
        (!whole).then(|| format!("row {}: vector {of_vector}, payload {of_payload:?}", row.id))
    })
}

/// What each read finds wrong while `write` rewrites the rows.
fn found_wrong(write: Write) -> Vec<String> {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: create");
    col.upsert(rows(0)).expect("test: upsert");
    let stop = AtomicBool::new(false);

    std::thread::scope(|threads| {
        threads.spawn(|| keep_writing(&col, write, &stop));
        let _stops = Stops(&stop);
        let read = |&(name, read): &Read| {
            let found = (0..READS).find_map(|_| wrong(&read(&col)));
            found.map(|found| format!("{name}: {found}"))
        };
        READ_BY.iter().filter_map(read).collect()
    })
}

#[test]
fn a_read_finds_the_rows_of_an_upsert_whole() {
    let found = found_wrong(|col, rows| col.upsert(rows.to_vec()));
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn a_read_finds_the_rows_of_a_bulk_write_whole() {
    let found = found_wrong(|col, rows| col.upsert_bulk(rows).map(drop));
    assert!(found.is_empty(), "{found:#?}");
}
