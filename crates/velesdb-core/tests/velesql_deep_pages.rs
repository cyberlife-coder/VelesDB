#![cfg(feature = "persistence")]

//! A page that no engine cuts is returned in full however deep it starts: a
//! scan without an `ORDER BY`, or by `id`, skips its `OFFSET` past row
//! `MAX_SELECT_LIMIT` too. Only a page that holds its leading rows — ranked,
//! fused, reshaped or ordered by anything but `id` — is refused past that
//! row (`V024`), never answered short.

use std::collections::{HashMap, HashSet};
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, Point, SearchResult};

const ROWS: u64 = 100_050;

fn database() -> (tempfile::TempDir, Database) {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_metadata_collection("m").expect("test: create");
    let m = db.get_metadata_collection("m").expect("test: get");
    m.upsert(
        (0..ROWS)
            .map(|id| Point::metadata_only(id, serde_json::json!({"k": 1, "rank": ROWS - id})))
            .collect::<Vec<_>>(),
    )
    .expect("test: upsert");
    (dir, db)
}

fn query(db: &Database, sql: &str) -> velesdb_core::Result<Vec<SearchResult>> {
    db.execute_query(&Parser::parse(sql).expect("test: parse"), &HashMap::new())
}

fn ids(db: &Database, sql: &str) -> Vec<u64> {
    query(db, sql)
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .iter()
        .map(|row| row.point.id)
        .collect()
}

#[test]
fn a_scan_returns_every_page_in_full_past_the_deepest_ranked_row() {
    let (_dir, db) = database();
    let from = |first: u64| (first..first + 10).collect::<Vec<_>>();
    for (sql, page) in [
        (
            "SELECT * FROM m ORDER BY id LIMIT 10 OFFSET 99995",
            from(99_995),
        ),
        (
            "SELECT * FROM m ORDER BY id LIMIT 10 OFFSET 100010",
            from(100_010),
        ),
        (
            "SELECT * FROM m WHERE k = 1 ORDER BY id LIMIT 10 OFFSET 100010",
            from(100_010),
        ),
        (
            "SELECT * FROM m ORDER BY id DESC LIMIT 10 OFFSET 100040",
            (0..10).rev().collect(),
        ),
    ] {
        assert_eq!(ids(&db, sql), page, "{sql}");
    }
    for (sql, rows) in [
        ("SELECT * FROM m WHERE k = 1 LIMIT 10 OFFSET 99995", 10),
        ("SELECT * FROM m LIMIT 10 OFFSET 100010", 10),
        ("SELECT * FROM m WHERE k = 1 OFFSET 100045", 5),
    ] {
        let page = ids(&db, sql);
        let distinct: HashSet<_> = page.iter().collect();
        assert_eq!((page.len(), distinct.len()), (rows, rows), "{sql}");
    }
}

#[test]
fn a_page_that_holds_its_leading_rows_is_refused_past_the_deepest_row() {
    let (_dir, db) = database();
    for sql in [
        "SELECT * FROM m ORDER BY rank LIMIT 10 OFFSET 99995",
        "SELECT * FROM m ORDER BY id, rank OFFSET 99995",
        "SELECT DISTINCT k FROM m LIMIT 10 OFFSET 99995",
    ] {
        let error = query(&db, sql).expect_err(sql).to_string();
        assert!(error.contains("V024"), "{sql}: {error}");
    }
    assert_eq!(
        ids(&db, "SELECT * FROM m ORDER BY rank LIMIT 10 OFFSET 99990"),
        (50..60).rev().collect::<Vec<_>>(),
        "the deepest ranked page is answered"
    );
}
