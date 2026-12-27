//! Every ranked, approximate or fused read takes its candidates at one depth
//! for every page within the candidate floor, and ranks a score tie by
//! ascending id: a page is a window of one ranking, never a row repeated or
//! skipped from one page to the next.
#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap};

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, StorageMode};

const PQ_DIM: usize = 16;

/// A vector that depends on `id` modulo 1000 only: six rows per residue
/// store the same vector, so their scores tie on every read.
fn repeating(id: u64) -> Vec<f32> {
    let residue = id % 1_000;
    (0..PQ_DIM as u64)
        .map(|axis| {
            let mixed = (residue * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("below 1000")) / 1_000.0 + 0.001
        })
        .collect()
}

fn run(db: &Database, sql: &str, params: &HashMap<String, serde_json::Value>) -> Vec<u64> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    db.execute_query(&query, params)
        .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
        .into_iter()
        .map(|r| r.point.id)
        .collect()
}

/// 6000 product-quantized rows, six per stored vector, trained and reopened.
fn tied_product_quantized() -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("temporary database");
    {
        let db = Database::open(dir.path()).expect("create database");
        db.create_vector_collection_with_options(
            "rows",
            PQ_DIM,
            DistanceMetric::Cosine,
            StorageMode::ProductQuantization,
        )
        .expect("product-quantized collection");
        let rows = db.get_vector_collection("rows").expect("rows");
        rows.upsert((1..=6_000).map(|id| Point::new(id, repeating(id), None)))
            .expect("rows");
        let train = "TRAIN QUANTIZER ON rows WITH (m=4, k=16, oversampling=2, type=pq, force=true)";
        run(&db, train, &HashMap::new());
        rows.flush().expect("flush");
    }
    let db = Database::open(dir.path()).expect("restore trained quantizer");
    (dir, db)
}

/// Twenty one-row pages of a product-quantized NEAR are its `LIMIT 20`, row
/// for row: tied rows keep one order (ascending id), and every page within
/// the candidate floor ranks the same pool.
#[test]
fn single_row_pages_of_a_tied_product_quantized_near_are_its_limit_20() {
    let (_dir, db) = tied_product_quantized();
    for probe in [0_u64, 1, 2, 417] {
        let params = HashMap::from([("q".to_owned(), json!(repeating(probe)))]);
        let sql = "SELECT * FROM rows WHERE vector NEAR $q";
        let whole = run(&db, &format!("{sql} LIMIT 20"), &params);
        assert_eq!(whole.len(), 20, "probe {probe}");
        let pages: Vec<u64> = (0..20)
            .flat_map(|offset| run(&db, &format!("{sql} LIMIT 1 OFFSET {offset}"), &params))
            .collect();
        assert_eq!(pages, whole, "probe {probe}");
    }
}

const DIM: usize = 8;

fn vector(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            f32::from(u16::try_from(x % 10_000).expect("below 10000")) / 997.0 - 3.0
        })
        .collect()
}

fn sparse(id: u64) -> SparseVector {
    let small = |n: u64| u32::try_from(n).expect("small");
    let mut pairs = vec![
        (
            small(id % 7),
            1.0 + f32::from(u8::try_from(id % 5).expect("small")),
        ),
        (
            10 + small(id % 4),
            0.5 * (f32::from(u8::try_from(id % 3).expect("small")) + 1.0),
        ),
        (20, f32::from(u16::try_from(id).expect("small")) / 40.0),
    ];
    pairs.sort_by_key(|p| p.0);
    pairs.dedup_by_key(|p| p.0);
    SparseVector::new(pairs)
}

/// 60 rows with a dense and a sparse vector each.
fn hybrid() -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("temporary database");
    let db = Database::open(dir.path()).expect("open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Cosine)
        .expect("create");
    let points = (0..60_u64).map(|id| Point {
        id,
        vector: vector(id),
        payload: Some(json!({"n": id})),
        sparse_vectors: Some(BTreeMap::from([(String::new(), sparse(id))])),
    });
    db.get_vector_collection("docs")
        .expect("docs")
        .upsert(points.collect::<Vec<_>>())
        .expect("upsert");
    (dir, db)
}

fn hybrid_params() -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("v".to_owned(), json!(vector(7_777))),
        ("w".to_owned(), json!(vector(4_242))),
        (
            "s".to_owned(),
            json!({"1": 1.0, "3": 2.0, "11": 1.5, "20": 0.7}),
        ),
    ])
}

/// A dense + sparse hybrid page, and a `NEAR_FUSED` page, are windows of one
/// ranking: `LIMIT 5 OFFSET 5` is rows 5 to 9 of `LIMIT 10` and of
/// `LIMIT 40`.
#[test]
fn a_fused_page_is_a_window_of_one_ranking() {
    let (_dir, db) = hybrid();
    let params = hybrid_params();
    for read in [
        "vector NEAR $v AND vector SPARSE_NEAR $s",
        "vector NEAR $v AND vector SPARSE_NEAR $s USING FUSION(strategy = 'rsf')",
        "vector NEAR_FUSED [$v, $w]",
    ] {
        let (head, tail) = read
            .split_once(" USING")
            .map_or((read, String::new()), |(h, t)| (h, format!(" USING{t}")));
        let sql = |window: &str| format!("SELECT * FROM docs WHERE {head} {window}{tail}");
        let page = run(&db, &sql("LIMIT 5 OFFSET 5"), &params);
        assert_eq!(page.len(), 5, "{read}");
        for whole in ["LIMIT 10", "LIMIT 40"] {
            let rows = run(&db, &sql(whole), &params);
            assert_eq!(page, rows[5..10], "{read}: {whole}");
        }
    }
}
