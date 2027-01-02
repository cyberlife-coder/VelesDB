//! A filtered `NEAR` returns every matching row its page has room for:
//! `min(LIMIT, matching rows)`, on every surface, whatever the filter — one
//! an index answers or not, however rare its rows and far from the query.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{
    Condition, Database, DistanceMetric, Filter, FusionStrategy, Point, VectorCollection,
};

const DIM: usize = 8;
const COMMON: u64 = 6_000;
/// 30 of 6,030 rows: 0.5 %, under the planner's exact-scan selectivity.
const RARE: u64 = 30;

/// The rare rows are the ids from here on.
const FIRST_RARE: u64 = 10_000;

const QUERY: [f32; DIM] = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];

fn jittered(first: f32, seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    let mut vector = vec![first];
    vector.extend((1..DIM).map(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        f32::from(u16::try_from(x % 1_000).expect("test: fits")) / 1_000.0 - 0.5
    }));
    vector
}

/// 6,000 `common` rows around [`QUERY`] and 30 `rare` ones opposite it.
fn collection(indexed: bool) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: directory");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Cosine)
        .expect("test: collection");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let common = (0..COMMON).map(|id| {
        Point::new(
            id,
            jittered(1.0, id),
            Some(json!({"tag": "common", "n": id})),
        )
    });
    let rare = (0..RARE).map(|i| {
        let id = FIRST_RARE + i;
        Point::new(
            id,
            jittered(-1.0, id),
            Some(json!({"tag": "rare", "n": id})),
        )
    });
    docs.upsert(common.chain(rare).collect::<Vec<_>>())
        .expect("test: rows");
    if indexed {
        docs.create_index("tag").expect("test: index on tag");
    }
    (dir, db)
}

fn ids(rows: Vec<velesdb_core::SearchResult>) -> Vec<u64> {
    rows.into_iter().map(|row| row.point.id).collect()
}

