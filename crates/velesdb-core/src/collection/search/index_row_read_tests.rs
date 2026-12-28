//! A read that takes its ids from a secondary index finds the rows the stores
//! hold: none of a write that was refused, and each in the order of the value
//! it is returned with.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::json;

use crate::collection::core::write_hooks::pause_between_row_stores;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::index::wal_framing::fault;
use crate::index::JsonValue;
use crate::point::Point;
use crate::velesql::Parser;

/// A row whose `g` is 1 for an `n` below 50, 2 above, and whose `m` is `n`.
fn row(id: u64, n: i64) -> Point {
    let g = if n < 50 { 1 } else { 2 };
    Point::new(id, vec![1.0, 0.0], Some(json!({ "n": n, "m": n, "g": g })))
}

/// Rows 0 to 3, each `n` its id plus one, among 500 others whose `n` is far
/// above; indexed on `n`, one row a value, and on `g`, many.
fn indexed(dir: &std::path::Path) -> Collection {
    let col = Collection::create(dir.join("c"), 2, DistanceMetric::Euclidean).expect("test");
    col.create_index("n").expect("test: index");
    col.create_index("g").expect("test: index");
    let n = |id: u32| i64::from(if id < 4 { id + 1 } else { id + 100 });
    col.upsert((0..500).map(|id| row(u64::from(id), n(id))))
        .expect("test: rows");
    col
}

/// The `(id, n)` of each row `sql` returns.
fn select(col: &Collection, sql: &str) -> Vec<(u64, i64)> {
    let query = Parser::parse(sql).expect("test: parse");
    let found = col
        .execute_query(&query, &HashMap::new())
        .expect("test: select");
    let n = |row: &Point| row.payload.as_ref().and_then(|p| p["n"].as_i64());
    found
        .into_iter()
        .map(|r| (r.point.id, n(&r.point).expect("test: n")))
        .collect()
}

/// What `read` answers when it starts between the two stores of a write that
/// moves rows 0 and 1 to the other end of the indexes, then is refused.
fn during_a_refused_write<T: Send + 'static>(
    col: &Collection,
    read: impl FnOnce(&Collection) -> T + Send + 'static,
) -> T {
    let reading = Rc::new(RefCell::new(None));
    let (started, reader) = (Rc::clone(&reading), col.clone());
    let pause = pause_between_row_stores(move || {
        let read = std::thread::spawn(move || read(&reader));
        // Long enough for a read that waits for nothing to reach the index.
        std::thread::sleep(Duration::from_millis(100));
        *started.borrow_mut() = Some(read);
    });
    let refusal = fault::fail_next_fsync("vector WAL");
    col.upsert([row(0, 9000), row(1, 9001)])
        .expect_err("test: refused");
    drop((refusal, pause));
    let read = reading.borrow_mut().take().expect("test: the write paused");
    read.join().expect("test: read")
}

#[test]
fn an_index_answers_nothing_of_a_refused_write() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = indexed(dir.path());
    let wrong: Vec<_> = [
        "SELECT * FROM c WHERE n = 1 LIMIT 100",
        "SELECT * FROM c WHERE n = 1 ORDER BY id LIMIT 100",
        "SELECT * FROM c WHERE n = 2 AND n < 50 LIMIT 100",
        "SELECT * FROM c WHERE n IN (1, 2) LIMIT 100",
        "SELECT * FROM c WHERE g = 1 LIMIT 100",
        "SELECT * FROM c WHERE g = 1 ORDER BY id LIMIT 100",
        "SELECT * FROM c WHERE n < 50 LIMIT 100",
        "SELECT * FROM c WHERE n < 50 ORDER BY id LIMIT 100",
        "SELECT * FROM c ORDER BY n LIMIT 2",
        "SELECT * FROM c ORDER BY n DESC LIMIT 2",
        "SELECT * FROM c ORDER BY n, id LIMIT 2",
        "SELECT * FROM c ORDER BY n, m LIMIT 2",
        "SELECT * FROM c WHERE n > 0 ORDER BY n LIMIT 2",
    ]
    .into_iter()
    .filter_map(|sql| {
        let stored = select(&col, sql);
        assert!(!stored.is_empty(), "{sql}");
        let read = during_a_refused_write(&col, move |col| select(col, sql));
        (read != stored).then(|| format!("{sql}: {read:?}, stored {stored:?}"))
    })
    .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The ids a join and an `=` take from an index. A key every row has left is
/// one the index does not know, and the read falls back on a scan: only a key
/// that keeps some of its rows shows the others missing.
#[test]
fn an_index_names_every_row_of_a_key_beside_a_refused_write() {
    fn key() -> JsonValue {
        JsonValue::from_json(&json!(1)).expect("test: a key")
    }
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = indexed(dir.path());
    let looked_up = during_a_refused_write(&col, |col| col.secondary_index_lookup("g", &key()));
    let joined = during_a_refused_write(&col, |col| col.indexed_ids("g", [&key()]));
    for ids in [looked_up, joined] {
        let mut ids = ids.expect("test: an index on g");
        ids.sort_unstable();
        assert_eq!(ids, [0, 1, 2, 3]);
    }
}

/// Stops the writer when the reads end, by a panic too.
struct Stops<'a>(&'a AtomicBool);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[test]
fn an_order_an_index_gives_is_that_of_the_rows_returned() {
    const READS: usize = 400;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = indexed(dir.path());
    let stop = AtomicBool::new(false);
    std::thread::scope(|threads| {
        threads.spawn(|| {
            let mut turn = 0;
            while !stop.load(Ordering::Relaxed) {
                turn = (turn + 1) % 4;
                let batch = (0..4).map(|id| {
                    row(
                        id,
                        i64::from((u32::try_from(id).unwrap_or(0) + turn) % 4 + 1),
                    )
                });
                col.upsert(batch).expect("test: write");
            }
        });
        let _stops = Stops(&stop);
        for sql in [
            "SELECT * FROM c ORDER BY n LIMIT 2",
            "SELECT * FROM c ORDER BY n, id LIMIT 2",
            "SELECT * FROM c ORDER BY n, m LIMIT 2",
            "SELECT * FROM c WHERE n > 0 ORDER BY n LIMIT 2",
        ] {
            for _ in 0..READS {
                let read: Vec<i64> = select(&col, sql).into_iter().map(|(_, n)| n).collect();
                assert_eq!(read, [1, 2], "{sql}");
            }
        }
    });
}
