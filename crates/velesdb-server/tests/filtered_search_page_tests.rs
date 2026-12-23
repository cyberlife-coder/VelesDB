//! A filtered search over REST returns `top_k` rows, or every row its filter
//! matches: a rare tag far from the query, with an index on it or without,
//! on `/search`, `/search/batch` and `/query`.

mod common;

use axum::{body::Body, http::Request, Router};
use common::create_full_app;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::{Database, DistanceMetric, Point};

/// 10 of 2,010 rows: 0.5 %, under the planner's exact-scan selectivity.
const COMMON: u64 = 2_000;
const RARE: u64 = 10;

/// `common` rows around the query `[1, 0, 0, 0]` and `rare` ones opposite it.
fn app(indexed: bool) -> (TempDir, Router) {
    let dir = TempDir::new().expect("test: directory");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("c", 4, DistanceMetric::Cosine)
        .expect("test: create");
    let c = db.get_vector_collection("c").expect("test: collection");
    let points = (0..COMMON + RARE).map(|id| {
        let (tag, x) = if id < COMMON {
            ("common", 1.0)
        } else {
            ("rare", -1.0)
        };
        let spread = |n: u64| f32::from(u16::try_from(id * n % 101).expect("test: small")) / 200.0;
        let vector = vec![x, spread(7), spread(13), spread(29)];
        Point::new(id, vector, Some(json!({"tag": tag})))
    });
    c.upsert(points.collect::<Vec<_>>()).expect("test: rows");
    if indexed {
        c.create_index("tag").expect("test: index");
    }
    let (router, _state) = create_full_app(db);
    (dir, router)
}

async fn post(app: &Router, uri: &str, body: Value) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("test: request");
    let response = app.clone().oneshot(request).await.expect("test: response");
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: body");
    serde_json::from_slice(&bytes).expect("test: JSON")
}

fn rows(answer: &Value) -> usize {
    answer["results"].as_array().map_or(0, Vec::len)
}

#[tokio::test]
async fn a_rare_filter_fills_its_page_on_every_endpoint() {
    for indexed in [false, true] {
        let (_dir, app) = app(indexed);
        for k in [1_u64, 5, 20] {
            let wanted = usize::try_from(k.min(RARE)).expect("test: small");
            let context = format!("top_k {k}, indexed {indexed}");
            let search = json!({
                "vector": [1.0, 0.0, 0.0, 0.0],
                "top_k": k,
                "filter": {"condition": {"type": "eq", "field": "tag", "value": "rare"}},
            });
            let one = post(&app, "/collections/c/search", search.clone()).await;
            assert_eq!(rows(&one), wanted, "/search, {context}: {one}");
            let batch = json!({ "searches": [search] });
            let batch = post(&app, "/collections/c/search/batch", batch).await;
            assert_eq!(
                rows(&batch["results"][0]),
                wanted,
                "/batch, {context}: {batch}"
            );
            let sql = format!("SELECT * FROM c WHERE vector NEAR $v AND tag = 'rare' LIMIT {k}");
            let query = json!({"query": sql, "params": {"v": [1.0, 0.0, 0.0, 0.0]}});
            let near = post(&app, "/query", query).await;
            assert_eq!(rows(&near), wanted, "/query, {context}: {near}");
        }
    }
}
