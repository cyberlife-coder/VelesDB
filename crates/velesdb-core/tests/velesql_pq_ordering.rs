//! ORDER BY on original vectors and on the search's primary score across a PQ cut.
#![cfg(feature = "persistence")]

use serde_json::json;
use std::collections::HashMap;
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, SearchResult};

fn point(id: u64, x: f32, y: f32) -> Point {
    Point::new(id, vec![x, y], Some(json!({"kind": "row"})))
}

fn run(db: &Database, sql: &str) -> Vec<SearchResult> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    let params = HashMap::from([("q".to_owned(), json!([1.0, 0.0]))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
}

fn setup(codec: &str) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("temporary database");
    {
        let db = Database::open(dir.path()).expect("create database");
        db.create_vector_collection("rows", 2, DistanceMetric::Euclidean)
            .expect("create collection");
        let c = db.get_vector_collection("rows").expect("rows");
        // Three training points for three centroids make the codebook independent
        // of centroid initialization. Each training point represents itself.
        c.upsert(vec![
            point(1, -3.0, 0.0),
            point(2, 5.1, 0.0),
            point(3, 1.0, 4.2),
        ])
        .expect("training points");
        run(
            &db,
            &format!("TRAIN QUANTIZER ON rows WITH (m=1, k=3, oversampling=16, type={codec})"),
        );
        c.flush().expect("flush training points");
    }
    let db = Database::open(dir.path()).expect("restore trained quantizer");
    let c = db.get_vector_collection("rows").expect("rows");
    c.upsert(vec![point(9, 1.0, 0.3)]).expect("fourth row");
    // The nearest f32 vector (#9) shares a code with #3: its code would rank
    // it behind #1 and #2, at #3's distance. The pool the walk gathers is
    // ranked on full-precision vectors, so #9 heads every page.
    let hits = c.search(&[1.0, 0.0], 1).expect("the nearest row");
    assert_eq!(hits.iter().map(|r| r.point.id).collect::<Vec<_>>(), [9]);
    assert!((hits[0].score - 0.3).abs() < 1e-5, "{codec}");
    let hits = c.search(&[1.0, 0.0], 4).expect("default search");
    let ids: Vec<_> = hits.iter().map(|r| r.point.id).collect();
    assert_eq!(ids, [9, 1, 2, 3], "{codec}");
    assert!((hits[0].score - 0.3).abs() < 1e-5, "{codec}");
    (dir, db)
}

fn assert_order(db: &Database, tail: &str, ids: &[u64]) {
    let sql = format!("SELECT * FROM rows WHERE {tail}");
    let got: Vec<_> = run(db, &sql).into_iter().map(|r| r.point.id).collect();
    assert_eq!(got, ids, "{sql}");
}

#[test]
fn explicit_similarity_ranks_original_vectors_before_the_pq_cut() {
    for codec in ["pq", "opq"] {
        let (_dir, db) = setup(codec);
        let order = "vector NEAR $q ORDER BY similarity(vector, $q) DESC";
        assert_order(&db, &format!("{order} LIMIT 1"), &[9]);
        assert_order(&db, &format!("{order} LIMIT 1 OFFSET 1"), &[1]);
        assert_order(&db, &format!("{order} LIMIT 4"), &[9, 1, 2, 3]);
        assert_order(&db, &format!("{order}, id ASC LIMIT 1"), &[9]);
    }
}

