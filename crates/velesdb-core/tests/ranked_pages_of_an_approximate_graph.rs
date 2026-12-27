//! What the pages of each ranked read promise over a graph whose walks miss
//! rows. A read that takes its candidates at the one depth of
//! `fusion::candidate_depth` is a window of one ranking down to the candidate
//! floor (100 rows); one that scores every row it can return, of the exact
//! ranking at any depth. Any other `NEAR` walks the graph as wide as its page
//! is deep: a full page, in the exact ranking's order, that may miss a row a
//! longer one holds.
#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap};

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::Parser;
use velesdb_core::{
    Condition, Database, DistanceMetric, Filter, FusionStrategy, Point, StorageMode,
    VectorCollection, VelesConfig,
};

fn small(value: u64) -> f32 {
    f32::from(u16::try_from(value).expect("test: fits"))
}

/// "alpha" one to thirteen times among one to seventeen fillers: BM25 ranks
/// the rows in an order unrelated to their vectors.
fn text(id: u64) -> String {
    let times = |n: u64| usize::try_from(n).expect("test: small");
    let mut words = vec!["alpha"; times(1 + id * 7919 % 13)];
    words.extend(vec!["filler"; times(1 + id * 104_729 % 17)]);
    words.join(" ")
}

fn sparse(id: u64) -> SparseVector {
    let index = |n: u64| u32::try_from(n).expect("test: small");
    SparseVector::new(vec![
        (index(id % 7), 1.0 + small(id % 5)),
        (10 + index(id % 4), 0.5 * small(id % 3) + 0.5),
        (20, small(id * 7919 % 601) / 40.0),
    ])
}

const ROWS: u64 = 3_000;
const DIM: usize = 32;

/// Coordinates drawn uniformly: a walk of a poor graph misses true
/// neighbours among such vectors.
fn vector(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            small(x % 10_000) / 10_000.0
        })
        .collect()
}

fn payload(id: u64) -> serde_json::Value {
    // 30 rows of 3,000: 1 %, the most the planner scores exactly.
    let tag = if id.is_multiple_of(100) {
        "rare"
    } else {
        "common"
    };
    json!({"tag": tag, "unindexed": tag, "g": id % 2, "content": text(id)})
}

/// [`ROWS`] rows over a graph of the fewest links per node a
/// configuration accepts, with an index on `tag`.
fn sparsely_linked(mode: StorageMode) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: directory");
    let mut config = VelesConfig::default();
    config.hnsw.m = Some(4);
    config.hnsw.ef_construction = Some(100);
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    db.create_vector_collection_with_options("docs", DIM, DistanceMetric::Euclidean, mode)
        .expect("test: collection");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let rows = (0..ROWS).map(|id| Point {
        id,
        vector: vector(id),
        payload: Some(payload(id)),
        sparse_vectors: Some(BTreeMap::from([(String::new(), sparse(id))])),
    });
    docs.upsert(rows.collect::<Vec<_>>()).expect("test: rows");
    docs.create_index("tag").expect("test: index");
    (dir, db)
}

/// The rows `matches` takes, nearest `query` first by the score a row
/// carries, a tie by ascending id.
fn exact_ranking(query: &[f32], matches: fn(u64) -> bool) -> Vec<u64> {
    let distance = |id: u64| DistanceMetric::Euclidean.calculate(query, &vector(id));
    let mut rows: Vec<(f32, u64)> = (0..ROWS)
        .filter(|&id| matches(id))
        .map(|id| (distance(id), id))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    rows.into_iter().map(|(_, id)| id).collect()
}

fn params(query: u64) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("v".to_owned(), json!(vector(9_000 + query))),
        ("w".to_owned(), json!(vector(9_100 + query))),
        (
            "s".to_owned(),
            json!({"1": 1.0, "3": 2.0, "11": 1.5, "20": 0.7}),
        ),
    ])
}

fn run(db: &Database, sql: &str, params: &HashMap<String, serde_json::Value>) -> Vec<u64> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    db.execute_query(&query, params)
        .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
        .into_iter()
        .map(|row| row.point.id)
        .collect()
}

