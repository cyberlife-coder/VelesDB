//! A MATCH answers from one state of each node: the row it returns holds the
//! vector that was scored and the payload written with it, whatever is
//! written while it runs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::point::{Point, SearchResult};
use crate::velesql::Parser;

const ROWS: u8 = 60;
const READS: usize = 300;

/// The statements that score a row, then sort it, then return it. Under a
/// distance, `similarity(…) > 1000` reads "nearer than 1000": every row.
const RANKED: [&str; 4] = [
    "MATCH (n) WHERE vector NEAR $v RETURN n LIMIT 40",
    "MATCH (n) RETURN n ORDER BY similarity(n.vector, $v) DESC LIMIT 40",
    "MATCH (n) WHERE similarity(n.vector, $v) > 1000 RETURN n LIMIT 40",
    "MATCH (n) WHERE similarity(n.vector, $v) > 1000 RETURN n \
     ORDER BY similarity() DESC LIMIT 40",
];

fn at(id: u8, distance: u8) -> Point {
    let payload = serde_json::json!({ "d": distance });
    Point::new(id.into(), vec![f32::from(distance), 0.0], Some(payload))
}

/// Stops the writer when the reads end, by a panic too.
struct Stops<'a>(&'a AtomicBool);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Moves every row about, and deletes one in three before it comes back.
fn keep_writing(col: &Collection, stop: &AtomicBool) {
    let mut round = 0_u8;
    while !stop.load(Ordering::Relaxed) {
        round = round.wrapping_add(7);
        for id in 0..ROWS {
            if id % 3 == 0 {
                col.delete(&[id.into()]).expect("test: delete");
            }
            col.upsert([at(id, id.wrapping_mul(31).wrapping_add(round))])
                .expect("test: upsert");
        }
    }
}

/// What is wrong with a page of rows at a distance from the origin, if
/// anything.
fn wrong(sql: &str, page: &[SearchResult]) -> Option<String> {
    let distance = |row: &SearchResult| row.point.vector.first().copied();
    if page.is_empty() {
        return Some(format!("{sql}: no row"));
    }
    for row in page {
        let Some(stored) = distance(row) else {
            return Some(format!("{sql}: row {} has no vector", row.point.id));
        };
        let payload = row.point.payload.as_ref().map(|payload| &payload["d"]);
        if payload.and_then(serde_json::Value::as_f64) != Some(f64::from(stored)) {
            return Some(format!("{sql}: vector {stored}, payload {payload:?}"));
        }
        if row.component_scores.is_some() && row.score.to_bits() != stored.to_bits() {
            return Some(format!("{sql}: vector {stored}, score {}", row.score));
        }
    }
    let ranked = !sql.contains("RETURN n LIMIT") || sql.contains("NEAR");
    (ranked && !page.is_sorted_by_key(distance)).then(|| format!("{sql}: out of order"))
}

/// What `read` finds wrong in `READS` answers, while every row is rewritten.
fn while_writing(read: impl Fn(&Collection) -> Option<String>) -> Option<String> {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: create");
    col.upsert((0..ROWS).map(|id| at(id, id)))
        .expect("test: upsert");
    let stop = AtomicBool::new(false);

    std::thread::scope(|threads| {
        threads.spawn(|| keep_writing(&col, &stop));
        let _stops = Stops(&stop);
        (0..READS).find_map(|_| read(&col))
    })
}

fn origin() -> HashMap<String, serde_json::Value> {
    HashMap::from([("v".to_owned(), serde_json::json!([0.0, 0.0]))])
}

#[test]
fn a_match_returns_the_vectors_it_ranked() {
    let params = origin();
    let found: Vec<String> = RANKED
        .iter()
        .filter_map(|sql| {
            let query = Parser::parse(sql).expect("test: parse");
            while_writing(|col| {
                let page = col.execute_query(&query, &params).expect("test: match");
                wrong(sql, &page)
            })
        })
        .collect();

    assert!(found.is_empty(), "{found:#?}");
}

/// The entry point REST `/match` uses: rows sorted by the distance they carry
/// as their score.
#[test]
fn an_ordered_match_is_sorted_by_the_scores_it_returns() {
    let params = origin();
    let query = Parser::parse(
        "MATCH (n) WHERE similarity(n.vector, $v) > 1000 RETURN n \
         ORDER BY similarity(n.vector, $v) DESC LIMIT 40",
    )
    .expect("test: parse");
    let clause = query.match_clause.expect("test: a MATCH");

    let found = while_writing(|col| {
        let rows = col
            .match_query_ordered(&clause, &params)
            .expect("test: match");
        let scores: Vec<Option<f32>> = rows.iter().map(|row| row.score).collect();
        let right = !scores.is_empty() && scores.iter().all(Option::is_some) && scores.is_sorted();
        (!right).then(|| format!("{scores:?}"))
    });

    assert_eq!(found, None);
}