/// Bare `similarity()` and the score expressions read the score a row
/// carries — its full-precision vector's, never its code's: #9 and #3 share
/// a code, and their vectors rank them apart.
#[test]
fn bare_similarity_and_score_expressions_read_the_full_precision_score() {
    for codec in ["pq", "opq"] {
        let (_dir, db) = setup(codec);
        let order = "vector NEAR $q ORDER BY";
        for (keys, ids) in [
            ("similarity() DESC LIMIT 1", &[9][..]),
            ("similarity() DESC, id ASC LIMIT 1", &[9]),
            ("similarity() ASC LIMIT 4", &[3, 2, 1, 9]),
            ("similarity() * 1 DESC, id DESC LIMIT 1", &[3]),
            ("vector_score * 1 DESC, id DESC LIMIT 1", &[3]),
        ] {
            assert_order(&db, &format!("{order} {keys}"), ids);
        }
        let rows = run(
            &db,
            "SELECT * FROM rows WHERE vector NEAR $q ORDER BY id DESC LIMIT 1",
        );
        assert_eq!(rows[0].point.id, 9);
        assert!((rows[0].score - 0.3).abs() < 1e-5, "{codec}");
    }
}

#[test]
fn exact_search_options_and_similarity_thresholds_keep_their_scores() {
    let (_dir, db) = setup("pq");
    for hint in [
        "mode='balanced'",
        "mode='perfect'",
        "rerank=true",
        "ef_search=64",
    ] {
        let tail =
            format!("vector NEAR $q ORDER BY similarity() DESC, id ASC LIMIT 1 WITH ({hint})");
        assert_order(&db, &tail, &[9]);
    }
    assert_order(
        &db,
        "similarity(vector, $q) > 1.0 ORDER BY similarity() DESC, id ASC LIMIT 1",
        &[9],
    );
    assert_order(
        &db,
        "similarity(vector, $q) > 1.0 ORDER BY similarity(vector, $q) DESC LIMIT 1",
        &[9],
    );
}

#[test]
fn a_similarity_threshold_uses_original_vectors_beyond_the_adc_prefix() {
    let (_dir, db) = setup("pq");
    let c = db.get_vector_collection("rows").expect("rows");
    c.upsert((10..50).map(|id| point(id, -3.0, 0.0)).collect::<Vec<_>>())
        .expect("vectors with the nearest code");
    // #9's code ranks it behind the 40 rows coded nearer; the pool the
    // walk gathers is ranked on full-precision vectors, so it heads the page.
    let prefix = c.search(&[1.0, 0.0], 20).expect("default search");
    assert_eq!(prefix.len(), 20);
    assert_eq!(prefix[0].point.id, 9);
    // The only vector closer than one is #9. Its centroid is farther than four.
    for key in ["similarity()", "similarity(vector, $q)"] {
        assert_order(
            &db,
            &format!("similarity(vector, $q) > 1.0 ORDER BY {key} DESC LIMIT 1"),
            &[9],
        );
    }
    let near = "SELECT * FROM rows WHERE vector NEAR $q AND similarity(vector, $q) > 1.0";
    for order in [
        "similarity() DESC",
        "similarity() DESC, id ASC",
        "similarity(vector, $q) DESC",
    ] {
        let sql = format!("{near} ORDER BY {order} LIMIT 1");
        let rows = run(&db, &sql);
        assert_eq!(
            rows.iter().map(|r| r.point.id).collect::<Vec<_>>(),
            [9],
            "{sql}"
        );
        assert!((rows[0].score - 0.3).abs() < 1e-5, "{sql}");
    }
}

#[test]
fn an_indexed_filter_and_a_disabled_rescore_keep_their_native_scores() {
    let (_dir, db) = setup("pq");
    let c = db.get_vector_collection("rows").expect("rows");
    let filtered = "vector NEAR $q AND kind = 'row' ORDER BY similarity() DESC";
    for indexed in [false, true] {
        if indexed {
            c.create_index("kind").expect("index filter");
        }
        assert_order(&db, &format!("{filtered} LIMIT 1"), &[9]);
        assert_order(&db, &format!("{filtered}, id ASC LIMIT 1"), &[9]);
    }
    c.apply_advanced_config(Some(Some(0)), None, None)
        .expect("disable ADC");
    assert_order(
        &db,
        "vector NEAR $q ORDER BY similarity() DESC, id ASC LIMIT 1",
        &[9],
    );
}