fn page(db: &Database, query: u64, condition: &str, tail: &str, window: &str) -> Vec<u64> {
    let sql = format!("SELECT * FROM docs WHERE {condition} {window} {tail}");
    run(db, &sql, &params(query))
}

/// The queries of each read of [`sparsely_linked`].
const QUERIES: u64 = 6;

/// The reads that take their candidates at one depth stay windows of one
/// ranking over a graph whose walks miss rows.
#[test]
fn a_pooled_page_is_a_window_of_one_ranking_over_an_approximate_graph() {
    let (_dir, db) = sparsely_linked(StorageMode::Full);
    let mut broken = Vec::new();
    for (condition, tail) in [
        ("vector NEAR $v", "WITH (rerank = true)"),
        ("vector NEAR $v", "WITH (rerank = true, ef_search = 16)"),
        ("vector NEAR_FUSED [$v, $w]", ""),
        ("vector NEAR_FUSED [$v, $w] AND g = 1", ""),
        ("vector NEAR $v AND content MATCH 'alpha'", ""),
        ("vector NEAR $v AND content MATCH 'alpha' AND g = 1", ""),
        ("vector NEAR $v AND vector SPARSE_NEAR $s", ""),
        ("vector NEAR $v AND vector SPARSE_NEAR $s AND g = 1", ""),
    ] {
        for query in 0..QUERIES {
            let read = |window: &str| page(&db, query, condition, tail, window);
            let whole = read("LIMIT 100");
            assert_eq!(whole.len(), 100, "{condition} {tail} fills its page");
            for window in [0..1, 0..5, 5..10, 10..40, 60..100] {
                let clause = format!("LIMIT {} OFFSET {}", window.len(), window.start);
                if read(&clause) != whole[window] {
                    broken.push(format!("{condition} {tail}: {clause}, query {query}"));
                }
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// The reads that score every row they can return are windows of the exact
/// ranking, whatever the page.
#[test]
fn a_page_of_an_exactly_scored_set_is_a_window_of_the_exact_ranking() {
    let (_dir, db) = sparsely_linked(StorageMode::Full);
    let rare: fn(u64) -> bool = |id| id.is_multiple_of(100);
    for query in 0..QUERIES {
        let nearest_to = vector(9_000 + query);
        for (condition, tail, matches) in [
            ("vector NEAR $v AND tag = 'rare'", "", rare),
            ("vector NEAR $v AND tag = 'rare' AND g = 0", "", rare),
            ("vector NEAR $v", "WITH (mode = 'perfect')", |_| true),
        ] {
            let exact = exact_ranking(&nearest_to, matches);
            for (limit, offset) in [(1, 0), (5, 5), (7, 20), (40, 0), (200, 100)] {
                let window = format!("LIMIT {limit} OFFSET {offset}");
                let expected: Vec<u64> = exact.iter().copied().skip(offset).take(limit).collect();
                assert_eq!(
                    page(&db, query, condition, tail, &window),
                    expected,
                    "{condition} {tail} {window}, query {query}"
                );
            }
        }
        let sparse = |window: &str| page(&db, query, "vector SPARSE_NEAR $s", "", window);
        assert_eq!(sparse("LIMIT 50 OFFSET 200"), sparse("LIMIT 400")[200..250]);
    }
}

/// A batch answers each of its queries as that query's own search would,
/// whichever of them are scored exactly and whichever share the graph walk.
#[test]
fn a_batch_mixing_exact_and_walked_queries_answers_each_as_its_own() {
    let (_dir, db) = sparsely_linked(StorageMode::Full);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let tagged = |tag: &str| Some(Filter::new(Condition::eq("tag", tag)));
    let odd = Some(Filter::new(Condition::eq("g", 1)));
    let filters = [tagged("rare"), odd, None, tagged("rare"), tagged("common")];
    let vectors: Vec<Vec<f32>> = (9_000..).take(filters.len()).map(vector).collect();
    let queries: Vec<&[f32]> = vectors.iter().map(Vec::as_slice).collect();
    let matching: [fn(u64) -> bool; 5] = [
        |id| id.is_multiple_of(100),
        |id| id % 2 == 1,
        |_| true,
        |id| id.is_multiple_of(100),
        |id| !id.is_multiple_of(100),
    ];

    for k in [1, 5, 25] {
        let batch = docs
            .search_batch_with_filters(&queries, k, &filters)
            .expect("test: batch");
        assert_eq!(batch.len(), filters.len());
        for (at, rows) in batch.into_iter().enumerate() {
            let rows = ids(rows);
            assert_eq!(rows.len(), k, "query {at}, k = {k}");
            assert!(
                rows.iter().all(|&id| matching[at](id)),
                "query {at}, k = {k}: {rows:?}"
            );
            if at.is_multiple_of(3) {
                let exact = exact_ranking(&vectors[at], matching[at]);
                assert_eq!(rows, exact[..k], "query {at}, k = {k}");
            }
        }
    }
}

/// A batch scores the rows an index names exactly too, where a walk of this
/// graph would miss one of the nearest for some of its queries. That miss
/// depends on the graph: `a_batch_scans_the_few_rows_an_index_names`
/// (`collection/search/live_plan_tests.rs`) counts the scans, whatever it is.
#[test]
fn a_batch_under_a_rare_indexed_filter_reads_the_exact_ranking() {
    let (_dir, db) = sparsely_linked(StorageMode::Full);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let vectors: Vec<Vec<f32>> = (9_200..9_600).map(vector).collect();
    let queries: Vec<&[f32]> = vectors.iter().map(Vec::as_slice).collect();
    let rare = Some(Filter::new(Condition::eq("tag", "rare")));
    let batch = docs
        .search_batch_with_filters(&queries, 5, &vec![rare; queries.len()])
        .expect("test: batch");
    assert_eq!(batch.len(), queries.len());
    for (at, rows) in batch.into_iter().enumerate() {
        let exact = exact_ranking(&vectors[at], |id| id.is_multiple_of(100));
        assert_eq!(ids(rows), exact[..5], "query {at}");
    }
}

/// A `NEAR` that walks the graph returns a full page in the exact ranking's
/// order, and not always the head of a longer one: the spec promises no more.
#[test]
fn a_walked_page_is_in_the_exact_order_and_approximate() {
    let (_dir, db) = sparsely_linked(StorageMode::Full);
    let rare: fn(u64) -> bool = |id| id.is_multiple_of(100);
    let mut a_longer_page_found_more = false;
    for query in 0..QUERIES {
        let nearest_to = vector(9_000 + query);
        for (condition, tail, matches) in [
            ("vector NEAR $v", "", (|_| true) as fn(u64) -> bool),
            ("vector NEAR $v", "WITH (ef_search = 16)", |_| true),
            ("vector NEAR $v AND g = 1", "", |id| id % 2 == 1),
            ("vector NEAR $v AND unindexed = 'rare'", "", rare),
        ] {
            let exact = exact_ranking(&nearest_to, matches);
            let pages = [1, 5, 40, 100].map(|limit| {
                let window = format!("LIMIT {limit}");
                let rows = page(&db, query, condition, tail, &window);
                let case = format!("{condition} {tail} {window}, query {query}");
                assert_eq!(rows.len(), exact.len().min(limit), "{case}");
                let mut ranking = exact.iter();
                assert!(
                    rows.iter().all(|id| ranking.any(|e| e == id)),
                    "{case}: {rows:?}"
                );
                rows
            });
            a_longer_page_found_more |= pages.windows(2).any(|p| !p[1].starts_with(&p[0]));
        }
    }
    assert!(
        a_longer_page_found_more,
        "CONTROL: no walk of this graph missed a row"
    );
}

/// A typed search: the ids of its `k` best rows for the query numbered so.
type Typed = Box<dyn Fn(&VectorCollection, u64, usize) -> Vec<u64>>;

fn ids(rows: Vec<velesdb_core::SearchResult>) -> Vec<u64> {
    rows.into_iter().map(|row| row.point.id).collect()
}

/// Whether the `k` best rows of `search` are the head of its hundred best,
/// for every `k` and query; which are not.
fn broken_heads(docs: &VectorCollection, name: &str, search: &Typed) -> Vec<String> {
    let mut broken = Vec::new();
    for query in 0..QUERIES {
        let whole = search(docs, query, 100);
        assert_eq!(whole.len(), 100, "{name} finds a hundred rows");
        for k in [1, 5, 40] {
            if search(docs, query, k) != whole[..k] {
                broken.push(format!("{name}: k = {k}, query {query}"));
            }
        }
    }
    broken
}

/// Every typed search that fuses branches or judges a filter on a pool.
fn fused_searches() -> Vec<(&'static str, Typed)> {
    let odd = || Filter::new(Condition::eq("g", 1));
    let rrf = || FusionStrategy::RRF { k: 60 };
    let near = |query: u64| vector(9_000 + query);
    let wanted = || sparse(4_321);
    vec![
        (
            "hybrid_search",
            Box::new(move |docs, query, k| {
                let rows = docs.hybrid_search(&near(query), "alpha", k, None);
                ids(rows.expect("test: hybrid"))
            }),
        ),
        (
            "hybrid_search_with_filter",
            Box::new(move |docs, query, k| {
                let rows = docs.hybrid_search_with_filter(&near(query), "alpha", k, None, &odd());
                ids(rows.expect("test: filtered hybrid"))
            }),
        ),
        (
            "hybrid_sparse_search",
            Box::new(move |docs, query, k| {
                let rows = docs.hybrid_sparse_search(&near(query), &wanted(), k, "", &rrf());
                ids(rows.expect("test: dense + sparse"))
            }),
        ),
        (
            "multi_query_search",
            Box::new(move |docs, query, k| {
                let rows =
                    docs.multi_query_search(&[&near(query), &near(query + 50)], k, rrf(), None);
                ids(rows.expect("test: fused"))
            }),
        ),
        (
            "multi_query_search_ids",
            Box::new(move |docs, query, k| {
                let rows =
                    docs.multi_query_search_ids(&[&near(query), &near(query + 50)], k, rrf());
                let rows = rows.expect("test: fused ids");
                rows.into_iter().map(|(id, _)| id).collect()
            }),
        ),
    ]
}

/// A typed fused search takes its branches at the one candidate depth too:
/// its `k` best rows are the head of a deeper search.
#[test]
fn a_typed_fused_search_returns_the_head_of_a_deeper_one() {
    let (_dir, db) = sparsely_linked(StorageMode::Full);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let broken: Vec<String> = fused_searches()
        .iter()
        .flat_map(|(name, search)| broken_heads(&docs, name, search))
        .collect();
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// The pool a product-quantized search ranks has a floor too: without it, a
/// small page would walk with a narrower beam than a page of a hundred and
/// miss rows that one returns.
#[test]
fn a_product_quantized_search_returns_the_head_of_a_deeper_one() {
    let (_dir, db) = sparsely_linked(StorageMode::ProductQuantization);
    let train = "TRAIN QUANTIZER ON docs WITH (m=4, k=16, oversampling=2, type=pq, force=true)";
    run(&db, train, &HashMap::new());
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let search: Typed = Box::new(|docs, query, k| {
        let rows = docs.search(&vector(9_000 + query), k);
        ids(rows.expect("test: search"))
    });
    let search_ids: Typed = Box::new(|docs, query, k| {
        let rows = docs.search_ids(&vector(9_000 + query), k);
        let rows = rows.expect("test: search ids");
        rows.into_iter().map(|row| row.id).collect()
    });
    let near: Typed =
        Box::new(move |_, query, k| page(&db, query, "vector NEAR $v", "", &format!("LIMIT {k}")));
    let mut broken = broken_heads(&docs, "search", &search);
    broken.extend(broken_heads(&docs, "search_ids", &search_ids));
    broken.extend(broken_heads(&docs, "NEAR", &near));
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}
