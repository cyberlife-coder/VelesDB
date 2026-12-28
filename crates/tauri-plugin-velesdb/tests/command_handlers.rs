//! Integration coverage for the Tauri `#[command]` handlers in `commands.rs`,
//! `commands_graph.rs`, the semantic query of `commands_memory.rs`, and the
//! lifecycle `observer.rs`.
//!
//! The handlers take `AppHandle<R>` + `State<'_, VelesDbState>` arguments that
//! can only exist inside a Tauri `App`. These tests build a real
//! `App<MockRuntime>` (via `tauri::test`), `manage` a `VelesDbState` rooted in a
//! tempdir, and drive each async command directly through
//! `tauri::async_runtime::block_on` — covering both success and error paths
//! (missing collection, wrong collection kind, invalid config) which the
//! existing `*_tests.rs` DTO/serde unit tests do not reach.
//!
//! Requires the `persistence` feature (the core search/streaming paths the
//! commands call are persistence-gated).
#![cfg(feature = "persistence")]
#![allow(clippy::too_many_lines)] // verbose end-to-end command-handler setup

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::{App, AppHandle, Listener, Manager, State};

use tauri::Runtime;
use tauri_plugin_velesdb::commands::{
    add_edge, batch_search, compact_storage, create_collection, create_graph_collection,
    create_metadata_collection, delete_collection, delete_points, enable_streaming, flush,
    get_collection, get_edges, get_guardrails, get_node_degree, get_points, hybrid_search,
    is_empty, list_collections, multi_query_search, query, scroll_collection, search, search_ids,
    stream_insert, text_search, train_pq, traverse_graph, update_guardrails, upsert,
    upsert_metadata,
};
use tauri_plugin_velesdb::commands_memory::{semantic_query, semantic_store};
use tauri_plugin_velesdb::observer::TauriObserver;
use tauri_plugin_velesdb::types::{
    AddEdgeRequest, BatchSearchRequest, CreateCollectionRequest, CreateGraphCollectionRequest,
    CreateMetadataCollectionRequest, DeletePointsRequest, EnableStreamingRequest, GetEdgesRequest,
    GetNodeDegreeRequest, GetPointsRequest, GuardrailLimits, HybridSearchRequest,
    IndividualSearchRequest, MetadataPointInput, MultiQuerySearchRequest, PointInput, QueryRequest,
    ScrollRequest, SearchRequest, SemanticQueryRequest, SemanticStoreRequest, StreamInsertRequest,
    TextSearchRequest, TrainPqRequest, TraverseGraphRequest, UpsertMetadataRequest, UpsertRequest,
};
use tauri_plugin_velesdb::{CommandError, VelesConfig, VelesDbState};

const DIM: usize = 4;

/// Builds an `App<MockRuntime>` managing a `VelesDbState` rooted in `dir`.
fn mock_app(dir: &std::path::Path) -> App<tauri::test::MockRuntime> {
    let app = mock_builder()
        .build(mock_context(noop_assets()))
        .expect("build mock app");
    let state = VelesDbState::new(dir.to_path_buf());
    app.manage(state);
    app
}

/// Convenience: run an async command future to completion.
fn run<F: std::future::Future>(fut: F) -> F::Output {
    tauri::async_runtime::block_on(fut)
}

fn handle<R: Runtime>(app: &App<R>) -> AppHandle<R> {
    app.handle().clone()
}

fn st<R: Runtime>(app: &App<R>) -> State<'_, VelesDbState> {
    app.state::<VelesDbState>()
}

fn vector_collection_request(name: &str) -> CreateCollectionRequest {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "dimension": DIM,
    }))
    .expect("deserialize create request")
}

/// Builds the on-wire filter JSON (`{"condition": {"type": "eq", ...}}`) the
/// frontend sends and that `parse_filter` → `Filter::from_json_value` expects.
fn eq_filter(field: &str, value: &str) -> serde_json::Value {
    serde_json::json!({"condition": {"type": "eq", "field": field, "value": value}})
}

// `vector`/`payload` are moved into the `json!` macro; clippy's pedantic
// pass-by-value lint can't see through the macro, so silence it here.
#[allow(clippy::needless_pass_by_value)]
fn point(id: u64, vector: Vec<f32>, payload: serde_json::Value) -> PointInput {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "vector": vector,
        "payload": payload,
    }))
    .expect("deserialize point")
}

/// Creates a vector collection and upserts four text-rich points so vector,
/// text (BM25, populated automatically from string payloads), and hybrid
/// searches all have data to return.
fn seed_vector_collection(app: &App<tauri::test::MockRuntime>, name: &str) {
    let created = run(create_collection(
        handle(app),
        st(app),
        vector_collection_request(name),
    ))
    .expect("create_collection");
    assert_eq!(created.name, name);
    assert_eq!(created.dimension, DIM);

    let points = vec![
        point(
            1,
            vec![1.0, 0.0, 0.0, 0.0],
            serde_json::json!({"title": "rust programming language", "category": "tech"}),
        ),
        point(
            2,
            vec![0.0, 1.0, 0.0, 0.0],
            serde_json::json!({"title": "python programming tutorial", "category": "tech"}),
        ),
        point(
            3,
            vec![0.0, 0.0, 1.0, 0.0],
            serde_json::json!({"title": "football world cup", "category": "sports"}),
        ),
        point(
            4,
            vec![0.5, 0.5, 0.0, 0.0],
            serde_json::json!({"title": "rust web framework", "category": "tech"}),
        ),
    ];
    let inserted = run(upsert(
        handle(app),
        st(app),
        UpsertRequest {
            collection: name.to_string(),
            points,
        },
    ))
    .expect("upsert");
    assert_eq!(inserted, 4);
}

// ===========================================================================
// Collection lifecycle commands
// ===========================================================================

#[test]
fn create_list_get_delete_collection_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());

    seed_vector_collection(&app, "docs");

    // list_collections sees it with the right shape.
    let listed = run(list_collections(handle(&app), st(&app))).expect("list");
    assert!(listed.iter().any(|c| c.name == "docs" && c.count == 4));

    // get_collection returns matching info.
    let info = run(get_collection(handle(&app), st(&app), "docs".to_string())).expect("get");
    assert_eq!(info.dimension, DIM);
    assert_eq!(info.count, 4);

    // is_empty is false after seeding.
    assert!(!run(is_empty(handle(&app), st(&app), "docs".to_string())).expect("is_empty"));

    // flush + compact_storage succeed on a real collection.
    run(flush(handle(&app), st(&app), "docs".to_string())).expect("flush");
    let _freed =
        run(compact_storage(handle(&app), st(&app), "docs".to_string())).expect("compact_storage");

    // delete_collection removes it; subsequent get_collection errors.
    run(delete_collection(
        handle(&app),
        st(&app),
        "docs".to_string(),
    ))
    .expect("delete");
    let err = run(get_collection(handle(&app), st(&app), "docs".to_string()))
        .expect_err("missing collection should error");
    assert_eq!(err.code, "VELES-002");
}

