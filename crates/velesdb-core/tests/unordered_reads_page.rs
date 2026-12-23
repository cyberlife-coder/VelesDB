//! A read without an `ORDER BY` returns its rows in one order, whatever its
//! `OFFSET` and `LIMIT`: its pages neither skip a row nor repeat one. A
//! scan's order is ascending id, whichever route the engine takes for a page.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point, SearchResult};

/// Enough rows that `k = 1` leaves over 1,000 of them: the planner compares
/// the cost of an index's candidates with a scan's only past that number.
const ROWS: u64 = 2_400;
const PAGE: usize = 37;

/// `0..ROWS`, each once, in an order unrelated to the ids'.
fn shuffled() -> Vec<u64> {
    let mut ids: Vec<u64> = (0..ROWS).collect();
    ids.sort_unstable_by_key(|id| id.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    ids
}

/// Three rows in five hold "google", as a word of the text or a part of one.
fn text(id: u64) -> &'static str {
    match id % 5 {
        0 => "the google page",
        1 => "analytics.google.com",
        2 => "googleplex",
        3 => "nothing here",
        _ => "another word",
    }
}

fn payload(id: u64) -> serde_json::Value {
    json!({"k": id % 2, "n": id, "t": text(id), "h": id % 60, "kind": format!("t{}", id % 3)})
}

/// The same rows in a vector collection `docs` and a metadata collection
/// `meta`, written in a shuffled order; one row of `docs` in seven cites row
/// 0, and `docs` holds an index on `k` when `indexed`.
fn database(indexed: bool) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: directory");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: docs");
    db.create_metadata_collection("meta").expect("test: meta");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let meta = db.get_metadata_collection("meta").expect("test: meta");
    for ids in shuffled().chunks(400) {
        let rows = ids.iter().map(|&id| {
            let x = f32::from(u16::try_from(id).expect("test: small"));
            Point::new(id, vec![1.0, x], Some(payload(id)))
        });
        docs.upsert(rows.collect::<Vec<_>>()).expect("test: rows");
        let rows = ids.iter().map(|&id| Point::metadata_only(id, payload(id)));
        meta.upsert(rows.collect::<Vec<_>>())
            .expect("test: metadata rows");
    }
    for id in (0..ROWS).step_by(7) {
        let edge = GraphEdge::new(id, id, 0, "CITES").expect("test: edge");
        docs.add_edge(edge).expect("test: cite");
    }
    if indexed {
        docs.create_index("k").expect("test: index");
    }
    (dir, db)
}

fn run(db: &Database, sql: &str) -> Vec<SearchResult> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    db.execute_query(&query, &HashMap::new())
        .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
}

/// The rows of every page of [`PAGE`], end to end, as `read` prints each.
fn pages<T>(db: &Database, sql: &str, read: impl Fn(&SearchResult) -> T) -> Vec<T> {
    let mut rows = Vec::new();
    loop {
        let page = run(db, &format!("{sql} LIMIT {PAGE} OFFSET {}", rows.len()));
        let last = page.len() < PAGE;
        rows.extend(page.iter().map(&read));
        if last {
            return rows;
        }
    }
}