#[test]
fn pending_vectors_keep_the_same_exact_score_as_the_native_search() {
    use velesdb_core::collection::streaming::DeferredIndexerConfig;

    let (_dir, db) = setup("pq");
    let c = db.get_vector_collection("rows").expect("rows");
    c.apply_advanced_config(
        None,
        Some(Some(DeferredIndexerConfig {
            enabled: true,
            merge_threshold: 1000,
            max_buffer_age_ms: u64::MAX,
        })),
        None,
    )
    .expect("start deferring");
    c.upsert(vec![point(10, 1.0, 0.2)]).expect("pending vector");
    let hits = c.search(&[1.0, 0.0], 1).expect("native pending search");
    assert_eq!(hits[0].point.id, 10);
    assert!((hits[0].score - 0.2).abs() < 1e-5);
    let rows = run(
        &db,
        "SELECT * FROM rows WHERE vector NEAR $q ORDER BY similarity() DESC, id ASC LIMIT 2",
    );
    assert_eq!(rows.iter().map(|r| r.point.id).collect::<Vec<_>>(), [10, 9]);
    assert!((rows[0].score - 0.2).abs() < 1e-5);
}

/// A product-quantized row carries one score — its full-precision vector's —
/// at every depth of the bare key and in the ordered scan of a compound key.
#[test]
fn a_product_quantized_row_carries_the_same_score_at_every_limit() {
    let spread = |id: u64| -> Vec<f32> {
        (0..8_u64)
            .map(|axis| {
                let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
                f32::from(u16::try_from(mixed).expect("below 1000")) / 1_000.0 + 0.001
            })
            .collect()
    };
    let dir = tempfile::tempdir().expect("temporary database");
    {
        let db = Database::open(dir.path()).expect("create database");
        db.create_vector_collection("rows", 8, DistanceMetric::Cosine)
            .expect("create collection");
        let rows = db.get_vector_collection("rows").expect("rows");
        rows.upsert((1..=300).map(|id| Point::new(id, spread(id), None)))
            .expect("rows");
        run(
            &db,
            "TRAIN QUANTIZER ON rows WITH (m=4, k=16, oversampling=4, type=pq)",
        );
        rows.flush().expect("flush");
    }
    let db = Database::open(dir.path()).expect("restore trained quantizer");
    let page = |tail: &str| -> Vec<(u64, u32)> {
        let sql = format!("SELECT * FROM rows WHERE vector NEAR $q {tail}");
        let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
        let params = HashMap::from([("q".to_owned(), json!(spread(1_000)))]);
        db.execute_query(&query, &params)
            .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
            .into_iter()
            .map(|r| (r.point.id, r.score.to_bits()))
            .collect()
    };
    let whole: HashMap<u64, u32> = page("ORDER BY similarity() DESC, id ASC LIMIT 300")
        .into_iter()
        .collect();
    assert_eq!(whole.len(), 300);
    for limit in [5, 100, 200, 300] {
        let bare = page(&format!("ORDER BY similarity() DESC LIMIT {limit}"));
        assert_eq!(bare.len(), limit, "LIMIT {limit}");
        for (id, score) in bare {
            assert_eq!(whole[&id], score, "LIMIT {limit}: row {id}");
        }
    }
}

fn spread8(id: u64) -> Vec<f32> {
    (0..8_u64)
        .map(|axis| {
            let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("below 1000")) / 1_000.0 + 0.001
        })
        .collect()
}

