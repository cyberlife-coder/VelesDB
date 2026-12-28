//! A MATCH answers from one state of each node: the row it returns holds the
//! vector that was scored, whatever is written while it runs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::point::{Point, SearchResult};
use crate::velesql::Parser;

const ROWS: u8 = 60;
const READS: usize = 300;

/// The statements that score a row, then sort it, then return it.
const RANKED: [&str; 4] = [
    "MATCH (n) WHERE vector NEAR $v RETURN n LIMIT 40",
    "MATCH (n) RETURN n ORDER BY similarity(n.vector, $v) DESC LIMIT 40",
    "MATCH (n) WHERE similarity(n.vector, $v) < 1000 RETURN n LIMIT 40",
    "MATCH (n) WHERE similarity(n.vector, $v) < 1000 RETURN n \
     ORDER BY similarity() DESC LIMIT 40",
];

fn at(id: u8, distance: u8) -> Point {
    Point::new(id.into(), vec![f32::from(distance), 0.0], None)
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
    for row in page {
        let Some(stored) = distance(row) else {
            return Some(format!("{sql}: row {} has no vector", row.point.id));
        };
        if row.component_scores.is_some() && row.score.to_bits() != stored.to_bits() {
            return Some(format!("{sql}: vector {stored}, score {}", row.score));
        }
    }
    let ranked = !sql.contains("RETURN n LIMIT") || sql.contains("NEAR");
    (ranked && !page.is_sorted_by_key(distance)).then(|| format!("{sql}: out of order"))
}

#[test]
fn a_match_returns_the_vectors_it_ranked() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: create");
    col.upsert((0..ROWS).map(|id| at(id, id)))
        .expect("test: upsert");
    let params = HashMap::from([("v".to_owned(), serde_json::json!([0.0, 0.0]))]);
    let stop = AtomicBool::new(false);

    let found: Vec<String> = std::thread::scope(|threads| {
        threads.spawn(|| keep_writing(&col, &stop));
        let wrongs = RANKED.iter().filter_map(|sql| {
            let query = Parser::parse(sql).expect("test: parse");
            (0..READS).find_map(|_| {
                let page = col.execute_query(&query, &params).expect("test: match");
                wrong(sql, &page)
            })
        });
        let wrongs = wrongs.collect();
        stop.store(true, Ordering::Relaxed);
        wrongs
    });

    assert!(found.is_empty(), "{found:#?}");
}