#[test]
fn create_collection_with_advanced_params_validates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());

    // Pinned HNSW fields go to core, which resolves the rest and validates.
    let req: CreateCollectionRequest = serde_json::from_value(serde_json::json!({
        "name": "tuned",
        "dimension": DIM,
        "hnswM": 32,
        "hnswEfConstruction": 200,
    }))
    .expect("deserialize");
    let info = run(create_collection(handle(&app), st(&app), req)).expect("create tuned");
    assert_eq!(info.name, "tuned");

    // An out-of-range alpha is rejected by core before anything is created.
    let bad: CreateCollectionRequest = serde_json::from_value(serde_json::json!({
        "name": "bad",
        "dimension": DIM,
        "hnswAlpha": 0.1,
    }))
    .expect("deserialize");
    assert!(run(create_collection(handle(&app), st(&app), bad)).is_err());
}

#[test]
fn create_collection_invalid_metric_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    let mut req = vector_collection_request("x");
    req.metric = "not_a_metric".to_string();
    let err = run(create_collection(handle(&app), st(&app), req)).expect_err("bad metric");
    assert_eq!(err.code, "VELES-009");
}

#[test]
fn create_metadata_collection_and_upsert_metadata() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());

    // create_metadata_collection reports the metadata-only shape.
    let info = run(create_metadata_collection(
        handle(&app),
        st(&app),
        CreateMetadataCollectionRequest {
            name: "meta".to_string(),
        },
    ))
    .expect("create metadata");
    assert_eq!(info.storage_mode, "metadata_only");

    let m_point: MetadataPointInput = serde_json::from_value(serde_json::json!({
        "id": 1,
        "payload": {"name": "alice"},
    }))
    .expect("deserialize metadata point");

    // upsert_metadata reaches the metadata collection through
    // `require_collection`, which re-wraps every variant into its vector
    // view — a creatable collection accepts its own data plane.
    let written = run(upsert_metadata(
        handle(&app),
        st(&app),
        UpsertMetadataRequest {
            collection: "meta".to_string(),
            points: vec![m_point],
        },
    ))
    .expect("upsert_metadata into metadata collection");
    assert_eq!(written, 1);

    // On a vector collection `coll.upsert_metadata` replaces the payload of
    // a stored point, and refuses an id that stores no vector: a payload
    // there would be no row of it.
    seed_vector_collection(&app, "docs");
    let metadata_point = |id: u64| -> MetadataPointInput {
        serde_json::from_value(serde_json::json!({"id": id, "payload": {"name": "bob"}}))
            .expect("deserialize metadata point")
    };
    let upsert_into_docs = |id: u64| {
        run(upsert_metadata(
            handle(&app),
            st(&app),
            UpsertMetadataRequest {
                collection: "docs".to_string(),
                points: vec![metadata_point(id)],
            },
        ))
    };
    let n = upsert_into_docs(1).expect("upsert_metadata of a stored point");
    assert_eq!(n, 1);
    let refused = upsert_into_docs(99).expect_err("an id without a vector");
    assert_eq!(refused.code, "VELES-016");

    // A metadata write stores no vector: one sent with it is refused, on a
    // metadata collection as on a vector one, never dropped without a word.
    for collection in ["meta", "docs"] {
        let with_vector: MetadataPointInput = serde_json::from_value(serde_json::json!({
            "id": 1,
            "vector": [1.0, 0.0, 0.0, 0.0],
            "payload": {"name": "carol"},
        }))
        .expect("deserialize metadata point with a vector");
        let refused = run(upsert_metadata(
            handle(&app),
            st(&app),
            UpsertMetadataRequest {
                collection: collection.to_string(),
                points: vec![with_vector],
            },
        ))
        .expect_err("a metadata point with a vector");
        assert_eq!(refused.code, "VELES-014", "{collection}");
    }

    // So does `upsert` of a point without one: every row of a vector
    // collection stores a vector.
    let refused = run(upsert(
        handle(&app),
        st(&app),
        UpsertRequest {
            collection: "docs".to_string(),
            points: vec![point(9, vec![], serde_json::json!({"name": "bob"}))],
        },
    ))
    .expect_err("a point without a vector");
    assert_eq!(refused.code, "VELES-016");
}

// ===========================================================================
// Point + search commands (success + error paths)
// ===========================================================================

#[test]
fn get_and_delete_points() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    let fetched = run(get_points(
        handle(&app),
        st(&app),
        GetPointsRequest {
            collection: "docs".to_string(),
            ids: vec![1, 999],
        },
    ))
    .expect("get_points");
    assert_eq!(fetched.len(), 2);
    assert!(fetched[0].is_some(), "id 1 exists");
    assert!(fetched[1].is_none(), "id 999 missing");

    run(delete_points(
        handle(&app),
        st(&app),
        DeletePointsRequest {
            collection: "docs".to_string(),
            ids: vec![1],
        },
    ))
    .expect("delete_points");

    let after = run(get_points(
        handle(&app),
        st(&app),
        GetPointsRequest {
            collection: "docs".to_string(),
            ids: vec![1],
        },
    ))
    .expect("get_points after delete");
    assert!(after[0].is_none(), "id 1 deleted");
}

#[test]
fn search_plain_filtered_and_quality() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    // Plain vector search.
    let plain = run(search(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "docs".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            top_k: 3,
            filter: None,
            quality: None,
        },
    ))
    .expect("search plain");
    assert!(!plain.results.is_empty());

    // Quality mode (persistence path: dispatch_quality_search → search_with_quality).
    let quality = run(search(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "docs".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            top_k: 2,
            filter: None,
            quality: Some("accurate".to_string()),
        },
    ))
    .expect("search quality");
    assert!(!quality.results.is_empty());

    // Filtered search (search_with_filter path).
    let filtered = run(search(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "docs".to_string(),
            vector: vec![0.5, 0.5, 0.0, 0.0],
            top_k: 10,
            filter: Some(eq_filter("category", "sports")),
            quality: None,
        },
    ))
    .expect("search filtered");
    for r in &filtered.results {
        assert_eq!(r.id, 3, "only the sports doc matches the filter");
    }
}