/// A product-quantized collection `rows` and its unquantized twin `full`,
/// the same 300 rows under `metric`; `half` is indexed on `rows`, `sel` is
/// not.
fn product_quantized_and_full(metric: DistanceMetric) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("temporary database");
    {
        let db = Database::open(dir.path()).expect("create database");
        db.create_vector_collection_with_options(
            "rows",
            8,
            metric,
            velesdb_core::StorageMode::ProductQuantization,
        )
        .expect("product-quantized collection");
        db.create_vector_collection("full", 8, metric)
            .expect("full collection");
        for name in ["rows", "full"] {
            let c = db.get_vector_collection(name).expect("collection");
            c.upsert((1..=300).map(|id| {
                Point::new(
                    id,
                    spread8(id),
                    Some(json!({"half": id % 2, "sel": id % 7})),
                )
            }))
            .expect("rows");
        }
        let rows = db.get_vector_collection("rows").expect("rows");
        rows.create_index("half").expect("index half");
        run(
            &db,
            "TRAIN QUANTIZER ON rows WITH (m=4, k=16, oversampling=4, type=pq, force=true)",
        );
        rows.flush().expect("flush");
    }
    let db = Database::open(dir.path()).expect("restore trained quantizer");
    (dir, db)
}

fn scored(db: &Database, collection: &str, tail: &str) -> Vec<(u64, u32)> {
    let sql = format!("SELECT * FROM {collection} WHERE vector NEAR $q {tail}");
    let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    let params = HashMap::from([("q".to_owned(), json!(spread8(1_000)))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
        .into_iter()
        .map(|r| (r.point.id, r.score.to_bits()))
        .collect()
}

/// A product-quantized collection keeps each vector at full precision: a
/// row carries that vector's score — bit for bit the score the same row has
/// in an unquantized collection — whichever read returns it: no filter, an
/// indexed or an unindexed filter, either sort key, any search option. The
/// codes may choose the candidates; their scores are never returned.
#[test]
fn a_product_quantized_row_carries_its_full_vectors_score_on_every_path() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::Euclidean,
        DistanceMetric::DotProduct,
    ] {
        let (_dir, db) = product_quantized_and_full(metric);
        let exact: HashMap<u64, u32> =
            scored(&db, "full", "ORDER BY similarity() DESC, id ASC LIMIT 300")
                .into_iter()
                .collect();
        assert_eq!(exact.len(), 300, "{metric:?}");
        for filter in ["", "AND half = 0", "AND sel = 3"] {
            for order in [
                "",
                "ORDER BY similarity() DESC",
                "ORDER BY similarity() DESC, id ASC",
            ] {
                for with in ["", "WITH (mode = 'fast')", "WITH (rerank = true)"] {
                    let tail = format!("{filter} {order} LIMIT 20 {with}");
                    let rows = scored(&db, "rows", &tail);
                    assert!(!rows.is_empty(), "{metric:?} {tail}");
                    for (id, bits) in rows {
                        assert_eq!(exact[&id], bits, "{metric:?} {tail}: row {id}");
                    }
                }
            }
        }
    }
}

/// A product-quantized page is a window of one ranking — the pool ranked
/// on full-precision scores — at every `OFFSET`, under the bare key and an
/// explicit order alike, and the search's `k = 1` is the head of its `k = 4`.
#[test]
fn a_pq_page_is_a_window_of_one_ranking() {
    for codec in ["pq", "opq"] {
        let (_dir, db) = setup(codec);
        let c = db.get_vector_collection("rows").expect("rows");
        let ids = |k: usize| -> Vec<u64> {
            let hits = c.search(&[1.0, 0.0], k).expect("search");
            hits.iter().map(|r| r.point.id).collect()
        };
        assert_eq!(ids(1), ids(4)[..1], "{codec}");
        for (order, whole) in [
            ("", [9_u64, 1, 2, 3]),
            ("ORDER BY similarity() ASC", [3, 2, 1, 9]),
        ] {
            let tail = format!("vector NEAR $q {order}");
            assert_order(&db, &format!("{tail} LIMIT 4"), &whole);
            for (offset, id) in whole.iter().enumerate() {
                let page = format!("{tail} LIMIT 1 OFFSET {offset}");
                assert_order(&db, &page, &[*id]);
            }
        }
    }
}