fn near(db: &Database, tail: &str) -> Vec<(u64, f32)> {
    let sql = format!("SELECT * FROM docs WHERE vector NEAR $v AND {tail}");
    let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    let params = HashMap::from([("v".to_owned(), json!(QUERY))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
        .into_iter()
        .map(|row| (row.point.id, row.score))
        .collect()
}

fn near_ids(db: &Database, tail: &str) -> Vec<u64> {
    near(db, tail).into_iter().map(|(id, _)| id).collect()
}

/// The three ways a WHERE names the rare rows, as SQL and as a typed filter.
fn rare_filters() -> [(&'static str, Filter); 3] {
    [
        ("tag = 'rare'", Filter::new(Condition::eq("tag", "rare"))),
        (
            "tag != 'common'",
            Filter::new(Condition::neq("tag", "common")),
        ),
        (
            "tag LIKE 'rar%'",
            Filter::new(Condition::like("tag", "rar%")),
        ),
    ]
}

/// What each typed surface returns for the `k` rows nearest [`QUERY`] that
/// `filter` matches.
fn typed(docs: &VectorCollection, filter: &Filter, k: usize) -> Vec<(&'static str, Vec<u64>)> {
    let queries: [&[f32]; 2] = [&QUERY, &QUERY];
    let batch = docs
        .search_batch_with_filters(&queries, k, &[None, Some(filter.clone())])
        .expect("test: batch");
    let rrf = FusionStrategy::RRF { k: 60 };
    let ef = docs.search_dense(&QUERY, k, Some(16), None, Some(filter));
    vec![
        (
            "search_with_filter",
            ids(docs
                .search_with_filter(&QUERY, k, filter)
                .expect("test: filtered search")),
        ),
        ("search_dense(ef 16)", ids(ef.expect("test: ef"))),
        (
            "search_batch_with_filters",
            ids(batch.into_iter().nth(1).expect("test: the filtered query")),
        ),
        (
            "multi_query_search",
            ids(docs
                .multi_query_search(&queries, k, rrf, Some(filter))
                .expect("test: fused")),
        ),
    ]
}

/// The `k` and what a page of the rare rows is short of, on every surface.
fn short_pages(db: &Database) -> Vec<String> {
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let mut short = Vec::new();
    for (sql, filter) in &rare_filters() {
        for k in [1_usize, 5, 20, 30, 40, 100] {
            let mut answers = typed(&docs, filter, k);
            for with in ["", "WITH (ef_search = 16)", "WITH (rerank = false)"] {
                answers.push((with, near_ids(db, &format!("{sql} LIMIT {k} {with}"))));
            }
            let expected = k.min(usize::try_from(RARE).expect("test: small"));
            short.extend(answers.into_iter().filter_map(|(surface, got)| {
                let rare = got.iter().all(|id| *id >= FIRST_RARE);
                (got.len() != expected || !rare)
                    .then(|| format!("{sql} LIMIT {k} [{surface}]: {} rows", got.len()))
            }));
        }
    }
    short
}

#[test]
fn a_rare_filter_an_index_answers_fills_its_page() {
    let (_dir, db) = collection(true);
    let short = short_pages(&db);
    assert!(short.is_empty(), "{}", short.join("\n"));
}

#[test]
fn a_rare_filter_without_an_index_fills_its_page() {
    let (_dir, db) = collection(false);
    let short = short_pages(&db);
    assert!(short.is_empty(), "{}", short.join("\n"));
}

/// A filter over the planner's exact-scan selectivity walks the graph first,
/// and still fills its page: 120 of 6,030 rows, 2 %, the 30 rare ones and 90
/// near the query, read past the 90.
#[test]
fn a_filter_over_the_exact_scan_selectivity_fills_its_page() {
    let (_dir, db) = collection(false);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    docs.create_index("n").expect("test: index on n");
    let wanted = "(n < 90 OR n >= 10000)";
    for k in [1, 90, 100, 119, 120] {
        assert_eq!(near(&db, &format!("{wanted} LIMIT {k}")).len(), k, "{k}");
    }
    assert_eq!(near(&db, &format!("{wanted} LIMIT 500")).len(), 120);
}

/// The rows an index names, few enough to score one by one, are ranked
/// exactly: every page is a window of that one ranking, however deep, and it
/// is the order of their exact scores.
#[test]
fn the_pages_of_an_exactly_scored_set_are_windows_of_one_ranking() {
    let (_dir, db) = collection(true);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let rare: Vec<u64> = (FIRST_RARE..FIRST_RARE + RARE).collect();
    let mut exact: Vec<(u64, f32)> = docs
        .get(&rare)
        .expect("test: read")
        .into_iter()
        .flatten()
        .map(|p| (p.id, DistanceMetric::Cosine.calculate(&QUERY, &p.vector)))
        .collect();
    exact.sort_by(|a, b| b.1.total_cmp(&a.1));
    let exact: Vec<u64> = exact.into_iter().map(|(id, _)| id).collect();

    for with in ["", "WITH (ef_search = 16)", "WITH (rerank = true)"] {
        let whole = near_ids(&db, &format!("tag = 'rare' LIMIT 30 {with}"));
        assert_eq!(whole, exact, "{with}");
        for size in [1, 7] {
            let paged: Vec<u64> = (0..RARE)
                .step_by(size)
                .flat_map(|offset| {
                    let page = format!("tag = 'rare' LIMIT {size} OFFSET {offset} {with}");
                    near_ids(&db, &page)
                })
                .collect();
            assert_eq!(paged, whole, "pages of {size} {with}");
        }
    }
}

/// A row carries one score whatever the page read it: under `rerank = false`
/// the graph's, also when the walk ran out and the filter's rows were scored
/// one by one.
#[test]
fn a_row_read_past_the_walk_carries_the_score_the_walk_gives_it() {
    let (_dir, db) = collection(false);
    let ordered = "tag = 'rare' ORDER BY similarity() DESC, id LIMIT 30 WITH (rerank = false)";
    let of_the_scan: HashMap<u64, u32> = near(&db, ordered)
        .into_iter()
        .map(|(id, score)| (id, score.to_bits()))
        .collect();
    assert_eq!(of_the_scan.len(), 30, "CONTROL: every rare row is read");
    for k in [1, 30, 100] {
        let page = near(
            &db,
            &format!("tag = 'rare' LIMIT {k} WITH (rerank = false)"),
        );
        for (id, score) in page {
            assert_eq!(
                of_the_scan.get(&id),
                Some(&score.to_bits()),
                "row {id} at LIMIT {k}"
            );
        }
    }
}