#[test]
fn search_missing_collection_and_bad_quality_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    let missing = run(search(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "ghost".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            top_k: 1,
            filter: None,
            quality: None,
        },
    ))
    .expect_err("missing collection");
    assert_eq!(missing.code, "VELES-002");

    let bad_quality = run(search(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "docs".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            top_k: 1,
            filter: None,
            quality: Some("nonsense".to_string()),
        },
    ))
    .expect_err("invalid quality mode");
    assert_eq!(bad_quality.code, "VELES-009");
}

#[test]
fn search_ids_optimized_and_filtered_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    // No filter, no quality → optimized search_ids path.
    let ids = run(search_ids(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "docs".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            top_k: 2,
            filter: None,
            quality: None,
        },
    ))
    .expect("search_ids optimized");
    assert!(!ids.is_empty());

    // Filter present → falls back to full search then project_search_ids.
    let filtered_ids = run(search_ids(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "docs".to_string(),
            vector: vec![0.0, 0.0, 1.0, 0.0],
            top_k: 10,
            filter: Some(eq_filter("category", "sports")),
            quality: None,
        },
    ))
    .expect("search_ids filtered");
    for hit in &filtered_ids {
        assert_eq!(hit.id, 3);
    }
}

#[test]
fn batch_search_bulk_and_per_query_quality() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    let plain_searches: Vec<IndividualSearchRequest> = serde_json::from_value(serde_json::json!([
        {"vector": [1.0, 0.0, 0.0, 0.0], "topK": 2},
        {"vector": [0.0, 1.0, 0.0, 0.0], "topK": 1},
    ]))
    .expect("deserialize searches");
    let bulk = run(batch_search(
        handle(&app),
        st(&app),
        BatchSearchRequest {
            collection: "docs".to_string(),
            searches: plain_searches,
        },
    ))
    .expect("batch_search bulk");
    assert_eq!(bulk.len(), 2);
    assert!(bulk[1].results.len() <= 1, "second query honors topK=1");

    // A per-query quality flips to the per-query dispatch branch.
    let quality_searches: Vec<IndividualSearchRequest> =
        serde_json::from_value(serde_json::json!([
            {"vector": [1.0, 0.0, 0.0, 0.0], "topK": 2, "quality": "fast"},
        ]))
        .expect("deserialize quality searches");
    let per_query = run(batch_search(
        handle(&app),
        st(&app),
        BatchSearchRequest {
            collection: "docs".to_string(),
            searches: quality_searches,
        },
    ))
    .expect("batch_search per-query");
    assert_eq!(per_query.len(), 1);
    assert!(
        !per_query[0].results.is_empty(),
        "per-query quality search must return results"
    );
    // Query [1.0, 0.0, 0.0, 0.0] is the exact vector of seeded point id=1,
    // so the quality dispatch must rank it first.
    assert_eq!(
        per_query[0].results[0].id, 1,
        "fast-quality dispatch must return the nearest neighbor (id=1)"
    );
}

#[test]
fn text_and_hybrid_search_filtered_and_unfiltered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    // Unfiltered BM25 text search finds the two rust docs.
    let text = run(text_search(
        handle(&app),
        st(&app),
        TextSearchRequest {
            collection: "docs".to_string(),
            query: "rust".to_string(),
            top_k: 10,
            filter: None,
        },
    ))
    .expect("text_search");
    let text_ids: Vec<u64> = text.results.iter().map(|r| r.id).collect();
    assert!(text_ids.contains(&1) && text_ids.contains(&4));

    // Filtered text search restricts to tech.
    let text_filtered = run(text_search(
        handle(&app),
        st(&app),
        TextSearchRequest {
            collection: "docs".to_string(),
            query: "rust".to_string(),
            top_k: 10,
            filter: Some(eq_filter("category", "tech")),
        },
    ))
    .expect("text_search filtered");
    assert!(
        !text_filtered.results.is_empty(),
        "filter must not drop all matches"
    );
    for r in &text_filtered.results {
        assert_eq!(
            r.payload
                .as_ref()
                .and_then(|p| p.get("category"))
                .and_then(|v| v.as_str()),
            Some("tech"),
            "filtered text search leaked a non-tech doc: id={}",
            r.id,
        );
    }

    // Hybrid search (unfiltered + filtered branches).
    let hybrid = run(hybrid_search(
        handle(&app),
        st(&app),
        HybridSearchRequest {
            collection: "docs".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            query: "rust".to_string(),
            top_k: 5,
            vector_weight: 0.5,
            filter: None,
        },
    ))
    .expect("hybrid_search");
    assert!(!hybrid.results.is_empty());

    let hybrid_filtered = run(hybrid_search(
        handle(&app),
        st(&app),
        HybridSearchRequest {
            collection: "docs".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            query: "rust".to_string(),
            top_k: 5,
            vector_weight: 0.7,
            filter: Some(eq_filter("category", "tech")),
        },
    ))
    .expect("hybrid_search filtered");
    assert!(
        !hybrid_filtered.results.is_empty(),
        "filter must not drop all matches"
    );
    for r in &hybrid_filtered.results {
        assert_eq!(
            r.payload
                .as_ref()
                .and_then(|p| p.get("category"))
                .and_then(|v| v.as_str()),
            Some("tech"),
            "filtered hybrid search leaked a non-tech doc: id={}",
            r.id,
        );
    }
}

#[test]
fn multi_query_search_fuses_results() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    let response = run(multi_query_search(
        handle(&app),
        st(&app),
        MultiQuerySearchRequest {
            collection: "docs".to_string(),
            vectors: vec![vec![1.0, 0.0, 0.0, 0.0], vec![0.0, 1.0, 0.0, 0.0]],
            top_k: 3,
            fusion: "rrf".to_string(),
            fusion_params: Some(serde_json::json!({"k": 30})),
            filter: None,
        },
    ))
    .expect("multi_query_search");
    assert!(!response.results.is_empty());

    // Unknown fusion strategy is a config error.
    let bad = run(multi_query_search(
        handle(&app),
        st(&app),
        MultiQuerySearchRequest {
            collection: "docs".to_string(),
            vectors: vec![vec![1.0, 0.0, 0.0, 0.0]],
            top_k: 1,
            fusion: "nope".to_string(),
            fusion_params: None,
            filter: None,
        },
    ))
    .expect_err("bad fusion");
    assert_eq!(bad.code, "VELES-009");
}