/// A scan's `WHERE` and the ids of the rows it matches.
type Scan = (&'static str, fn(u64) -> bool);

/// Every scan shape, and the ids of the rows it reads.
fn scans() -> Vec<Scan> {
    vec![
        ("", |_| true),
        ("WHERE k = 1", |id| id % 2 == 1),
        ("WHERE k = 1 AND n > 100", |id| id % 2 == 1 && id > 100),
        ("WHERE k != 0", |id| id % 2 == 1),
        ("WHERE n >= 0", |_| true),
        ("WHERE NOT k = 1", |id| id.is_multiple_of(2)),
        ("WHERE k = 1 OR n < 50", |id| id % 2 == 1 || id < 50),
        ("WHERE k IN (0, 1)", |_| true),
        ("WHERE t LIKE '%google%'", |id| id % 5 < 3),
        ("WHERE t ILIKE '%GOOGLE%'", |id| id % 5 < 3),
        ("WHERE t LIKE '%google%' AND k = 0", |id| {
            id % 5 < 3 && id.is_multiple_of(2)
        }),
        ("WHERE id IN (900, 7, 300)", |id| {
            [900, 7, 300].contains(&id)
        }),
    ]
}

/// Whether the pages of each scan are its rows by ascending id; what
/// differs, if not.
fn broken_scans(db: &Database, collection: &str) -> Vec<String> {
    let mut broken = Vec::new();
    for (condition, reads) in scans() {
        let sql = format!("SELECT * FROM {collection} {condition}");
        let paged = pages(db, &sql, |row| row.point.id);
        let expected: Vec<u64> = (0..ROWS).filter(|&id| reads(id)).collect();
        if paged != expected {
            let distinct: std::collections::HashSet<_> = paged.iter().collect();
            broken.push(format!(
                "{sql}: {} rows, {} distinct, of {}; ascending: {}",
                paged.len(),
                distinct.len(),
                expected.len(),
                paged.is_sorted()
            ));
        }
    }
    broken
}

#[test]
fn the_pages_of_a_scan_are_its_rows_by_ascending_id() {
    let (_dir, db) = database(false);
    let mut broken = broken_scans(&db, "docs");
    broken.extend(broken_scans(&db, "meta"));
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

#[test]
fn the_pages_of_an_indexed_scan_are_its_rows_by_ascending_id() {
    let (_dir, db) = database(true);
    let broken = broken_scans(&db, "docs");
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// A row written again, or after others were deleted, takes its place by id:
/// the payload mirror holds it last and a store where its hash map puts it.
#[test]
fn a_row_written_again_keeps_its_place() {
    let (_dir, db) = database(false);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let _ = pages(&db, "SELECT * FROM docs WHERE k != 0", |row| row.point.id);
    docs.delete(&[1, 3, 5]).expect("test: delete");
    let again = [3_u64, 1, 5].map(|id| Point::new(id, vec![1.0, 0.5], Some(payload(id))));
    docs.upsert(again.to_vec()).expect("test: written again");
    let broken = broken_scans(&db, "docs");
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// The other shapes read without an `ORDER BY`: the pages of each are its
/// whole result, row for row.
#[test]
fn the_pages_of_every_other_unordered_read_are_windows_of_it() {
    let (_dir, db) = database(true);
    let shapes = [
        "SELECT DISTINCT kind, h FROM docs",
        "SELECT * FROM docs JOIN meta ON docs.n = meta.n WHERE docs.h < 10",
        "SELECT * FROM docs LEFT JOIN meta ON docs.n = meta.n WHERE docs.h = 3",
        "SELECT * FROM docs WHERE h = 1 UNION SELECT * FROM docs WHERE h < 9",
        "SELECT * FROM docs WHERE h < 9 INTERSECT SELECT * FROM docs WHERE k = 1",
        "SELECT * FROM docs WHERE h < 9 EXCEPT SELECT * FROM docs WHERE k = 1",
        "SELECT n FROM docs WHERE t LIKE '%googleplex%' AND h < 40",
        "SELECT * FROM docs AS d WHERE MATCH (d)-[:CITES]->(t)",
        "SELECT * FROM docs AS d WHERE h = 1 OR MATCH (d)-[:CITES]->(t)",
    ];
    let read = |row: &SearchResult| {
        let payload = row.point.payload.clone().unwrap_or_default();
        (row.point.id, payload.to_string())
    };
    let mut broken = Vec::new();
    for sql in shapes {
        let whole: Vec<_> = run(&db, &format!("{sql} LIMIT 1000"))
            .iter()
            .map(read)
            .collect();
        assert!(whole.len() > PAGE, "CONTROL: {sql} fills more than a page");
        assert!(whole.len() < 1000, "CONTROL: {sql} is read whole");
        let paged = pages(&db, sql, read);
        if paged != whole {
            let kept = paged.iter().filter(|row| whole.contains(row)).count();
            let (paged, whole) = (paged.len(), whole.len());
            broken.push(format!(
                "{sql}: {paged} rows, {kept} of the {whole} read whole"
            ));
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// The groups of a `GROUP BY`, as the aggregation endpoint returns them.
fn groups(db: &Database, sql: &str) -> Vec<serde_json::Value> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    let answer = db
        .execute_aggregate(&query, &HashMap::new())
        .unwrap_or_else(|e| panic!("aggregate {sql}: {e}"));
    answer.as_array().cloned().expect("test: one row per group")
}

#[test]
fn the_pages_of_a_group_by_are_windows_of_its_groups() {
    let (_dir, db) = database(true);
    for sql in [
        "SELECT h, COUNT(*) FROM docs GROUP BY h",
        "SELECT h, SUM(n) AS s FROM docs WHERE k != 0 GROUP BY h",
        "SELECT h, AVG(n) AS a FROM docs WHERE t LIKE '%google%' GROUP BY h",
    ] {
        let whole = groups(&db, &format!("{sql} LIMIT 1000"));
        assert!(whole.len() > 29, "CONTROL: {sql} has many groups");
        let pages: Vec<_> = (0..whole.len().div_ceil(7))
            .flat_map(|page| groups(&db, &format!("{sql} LIMIT 7 OFFSET {}", 7 * page)))
            .collect();
        assert_eq!(pages, whole, "{sql}");
    }
}