#[test]
fn scroll_collection_paginates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    let first = run(scroll_collection(
        handle(&app),
        st(&app),
        ScrollRequest {
            collection: "docs".to_string(),
            cursor: None,
            batch_size: Some(2),
            filter: None,
        },
    ))
    .expect("scroll first page");
    assert_eq!(
        first.points.len(),
        2,
        "first page must be full at batch_size=2"
    );
    assert_eq!(first.points[0].id, 1);
    assert_eq!(first.points[1].id, 2);
    assert_eq!(first.next_cursor, Some(2));

    // Filtered scroll only returns the sports doc.
    let filtered = run(scroll_collection(
        handle(&app),
        st(&app),
        ScrollRequest {
            collection: "docs".to_string(),
            cursor: None,
            batch_size: None,
            filter: Some(eq_filter("category", "sports")),
        },
    ))
    .expect("scroll filtered");
    assert_eq!(filtered.points.len(), 1, "exactly one sports doc");
    assert_eq!(filtered.points[0].id, 3);
}

/// A scroll that names no page size pages within `search.max_results`; one
/// that asks for more is refused.
#[test]
fn scroll_collection_without_a_batch_size_pages_within_the_ceiling() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = VelesConfig::from_toml_engine_only("[search]\nmax_results = 2\n")
        .expect("test: engine config");
    let app = mock_builder()
        .build(mock_context(noop_assets()))
        .expect("build mock app");
    app.manage(VelesDbState::new_with_config(
        dir.path().to_path_buf(),
        config,
    ));
    seed_vector_collection(&app, "docs");
    let scroll = |request: serde_json::Value| {
        let request: ScrollRequest = serde_json::from_value(request).expect("test: request");
        run(scroll_collection(handle(&app), st(&app), request))
    };

    let page = scroll(serde_json::json!({"collection": "docs"})).expect("test: default page");
    assert_eq!(page.points.len(), 2);
    assert_eq!(page.next_cursor, Some(2));
    let refused = scroll(serde_json::json!({"collection": "docs", "batchSize": 3}))
        .expect_err("test: above the ceiling");
    assert_eq!(refused.code, "VELES-027");
}

// ===========================================================================
// Guardrails commands
// ===========================================================================

#[test]
fn update_then_get_guardrails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    let limits = GuardrailLimits {
        max_depth: 7,
        max_cardinality: 1234,
        memory_limit_bytes: 4096,
        timeout_ms: 500,
        rate_limit_qps: 42,
        circuit_failure_threshold: 3,
        circuit_recovery_seconds: 30,
    };
    run(update_guardrails(handle(&app), st(&app), limits)).expect("update_guardrails");

    let got =
        run(get_guardrails(handle(&app), st(&app), "docs".to_string())).expect("get_guardrails");
    assert_eq!(got.max_depth, 7);
    assert_eq!(got.timeout_ms, 500);
}

// ===========================================================================
// Streaming commands (persistence-only)
// ===========================================================================

#[test]
fn enable_streaming_then_stream_insert() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");

    // stream_insert before enabling streaming errors (backpressure / not configured).
    let not_ready = run(stream_insert(
        handle(&app),
        st(&app),
        StreamInsertRequest {
            collection: "docs".to_string(),
            points: vec![point(10, vec![0.1, 0.2, 0.3, 0.4], serde_json::json!({}))],
        },
    ));
    assert!(
        not_ready.is_err(),
        "stream_insert without enable should error"
    );

    run(enable_streaming(
        handle(&app),
        st(&app),
        EnableStreamingRequest {
            collection: "docs".to_string(),
            buffer_size: Some(256),
            batch_size: Some(8),
            flush_interval_ms: Some(10),
        },
    ))
    .expect("enable_streaming");

    let inserted = run(stream_insert(
        handle(&app),
        st(&app),
        StreamInsertRequest {
            collection: "docs".to_string(),
            points: vec![
                point(11, vec![0.1, 0.2, 0.3, 0.4], serde_json::json!({"k": "v"})),
                point(12, vec![0.4, 0.3, 0.2, 0.1], serde_json::json!({"k": "w"})),
            ],
        },
    ))
    .expect("stream_insert after enable");
    assert_eq!(inserted, 2);
}

/// A streamed point an upsert would refuse keeps core's code: it used to be
/// reported as VELES-009 (a configuration error) like a full buffer, and
/// before that it was queued and dropped by the drain.
#[test]
fn stream_insert_refuses_a_wrong_dimension_with_cores_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_vector_collection(&app, "docs");
    run(enable_streaming(
        handle(&app),
        st(&app),
        EnableStreamingRequest {
            collection: "docs".to_string(),
            buffer_size: Some(256),
            batch_size: Some(8),
            flush_interval_ms: Some(10),
        },
    ))
    .expect("enable_streaming");

    let refused = run(stream_insert(
        handle(&app),
        st(&app),
        StreamInsertRequest {
            collection: "docs".to_string(),
            points: vec![point(11, vec![0.1, 0.2], serde_json::json!({}))],
        },
    ))
    .expect_err("a point of the wrong dimension is refused");
    assert_eq!(refused.code, "VELES-004");
}

// ===========================================================================
// Knowledge graph commands
// ===========================================================================

/// `is_empty` and `get_collection` on a graph of payload-only nodes answer
/// core's one size: every stored node. `is_empty` read the vector view, whose
/// size counted embeddings only, and reported such a graph empty.
#[test]
fn is_empty_and_the_count_see_a_graph_s_payload_only_nodes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    run(create_graph_collection(
        handle(&app),
        st(&app),
        CreateGraphCollectionRequest {
            name: "kg".to_string(),
            dimension: Some(2),
            metric: "cosine".to_string(),
            graph_schema: None,
        },
    ))
    .expect("create_graph_collection");
    assert!(run(is_empty(handle(&app), st(&app), "kg".to_string())).expect("is_empty"));
    st(&app)
        .with_db(|db| {
            db.get_graph_collection("kg")
                .expect("kg collection")
                .upsert_node_payload(1, &serde_json::json!({"name": "x"}))
                .expect("payload-only node");
            Ok(())
        })
        .expect("seed graph node");

    assert!(!run(is_empty(handle(&app), st(&app), "kg".to_string())).expect("is_empty"));
    let info = run(get_collection(handle(&app), st(&app), "kg".to_string())).expect("get");
    assert_eq!(info.count, 1);
}

/// `get_points` on a graph reads its rows as core's `Collection::get` does:
/// a node without an embedding comes back with an empty vector. The view
/// it reads through needed a vector, so a payload-only node read `None`.
#[test]
fn get_points_reads_a_graph_node_without_an_embedding() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    run(create_graph_collection(
        handle(&app),
        st(&app),
        CreateGraphCollectionRequest {
            name: "kge".to_string(),
            dimension: Some(2),
            metric: "cosine".to_string(),
            graph_schema: None,
        },
    ))
    .expect("create_graph_collection");
    st(&app)
        .with_db(|db| {
            let graph = db.get_graph_collection("kge").expect("kge collection");
            graph
                .upsert_node_payload(1, &serde_json::json!({"name": "x"}))
                .expect("payload-only node");
            graph
                .upsert_node(2, &serde_json::json!({"name": "y"}), Some(vec![1.0, 0.0]))
                .expect("embedded node");
            Ok(())
        })
        .expect("seed graph nodes");

    let fetched = run(get_points(
        handle(&app),
        st(&app),
        GetPointsRequest {
            collection: "kge".to_string(),
            ids: vec![1, 2, 3],
        },
    ))
    .expect("get_points");
    let vectors: Vec<Option<Vec<f32>>> = fetched
        .into_iter()
        .map(|point| point.map(|p| p.vector))
        .collect();
    assert_eq!(vectors, vec![Some(vec![]), Some(vec![1.0, 0.0]), None]);
}

/// The frontend creates a graph's nodes with the point commands: on a graph
/// collection `upsert_metadata` stores a payload-only node and `upsert` a
/// node with an embedding, and `add_edge` accepts either as an endpoint —
/// no Rust-side seeding through `with_db` is needed.
#[test]
fn graph_nodes_are_created_by_the_upsert_commands() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    let graph = |name: &str, dimension: Option<usize>| CreateGraphCollectionRequest {
        name: name.to_string(),
        dimension,
        metric: "cosine".to_string(),
        graph_schema: None,
    };
    let edge = |collection: &str| AddEdgeRequest {
        collection: collection.to_string(),
        id: 1,
        source: 10,
        target: 20,
        label: "KNOWS".to_string(),
        properties: None,
    };

    // A graph without embeddings: payload-only nodes.
    run(create_graph_collection(
        handle(&app),
        st(&app),
        graph("kg", None),
    ))
    .expect("kg");
    let nodes = [10, 20]
        .map(|id| serde_json::json!({"id": id, "payload": {"_labels": ["Person"]}}))
        .map(|node| serde_json::from_value(node).expect("deserialize node"));
    let written = run(upsert_metadata(
        handle(&app),
        st(&app),
        UpsertMetadataRequest {
            collection: "kg".to_string(),
            points: nodes.into(),
        },
    ))
    .expect("upsert_metadata on a graph stores nodes");
    assert_eq!(written, 2);
    run(add_edge(handle(&app), st(&app), edge("kg"))).expect("an edge between upserted nodes");

    // A graph with embeddings: a node with a payload, and one without.
    run(create_graph_collection(
        handle(&app),
        st(&app),
        graph("kg_emb", Some(2)),
    ))
    .expect("kg_emb");
    let points = serde_json::from_value(serde_json::json!([
        {"id": 10, "vector": [1.0, 0.0], "payload": {"_labels": ["Person"]}},
        {"id": 20, "vector": [0.0, 1.0]},
    ]))
    .expect("deserialize points");
    let written = run(upsert(
        handle(&app),
        st(&app),
        UpsertRequest {
            collection: "kg_emb".to_string(),
            points,
        },
    ))
    .expect("upsert on a graph with embeddings stores nodes");
    assert_eq!(written, 2);
    run(add_edge(handle(&app), st(&app), edge("kg_emb")))
        .expect("an edge to an embedding-only node");

    // On a graph with embeddings `upsert_metadata` writes what a node
    // carries: a payload alone keeps the embedding the node already has, and
    // a vector sent with it is stored, where a metadata or a vector
    // collection refuses one.
    let node = |json: serde_json::Value| -> Vec<MetadataPointInput> {
        vec![serde_json::from_value(json).expect("deserialize node")]
    };
    let write_nodes = |points: Vec<MetadataPointInput>| {
        run(upsert_metadata(
            handle(&app),
            st(&app),
            UpsertMetadataRequest {
                collection: "kg_emb".to_string(),
                points,
            },
        ))
    };
    write_nodes(node(
        serde_json::json!({"id": 10, "payload": {"_labels": ["Person"], "name": "ada"}}),
    ))
    .expect("a payload for a node that has an embedding");
    write_nodes(node(
        serde_json::json!({"id": 30, "vector": [0.5, 0.5], "payload": {}}),
    ))
    .expect("a node written with its embedding");
    let read = run(get_points(
        handle(&app),
        st(&app),
        GetPointsRequest {
            collection: "kg_emb".to_string(),
            ids: vec![10, 30],
        },
    ))
    .expect("get_points");
    let [Some(ada), Some(with_embedding)] = read.as_slice() else {
        panic!("both nodes are read: {read:?}");
    };
    assert_eq!(ada.vector, vec![1.0, 0.0], "the embedding is kept");
    let name = ada.payload.as_ref().and_then(|payload| payload.get("name"));
    assert_eq!(
        name,
        Some(&serde_json::json!("ada")),
        "the payload is written"
    );
    assert_eq!(
        with_embedding.vector,
        vec![0.5, 0.5],
        "the one sent is stored"
    );

    // A vector has no place on a graph created without a dimension: the
    // refusal names the vector, not the kind of collection.
    let with_vector = serde_json::from_value(serde_json::json!([
        {"id": 30, "vector": [1.0, 0.0], "payload": {}},
    ]))
    .expect("deserialize point");
    let refused = run(upsert(
        handle(&app),
        st(&app),
        UpsertRequest {
            collection: "kg".to_string(),
            points: with_vector,
        },
    ))
    .expect_err("a vector on a graph without embeddings");
    assert_eq!(refused.code, "VELES-014", "{refused:?}");

    // Nor can it be searched by vector: it stores none.
    let unsearchable = run(search(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "kg".to_string(),
            vector: vec![1.0, 0.0],
            top_k: 1,
            filter: None,
            quality: None,
        },
    ))
    .expect_err("a vector search on a graph without embeddings");
    assert_eq!(unsearchable.code, "VELES-015", "{unsearchable:?}");
}

#[test]
fn graph_create_add_edges_traverse_degree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());

    let info = run(create_graph_collection(
        handle(&app),
        st(&app),
        CreateGraphCollectionRequest {
            name: "kg".to_string(),
            dimension: None,
            metric: "cosine".to_string(),
            graph_schema: None,
        },
    ))
    .expect("create_graph_collection");
    assert_eq!(info.storage_mode, "graph");

    // add_edge requires both endpoints to be stored nodes
    // (#1442) — store nodes 10, 20, 30 before creating the edges below.
    st(&app)
        .with_db(|db| {
            let coll = db.get_graph_collection("kg").expect("kg collection");
            for node_id in [10, 20, 30] {
                coll.upsert_node_payload(node_id, &serde_json::json!({}))
                    .expect("store node payload");
            }
            Ok(())
        })
        .expect("seed graph nodes");

    // Add a single edge with properties.
    run(add_edge(
        handle(&app),
        st(&app),
        AddEdgeRequest {
            collection: "kg".to_string(),
            id: 1,
            source: 10,
            target: 20,
            label: "KNOWS".to_string(),
            properties: Some(serde_json::json!({"weight": 0.9})),
        },
    ))
    .expect("add_edge");
    run(add_edge(
        handle(&app),
        st(&app),
        AddEdgeRequest {
            collection: "kg".to_string(),
            id: 2,
            source: 20,
            target: 30,
            label: "KNOWS".to_string(),
            properties: None,
        },
    ))
    .expect("add_edge 2");

    // get_edges by source.
    let outgoing = run(get_edges(
        handle(&app),
        st(&app),
        GetEdgesRequest {
            collection: "kg".to_string(),
            label: None,
            source: Some(10),
            target: None,
        },
    ))
    .expect("get_edges source");
    assert_eq!(outgoing.len(), 1);
    assert_eq!(outgoing[0].target, 20);

    // get_edges by label.
    let by_label = run(get_edges(
        handle(&app),
        st(&app),
        GetEdgesRequest {
            collection: "kg".to_string(),
            label: Some("KNOWS".to_string()),
            source: None,
            target: None,
        },
    ))
    .expect("get_edges label");
    assert_eq!(by_label.len(), 2);

    // Node degree of node 20: one in (10->20), one out (20->30).
    let degree = run(get_node_degree(
        handle(&app),
        st(&app),
        GetNodeDegreeRequest {
            collection: "kg".to_string(),
            node_id: 20,
        },
    ))
    .expect("get_node_degree");
    assert_eq!(degree.in_degree, 1);
    assert_eq!(degree.out_degree, 1);

    // BFS traversal from node 10 reaches 20 (and 30 at depth 2).
    let bfs = run(traverse_graph(
        handle(&app),
        st(&app),
        TraverseGraphRequest {
            collection: "kg".to_string(),
            source: 10,
            max_depth: 2,
            limit: 10,
            algorithm: "bfs".to_string(),
            rel_types: None,
        },
    ))
    .expect("traverse_graph bfs");
    let reached: Vec<u64> = bfs.iter().map(|t| t.target_id).collect();
    assert!(reached.contains(&20));

    // DFS branch.
    let dfs = run(traverse_graph(
        handle(&app),
        st(&app),
        TraverseGraphRequest {
            collection: "kg".to_string(),
            source: 10,
            max_depth: 2,
            limit: 10,
            algorithm: "dfs".to_string(),
            rel_types: Some(vec!["KNOWS".to_string()]),
        },
    ))
    .expect("traverse_graph dfs");
    assert!(!dfs.is_empty());
}

#[test]
fn graph_create_with_embeddings_and_missing_collection_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());

    // dimension set → create_graph_collection_with_embeddings branch.
    let info = run(create_graph_collection(
        handle(&app),
        st(&app),
        CreateGraphCollectionRequest {
            name: "kg_emb".to_string(),
            dimension: Some(DIM),
            metric: "cosine".to_string(),
            graph_schema: None,
        },
    ))
    .expect("create_graph_collection with embeddings");
    assert_eq!(info.dimension, DIM);

    // add_edge on a non-existent graph collection errors.
    let err = run(add_edge(
        handle(&app),
        st(&app),
        AddEdgeRequest {
            collection: "ghost".to_string(),
            id: 1,
            source: 1,
            target: 2,
            label: "X".to_string(),
            properties: None,
        },
    ))
    .expect_err("missing graph collection");
    assert_eq!(err.code, "VELES-002");
}

/// A `VelesQL` parse error is core's query error (VELES-010), as on wasm and
/// mobile, not a plugin-local configuration error.
#[test]
fn query_parse_error_carries_core_query_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    let err = run(query(
        handle(&app),
        st(&app),
        QueryRequest {
            query: "NOT VALID SQL AT ALL".to_string(),
            params: std::collections::HashMap::new(),
            collection: None,
        },
    ))
    .expect_err("parse error");
    assert_eq!(err.code, "VELES-010");
    assert!(err.recoverable);
}

/// A core failure during TRAIN keeps core's code instead of being flattened
/// into a configuration error.
#[test]
fn train_pq_failure_carries_core_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    let err = run(train_pq(
        handle(&app),
        st(&app),
        TrainPqRequest {
            collection: "ghost".to_string(),
            m: 2,
            k: Some(4),
            opq: None,
        },
    ))
    .expect_err("missing collection");
    assert_eq!(err.code, "VELES-002");
}

#[test]
fn create_graph_collection_invalid_schema_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    let err = run(create_graph_collection(
        handle(&app),
        st(&app),
        CreateGraphCollectionRequest {
            name: "kg_bad".to_string(),
            dimension: None,
            metric: "cosine".to_string(),
            graph_schema: Some(serde_json::json!("not-a-schema-object")),
        },
    ))
    .expect_err("invalid schema");
    assert_eq!(err.code, "VELES-009");
}

// ===========================================================================
// Lifecycle observer (observer.rs)
// ===========================================================================

#[test]
fn tauri_observer_forwards_lifecycle_hooks_to_app() {
    // A managed state built with `new_with_observer` and a `TauriObserver`
    // exercises the observer's `on_collection_created` / `on_collection_deleted`
    // hooks (they emit Tauri events through the app handle) end-to-end via the
    // create/delete command path.
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_builder()
        .build(mock_context(noop_assets()))
        .expect("build app");

    // Register listeners before managing state so events fired during
    // create/delete are counted. Tauri dispatches listeners synchronously on
    // the emitting thread, so the counters are safe to read after block_on.
    let created = Arc::new(AtomicUsize::new(0));
    let deleted = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&created);
    app.handle().listen(
        tauri_plugin_velesdb::events::event_names::COLLECTION_CREATED,
        move |_| {
            c.fetch_add(1, Ordering::SeqCst);
        },
    );
    let d = Arc::clone(&deleted);
    app.handle().listen(
        tauri_plugin_velesdb::events::event_names::COLLECTION_DELETED,
        move |_| {
            d.fetch_add(1, Ordering::SeqCst);
        },
    );

    let observer = Arc::new(TauriObserver::new(app.handle().clone()));
    let state = VelesDbState::new_with_observer(dir.path().to_path_buf(), observer);
    app.manage(state);

    // create then delete drives both observer hooks (emit_collection_created /
    // emit_collection_deleted) without panicking on the mock runtime.
    let info = run(create_collection(
        handle(&app),
        st(&app),
        vector_collection_request("observed"),
    ))
    .expect("create observed");
    assert_eq!(info.name, "observed");
    assert_eq!(
        created.load(Ordering::SeqCst),
        1,
        "TauriObserver did not emit collection-created"
    );

    run(delete_collection(
        handle(&app),
        st(&app),
        "observed".to_string(),
    ))
    .expect("delete observed");
    assert_eq!(
        deleted.load(Ordering::SeqCst),
        1,
        "TauriObserver did not emit collection-deleted"
    );
}

/// A unit vector of the agent memory's dimension along `axis`.
fn memory_axis(axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; velesdb_core::agent::DEFAULT_DIMENSION];
    v[axis] = 1.0;
    v
}

/// Stores facts 1 (on axis 0) and 2 (on axis 1) in `app`'s semantic memory.
fn seed_semantic_memory(app: &App<tauri::test::MockRuntime>) {
    for (id, axis) in [(1, 0), (2, 1)] {
        run(semantic_store(
            handle(app),
            st(app),
            SemanticStoreRequest {
                id,
                content: format!("fact {id}"),
                embedding: memory_axis(axis),
            },
        ))
        .expect("semantic store");
    }
}

fn semantic_query_at(
    app: &App<tauri::test::MockRuntime>,
    quality: Option<&str>,
) -> Result<Vec<u64>, CommandError> {
    run(semantic_query(
        handle(app),
        st(app),
        SemanticQueryRequest {
            embedding: memory_axis(0),
            top_k: 2,
            quality: quality.map(str::to_string),
        },
    ))
    .map(|results| results.into_iter().map(|r| r.id).collect())
}

#[test]
fn semantic_query_at_an_explicit_quality_ranks_like_the_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_semantic_memory(&app);

    let default = semantic_query_at(&app, None).expect("default quality");
    assert_eq!(default, vec![1, 2]);
    for mode in [
        "fast",
        "accurate",
        "perfect",
        "custom:64",
        "adaptive:32:512",
    ] {
        assert_eq!(
            semantic_query_at(&app, Some(mode)).expect("explicit quality"),
            default,
            "{mode}"
        );
    }
}

#[test]
fn semantic_query_refuses_a_mode_core_refuses() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    seed_semantic_memory(&app);

    for mode in ["nonsense", "custom:8", "adaptive:512:32"] {
        let err = semantic_query_at(&app, Some(mode)).expect_err("unusable mode");
        assert_eq!(err.code, "VELES-009", "{mode}");
    }
}

#[test]
fn semantic_query_quality_reaches_core() {
    // `perfect` meets core's exhaustive-scan cap: proof the mode is not dropped.
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_builder()
        .build(mock_context(noop_assets()))
        .expect("build mock app");
    let mut config = VelesConfig::default();
    config.limits.max_perfect_mode_vectors = 1;
    app.manage(VelesDbState::new_with_config(
        dir.path().to_path_buf(),
        config,
    ));
    seed_semantic_memory(&app);

    assert_eq!(semantic_query_at(&app, None).expect("default"), vec![1, 2]);
    let err = semantic_query_at(&app, Some("perfect")).expect_err("over the cap");
    assert!(
        err.message.contains("max_perfect_mode_vectors"),
        "{}",
        err.message
    );
}

/// What a create command answers is what `get_collection` and
/// `list_collections` answer afterwards, for every collection kind: one
/// shape, read from the persisted configuration. The create commands built
/// theirs by hand — a metadata collection reported metric `none` and storage
/// `metadata_only` once, then something else forever after; a graph one
/// echoed the request's metric spelling.
#[test]
fn create_answers_what_get_and_list_answer_afterwards() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());

    let created = vec![
        run(create_collection(
            handle(&app),
            st(&app),
            vector_collection_request("vectors"),
        ))
        .expect("create vector"),
        run(create_metadata_collection(
            handle(&app),
            st(&app),
            serde_json::from_value::<CreateMetadataCollectionRequest>(
                serde_json::json!({ "name": "notes" }),
            )
            .expect("deserialize"),
        ))
        .expect("create metadata"),
        run(create_graph_collection(
            handle(&app),
            st(&app),
            serde_json::from_value::<CreateGraphCollectionRequest>(
                serde_json::json!({ "name": "kg", "dimension": DIM, "metric": "COSINE" }),
            )
            .expect("deserialize"),
        ))
        .expect("create graph"),
        run(create_graph_collection(
            handle(&app),
            st(&app),
            serde_json::from_value::<CreateGraphCollectionRequest>(
                serde_json::json!({ "name": "plain_kg" }),
            )
            .expect("deserialize"),
        ))
        .expect("create plain graph"),
    ];

    let listed = run(list_collections(handle(&app), st(&app))).expect("list");
    for info in created {
        let created_json = serde_json::to_value(&info).expect("serialize");
        let got = run(get_collection(handle(&app), st(&app), info.name.clone())).expect("get");
        assert_eq!(
            serde_json::to_value(&got).expect("serialize"),
            created_json,
            "get_collection disagrees with create for {}",
            info.name
        );
        let in_list = listed
            .iter()
            .find(|l| l.name == info.name)
            .map(|l| serde_json::to_value(l).expect("serialize"));
        assert_eq!(
            in_list,
            Some(created_json),
            "list_collections disagrees with create for {}",
            info.name
        );
    }
}

/// Every write and delete reaches the frontend as one `collection-updated`
/// event, from core through the observer, whatever made it. The commands
/// emitted by hand: `delete_points` never did, `VelesQL` `DELETE` / `INSERT`
/// through `query` never did, and the streaming drain was announced at
/// enqueue time rather than when the points landed.
#[test]
fn every_write_and_delete_emits_one_collection_updated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_builder()
        .build(mock_context(noop_assets()))
        .expect("build app");
    let updates: Arc<parking_lot::Mutex<Vec<serde_json::Value>>> = Arc::default();
    let sink = Arc::clone(&updates);
    app.handle().listen(
        tauri_plugin_velesdb::events::event_names::COLLECTION_UPDATED,
        move |event| {
            sink.lock()
                .push(serde_json::from_str(event.payload()).expect("payload"));
        },
    );
    let observer = Arc::new(TauriObserver::new(app.handle().clone()));
    app.manage(VelesDbState::new_with_observer(
        dir.path().to_path_buf(),
        observer,
    ));
    run(create_collection(
        handle(&app),
        st(&app),
        vector_collection_request("docs"),
    ))
    .expect("create");

    let points = vec![
        point(1, vec![1.0, 0.0, 0.0, 0.0], serde_json::json!({})),
        point(2, vec![0.0, 1.0, 0.0, 0.0], serde_json::json!({})),
    ];
    run(upsert(
        handle(&app),
        st(&app),
        UpsertRequest {
            collection: "docs".to_string(),
            points,
        },
    ))
    .expect("upsert");
    run(delete_points(
        handle(&app),
        st(&app),
        serde_json::from_value::<DeletePointsRequest>(
            serde_json::json!({ "collection": "docs", "ids": [1] }),
        )
        .expect("deserialize"),
    ))
    .expect("delete_points");
    run(query(
        handle(&app),
        st(&app),
        serde_json::from_value::<QueryRequest>(
            serde_json::json!({ "query": "DELETE FROM docs WHERE id = 2" }),
        )
        .expect("deserialize"),
    ))
    .expect("VelesQL delete");

    let seen: Vec<(String, u64)> = updates
        .lock()
        .iter()
        .map(|p| {
            (
                p["operation"].as_str().unwrap_or_default().to_owned(),
                p["count"].as_u64().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            ("upsert".to_owned(), 2),
            ("delete".to_owned(), 1),
            ("delete".to_owned(), 1)
        ]
    );
}

/// Scopes reads to `tenant = 'a'`, the way a tenancy policy would, once
/// switched on.
#[derive(Default)]
struct TenantScope {
    on: std::sync::atomic::AtomicBool,
}

impl velesdb_core::DatabaseObserver for TenantScope {
    fn on_query_request(
        &self,
        _ctx: &velesdb_core::QueryAccessContext,
    ) -> velesdb_core::Result<velesdb_core::AccessDecision> {
        if !self.on.load(Ordering::SeqCst) {
            return Ok(velesdb_core::AccessDecision::Allow);
        }
        let condition = velesdb_core::velesql::Parser::parse("SELECT * FROM c WHERE tenant = 'a'")
            .expect("test: parse")
            .select
            .where_clause
            .expect("test: where");
        #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
        let mut scope = velesdb_core::AccessScope::default();
        scope.filter = Some(condition);
        Ok(velesdb_core::AccessDecision::AllowWithScope(scope))
    }
}

/// A scoped hybrid search draws its top-k from in-scope points only; a
/// scoped sparse-only search, which has no filter leaf, is refused. Both
/// used to narrow the top-k after it was cut, so a search could answer
/// fewer than `top_k` hits while in-scope points existed.
#[test]
fn a_scoped_sparse_search_fills_its_top_k_or_refuses() {
    use tauri_plugin_velesdb::commands_sparse::{
        hybrid_sparse_search, sparse_search, sparse_upsert,
    };
    use tauri_plugin_velesdb::types::{
        HybridSparseSearchRequest, SparseSearchRequest, SparseUpsertRequest,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_builder()
        .build(mock_context(noop_assets()))
        .expect("build app");
    let policy = Arc::new(TenantScope::default());
    app.manage(VelesDbState::new_with_observer(
        dir.path().to_path_buf(),
        policy.clone(),
    ));
    run(create_collection(
        handle(&app),
        st(&app),
        vector_collection_request("docs"),
    ))
    .expect("create");
    // Ids 1-4 are tenant b and nearest the query; 5-8 are tenant a.
    let points: Vec<serde_json::Value> = (1..=8)
        .map(|id| {
            let tenant = if id <= 4 { "b" } else { "a" };
            let weight = 10.0 - f64::from(id);
            serde_json::json!({
                "id": id,
                "vector": [1.0, 0.0, 0.0, 0.0],
                "payload": { "tenant": tenant },
                "sparseVector": { "7": weight },
            })
        })
        .collect();
    run(sparse_upsert(
        handle(&app),
        st(&app),
        serde_json::from_value::<SparseUpsertRequest>(
            serde_json::json!({ "collection": "docs", "points": points }),
        )
        .expect("deserialize"),
    ))
    .expect("upsert");
    policy.on.store(true, Ordering::SeqCst);

    let hybrid = run(hybrid_sparse_search(
        handle(&app),
        st(&app),
        serde_json::from_value::<HybridSparseSearchRequest>(serde_json::json!({
            "collection": "docs",
            "vector": [1.0, 0.0, 0.0, 0.0],
            "sparseVector": { "7": 1.0 },
            "topK": 3,
        }))
        .expect("deserialize"),
    ))
    .expect("scoped hybrid search");
    let tenants: Vec<String> = hybrid
        .results
        .iter()
        .map(|r| {
            r.payload
                .as_ref()
                .and_then(|p| p["tenant"].as_str())
                .unwrap_or("")
                .to_owned()
        })
        .collect();
    assert_eq!(tenants, vec!["a"; 3], "three in-scope hits, not fewer");

    let sparse_only = run(sparse_search(
        handle(&app),
        st(&app),
        serde_json::from_value::<SparseSearchRequest>(serde_json::json!({
            "collection": "docs",
            "sparseVector": { "7": 1.0 },
            "topK": 3,
        }))
        .expect("deserialize"),
    ));
    assert!(
        sparse_only.is_err(),
        "a scope a sparse-only search cannot carry is refused"
    );
}

/// `search` reaches a graph collection's node embeddings, as `searchIds`,
/// `batchSearch` and the text and hybrid searches already did: it answered
/// "Collection 'kg' not found", core's gated read resolving vector
/// collections only.
#[test]
fn search_reaches_a_graph_collections_embeddings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = mock_app(dir.path());
    run(create_graph_collection(
        handle(&app),
        st(&app),
        CreateGraphCollectionRequest {
            name: "kg".to_string(),
            dimension: Some(4),
            metric: "cosine".to_string(),
            graph_schema: None,
        },
    ))
    .expect("create graph collection");
    run(upsert(
        handle(&app),
        st(&app),
        UpsertRequest {
            collection: "kg".to_string(),
            points: vec![point(
                10,
                vec![1.0, 0.0, 0.0, 0.0],
                serde_json::json!({"name": "Alice"}),
            )],
        },
    ))
    .expect("upsert a node embedding");

    let found = run(search(
        handle(&app),
        st(&app),
        SearchRequest {
            collection: "kg".to_string(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
            top_k: 1,
            filter: None,
            quality: None,
        },
    ))
    .expect("a graph collection is searchable");
    assert_eq!(found.results[0].id, 10);
}
