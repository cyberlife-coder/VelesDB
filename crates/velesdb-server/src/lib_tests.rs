use super::*;
use serde_json::Value;

#[test]
fn test_openapi_spec_generation() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(!json.is_empty(), "OpenAPI spec should not be empty");
    assert!(json.contains("VelesDB API"), "Should contain API title");
    assert!(
        json.contains(env!("CARGO_PKG_VERSION")),
        "Should contain version"
    );
}

#[test]
fn test_openapi_has_all_endpoints() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(json.contains("/health"), "Should document /health");
    assert!(
        json.contains("/collections"),
        "Should document /collections"
    );
    assert!(
        json.contains(r"/collections/{name}"),
        "Should document collections by name"
    );
    assert!(json.contains("/points"), "Should document points endpoint");
    assert!(
        json.contains(r"/collections/{name}/points/stream"),
        "Should document points stream endpoint"
    );
    assert!(json.contains("/search"), "Should document search endpoint");
    assert!(json.contains("/query"), "Should document /query");
    assert!(json.contains("/aggregate"), "Should document /aggregate");
    assert!(
        json.contains("/query/explain"),
        "Should document /query/explain"
    );
}

#[test]
fn test_openapi_has_all_tags() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(json.contains("\"health\""), "Should have health tag");
    assert!(
        json.contains("\"collections\""),
        "Should have collections tag"
    );
    assert!(json.contains("\"points\""), "Should have points tag");
    assert!(json.contains("\"search\""), "Should have search tag");
    assert!(json.contains("\"query\""), "Should have query tag");
}

#[test]
fn test_openapi_has_schemas() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(
        json.contains("CreateCollectionRequest"),
        "Should have CreateCollectionRequest schema"
    );
    assert!(
        json.contains("CollectionResponse"),
        "Should have CollectionResponse schema"
    );
    assert!(
        json.contains("SearchRequest"),
        "Should have SearchRequest schema"
    );
    assert!(
        json.contains("SearchResponse"),
        "Should have SearchResponse schema"
    );
    assert!(
        json.contains("ErrorResponse"),
        "Should have ErrorResponse schema"
    );
}

/// The published OpenAPI document, as JSON.
fn openapi_json() -> Value {
    let json = ApiDoc::openapi()
        .to_json()
        .expect("Failed to serialize OpenAPI spec");
    serde_json::from_str(&json).expect("the spec is JSON")
}

/// Whether a request body `schema` carries an `ef_search`: as its own
/// The bounds the document publishes for `ef_search`, in every schema that
/// carries one, are the validator's. utoipa's `minimum` and `maximum` take
/// only a literal, so this pins the literals to
/// `velesdb_core::api_types::{MIN_EF_SEARCH, MAX_EF_SEARCH}` (#2274).
#[test]
fn test_openapi_ef_search_bounds_are_the_validators() {
    let spec = openapi_json();
    let carrying: Vec<(&String, &Value)> = spec["components"]["schemas"]
        .as_object()
        .expect("schemas")
        .iter()
        .filter_map(|(name, schema)| schema["properties"].get("ef_search").map(|ef| (name, ef)))
        .collect();
    assert!(
        carrying
            .iter()
            .any(|(name, _)| name.as_str() == "SearchRequest"),
        "SearchRequest carries an ef_search"
    );
    for (name, ef) in carrying {
        assert_eq!(
            ef["minimum"],
            serde_json::json!(velesdb_core::api_types::MIN_EF_SEARCH),
            "{name}: {ef}"
        );
        assert_eq!(
            ef["maximum"],
            serde_json::json!(velesdb_core::api_types::MAX_EF_SEARCH),
            "{name}: {ef}"
        );
    }
}

/// The object `node` stands for: what its `$ref` names in `spec`, or itself.
fn resolved<'a>(spec: &'a Value, node: &'a Value) -> &'a Value {
    let target = node["$ref"].as_str().and_then(|r| r.strip_prefix('#'));
    target.map_or(node, |pointer| {
        spec.pointer(pointer)
            .unwrap_or_else(|| panic!("{pointer} is not in the document"))
    })
}

/// The operations that are no `GET` and never answer `VELES-040`: they write
/// no collection, or the one they create, or tell the refusal otherwise — in the body of a `200`, or
/// with the `422` `/query` answers every client error with.
const NO_COLLECTION_WRITE: &[&str] = &[
    "put /guardrails",
    "post /collections",
    "delete /collections/{name}",
    "post /collections/{name}/points/stream",
    "post /collections/{name}/graph/traverse",
    "post /collections/{name}/graph/traverse/parallel",
    "post /collections/{name}/graph/search",
    "post /collections/{name}/match",
    "post /collections/{name}/points/scroll",
    "post /collections/{name}/search",
    "post /collections/{name}/search/batch",
    "post /collections/{name}/search/hybrid",
    "post /collections/{name}/search/ids",
    "post /collections/{name}/search/multi",
    "post /collections/{name}/search/multi/ids",
    "post /collections/{name}/search/text",
    "post /aggregate",
    "post /query",
    "post /query/explain",
];

/// Every other operation writes to a collection it looked up, which can be
/// deleted before the write: it documents the `409` it then answers. A new
/// operation does, or is named above.
#[test]
fn test_openapi_writes_document_the_dropped_collection_409() {
    let spec = openapi_json();
    let mut undocumented = Vec::new();
    for (path, operations) in spec["paths"].as_object().expect("paths") {
        for (method, operation) in operations.as_object().expect("operations") {
            let name = format!("{method} {path}");
            if method == "get" || NO_COLLECTION_WRITE.contains(&name.as_str()) {
                continue;
            }
            let conflict = resolved(&spec, &operation["responses"]["409"]);
            let text = conflict["description"].as_str();
            if !text.is_some_and(|text| text.contains("VELES-040")) {
                undocumented.push(name);
            }
        }
    }
    assert!(
        undocumented.is_empty(),
        "no 409 VELES-040: {undocumented:?}"
    );
}

/// Every `$ref` of `value`, wherever it is.
fn references(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            if let Some(Value::String(target)) = fields.get("$ref") {
                found.push(target.clone());
            }
            fields.values().for_each(|field| references(field, found));
        }
        Value::Array(items) => items.iter().for_each(|item| references(item, found)),
        _ => {}
    }
}

/// The structured settings of a collection creation are documented as what
/// they hold, not as any JSON, and the document defines all it refers to.
#[test]
fn test_openapi_describes_the_structured_settings_of_a_creation() {
    let spec = openapi_json();
    let schemas = &spec["components"]["schemas"];
    for (field, holds) in [
        ("deferred_indexing", "max_buffer_age_ms"),
        ("async_index_builder", "merge_threshold"),
        ("graph_schema", "node_types"),
    ] {
        let mut found = Vec::new();
        let property = &schemas["CreateCollectionRequest"]["properties"][field];
        references(property, &mut found);
        let name = found.first().and_then(|target| target.rsplit('/').next());
        let name = name.unwrap_or_else(|| panic!("{field} names no schema: {property}"));
        let schema = &schemas[name]["properties"][holds];
        assert!(schema.is_object(), "{field}: {name} has no {holds}");
    }
    let mut found = Vec::new();
    references(&spec, &mut found);
    found.retain(|target| spec.pointer(target.trim_start_matches('#')).is_none());
    assert_eq!(found, Vec::<String>::new(), "references to nothing");
}

/// Every path taking a JSON body documents the `422` axum answers for one it
/// cannot deserialise.
///
/// The filter used to be "carries an `ef_search`", which was the right scope
/// for #2274 and too narrow from the day it merged: axum's `Json<T>` extractor
/// rejects a malformed body before the handler runs, whatever fields the body
/// declares. Measured on develop@a5098d3bb, 21 of the 27 operations taking an
/// `application/json` body documented no 422, so a generated client had no type
/// for a response those endpoints can return (#2291).
///
/// Derived from the spec rather than from a list of paths: a list is what let
/// twenty-one of them sit outside the check, and a new endpoint would have sat
/// outside it too.
#[test]
fn test_openapi_paths_taking_a_json_body_document_422() {
    let spec = openapi_json();
    let taking: Vec<(&String, &Value)> = spec["paths"]
        .as_object()
        .expect("paths")
        .iter()
        .flat_map(|(path, ops)| {
            let ops = ops.as_object().expect("operations");
            ops.values().map(move |op| (path, op))
        })
        .filter(|(_, op)| {
            op["requestBody"]["content"]
                .get("application/json")
                .is_some()
        })
        .collect();
    assert!(
        taking.len() > 20,
        "only {} operations take a JSON body — the spec or this filter broke, \
         not the declarations",
        taking.len()
    );
    // The two #2274 pinned by name, kept so a filter that silently stopped
    // matching would be caught by something other than a shrinking count.
    for known in [
        "/collections/{name}/search",
        "/collections/{name}/search/batch",
    ] {
        assert!(
            taking.iter().any(|(path, _)| path.as_str() == known),
            "{known} takes a JSON body"
        );
    }
    let undocumented: Vec<&str> = taking
        .iter()
        .filter(|(_, op)| op["responses"].get("422").is_none())
        .map(|(path, _)| path.as_str())
        .collect();
    assert!(
        undocumented.is_empty(),
        "{} of {} operations taking a JSON body document no 422: {undocumented:?}. \
         A client generated from this document has no type for a response they answer.",
        undocumented.len(),
        taking.len()
    );
}

/// Every graph operation answers `409` for a collection that is not a graph
/// collection (`get_graph_collection_or_404`), and one of them documented
/// it: a generated client had no type for the response the other thirteen
/// return. Each references a shared `components/responses` entry.
#[test]
fn test_openapi_every_graph_operation_documents_its_409() {
    let spec = openapi_json();
    let mut graph_ops = 0;
    for (path, ops) in spec["paths"].as_object().expect("paths") {
        if !path.contains("/graph/") {
            continue;
        }
        for (method, op) in ops.as_object().expect("operations") {
            graph_ops += 1;
            let reference = op["responses"]["409"]["$ref"].as_str();
            assert!(
                reference.is_some_and(|r| r.starts_with("#/components/responses/")),
                "{method} {path} documents no shared 409: {}",
                op["responses"]["409"]
            );
        }
    }
    assert!(graph_ops >= 14, "only {graph_ops} graph operations found");
}

/// The two operations that add edges answer `409` for an edge already stored
/// as well, so they reference the entry that says both.
#[test]
fn test_openapi_edge_writes_document_the_edge_conflict() {
    let spec = openapi_json();
    for path in [
        "/collections/{name}/graph/edges",
        "/collections/{name}/graph/edges/batch",
    ] {
        assert_eq!(
            spec["paths"][path]["post"]["responses"]["409"]["$ref"],
            "#/components/responses/GraphEdgeConflict",
            "POST {path}"
        );
    }
    assert_eq!(
        spec["paths"]["/collections/{name}/graph/edges"]["get"]["responses"]["409"]["$ref"],
        "#/components/responses/NotAGraphCollection"
    );
}

/// The shared `409` entries carry the one `ErrorResponse` schema by
/// reference, not an inline copy of it.
#[test]
fn test_openapi_graph_409_components_reference_error_response() {
    let spec = openapi_json();
    for name in ["NotAGraphCollection", "GraphEdgeConflict"] {
        let component = &spec["components"]["responses"][name];
        assert_eq!(
            component["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/ErrorResponse",
            "{name}: {component}"
        );
        assert!(
            component["description"]
                .as_str()
                .is_some_and(|d| d.contains("not a graph collection")),
            "{name}: {component}"
        );
    }
}

/// `POST /collections` answers `409` for a name already taken, and the
/// document's base path is the versioned API the server serves without a
/// deprecation header.
#[test]
fn test_openapi_documents_create_conflict_and_the_versioned_base() {
    let spec = openapi_json();
    let conflict = &spec["paths"]["/collections"]["post"]["responses"]["409"];
    assert!(
        conflict["description"]
            .as_str()
            .is_some_and(|d| d.contains("VELES-001")),
        "POST /collections 409: {conflict}"
    );
    assert_eq!(spec["servers"][0]["url"], "/v1");
}

/// Regenerates `docs/openapi.{json,yaml}` in place instead of only
/// comparing against them. Opt-in via `UPDATE_OPENAPI_SNAPSHOT=1` so that
/// a plain `cargo test` — including the default parallel test threads —
/// never mutates the working tree; see `generate_openapi_spec_files`.
#[cfg(all(feature = "openapi", feature = "prometheus"))]
fn update_openapi_snapshot_requested() -> bool {
    std::env::var_os("UPDATE_OPENAPI_SNAPSHOT").is_some()
}

// The published document depends on exactly two features, so the
// conjunction below — not `#[ignore]` — is what scopes this test (#2592):
//
//  * `openapi` switches the `schema_with`/`value_type` attributes on
//    server request types (the point/edge id `oneOf` schemas) — run the
//    compare under `persistence,gpu,update-check` and it fails on those
//    alone;
//  * `prometheus` merges the `/metrics` path (`MetricsApiDoc`).
//
// Nothing else moves the document: `velesdb-core`'s own `openapi` and
// `persistence` are force-on through this crate's unconditional
// dependency features, so every remaining flag (`gpu`, `update-check`,
// `test-fault-injection`, ...) is invisible to it. Under any feature set
// missing one of the two — the workspace sweep included — the test
// compiles to nothing, which `#[ignore]` could never do: an
// `UPDATE_OPENAPI_SNAPSHOT=1 ... --ignored` run under the wrong features
// used to be able to write the wrong-shaped document to docs/. Under a
// set containing both it is an ordinary test and a stale spec fails
// `cargo test` outright, no name filter needed. The `openapi-drift` CI
// job still invokes it by name — and fails the step when the summary
// reports anything but `1 passed`, so renaming or re-gating it cannot
// green the job on zero tests run.
#[cfg(all(feature = "openapi", feature = "prometheus"))]
#[test]
fn generate_openapi_spec_files() {
    let openapi = ApiDoc::openapi();
    let json = openapi
        .to_pretty_json()
        .expect("Failed to serialize OpenAPI JSON");
    let yaml = serde_saphyr::to_string_with_options(
        &openapi,
        serde_saphyr::ser_options! {
            prefer_block_scalars: false,
            yaml_12: true,
            no_lang_directive: true,
        },
    )
    .expect("Failed to serialize OpenAPI YAML");

    // docs/ relative to workspace root
    let docs_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("test: CARGO_MANIFEST_DIR has a parent (crates/)")
        .parent()
        .expect("test: crates/ has a parent (workspace root)")
        .join("docs");
    let json_path = docs_dir.join("openapi.json");
    let yaml_path = docs_dir.join("openapi.yaml");

    if update_openapi_snapshot_requested() {
        std::fs::create_dir_all(&docs_dir).expect("Failed to create docs dir");
        std::fs::write(&json_path, &json).expect("Failed to write openapi.json");
        std::fs::write(&yaml_path, &yaml).expect("Failed to write openapi.yaml");
    } else {
        let committed_json = std::fs::read_to_string(&json_path).expect(
            "Failed to read docs/openapi.json (run with UPDATE_OPENAPI_SNAPSHOT=1 to create it)",
        );
        let committed_yaml = std::fs::read_to_string(&yaml_path).expect(
            "Failed to read docs/openapi.yaml (run with UPDATE_OPENAPI_SNAPSHOT=1 to create it)",
        );
        assert_eq!(
            json, committed_json,
            "docs/openapi.json is stale — rerun with UPDATE_OPENAPI_SNAPSHOT=1 to regenerate"
        );
        assert_eq!(
            yaml, committed_yaml,
            "docs/openapi.yaml is stale — rerun with UPDATE_OPENAPI_SNAPSHOT=1 to regenerate"
        );
    }

    // Verify key endpoints are present
    assert!(
        json.contains("sparse"),
        "OpenAPI spec should contain sparse endpoints"
    );
    assert!(
        json.contains("/graph/edges"),
        "Should contain graph edge endpoints"
    );
    assert!(
        json.contains("/graph/traverse"),
        "Should contain graph traverse endpoint"
    );
    assert!(
        json.contains("/stream/insert"),
        "Should contain stream insert endpoint"
    );
    assert!(
        json.contains("/match"),
        "Should contain match query endpoint"
    );
    assert!(
        json.contains("/search/multi"),
        "Should contain multi-query search endpoint"
    );
}

#[test]
fn test_openapi_has_license() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(
        json.contains("VelesDB Core License 1.0"),
        "Should have VelesDB Core License 1.0"
    );
}

#[test]
fn test_openapi_pretty_json() {
    let openapi = ApiDoc::openapi();
    let pretty_json = openapi
        .to_pretty_json()
        .expect("Failed to serialize pretty JSON");
    assert!(
        pretty_json.contains('\n'),
        "Pretty JSON should have newlines"
    );
    assert!(
        pretty_json.len() > 1000,
        "OpenAPI spec should be substantial"
    );
}

/// Regression guard for #2263. utoipa copies doc comments into the document
/// as they are written, and only rustdoc resolves an intra-doc link: a
/// client, or an SDK generated from the document, shows `` [`Point`] `` as
/// literal brackets. The doc comment of an item the document exposes names it
/// with a code span instead, and this test fails on any link syntax left in a
/// published description or summary. It reads them with pulldown-cmark, as
/// rustdoc does, through the guard velesdb-memory checks its MCP schemas
/// with (`velesdb-rustdoc-guard`, #2330), not a hand-written scan.
#[test]
fn test_openapi_descriptions_carry_no_rustdoc_link() {
    let doc = serde_json::to_value(ApiDoc::openapi()).expect("test: the document serializes");
    let linked =
        velesdb_rustdoc_guard::strings_with_rustdoc_links(&doc, &["description", "summary"]);
    assert!(
        linked.is_empty(),
        "rustdoc link syntax published at {linked:?}: name the item with a code span in its \
         doc comment instead"
    );
}

#[test]
fn test_openapi_has_all_metrics_documented() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(json.contains("cosine"), "Should document cosine metric");
    assert!(
        json.contains("euclidean"),
        "Should document euclidean metric"
    );
    assert!(json.contains("dot"), "Should document dot product metric");
    assert!(json.contains("hamming"), "Should document hamming metric");
    assert!(json.contains("jaccard"), "Should document jaccard metric");
}

#[test]
fn test_openapi_has_storage_mode_documented() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(
        json.contains("storage_mode"),
        "Should document storage_mode parameter"
    );
}

#[test]
fn test_openapi_has_search_types_documented() {
    let openapi = ApiDoc::openapi();
    let json = openapi.to_json().expect("Failed to serialize OpenAPI spec");
    assert!(json.contains("text_search"), "Should document text search");
    assert!(
        json.contains("hybrid_search"),
        "Should document hybrid search"
    );
    assert!(json.contains("batch"), "Should document batch search");
}

#[test]
fn test_create_collection_request_default_metric() {
    let json = r#"{"name": "test", "dimension": 128}"#;
    let req: CreateCollectionRequest =
        serde_json::from_str(json).expect("test: valid CreateCollectionRequest JSON");
    assert_eq!(req.metric, "cosine");
}

#[test]
fn test_create_collection_request_with_hamming() {
    let json = r#"{"name": "test", "dimension": 128, "metric": "hamming"}"#;
    let req: CreateCollectionRequest =
        serde_json::from_str(json).expect("test: valid CreateCollectionRequest JSON");
    assert_eq!(req.metric, "hamming");
}

#[test]
fn test_create_collection_request_with_jaccard() {
    let json = r#"{"name": "test", "dimension": 128, "metric": "jaccard"}"#;
    let req: CreateCollectionRequest =
        serde_json::from_str(json).expect("test: valid CreateCollectionRequest JSON");
    assert_eq!(req.metric, "jaccard");
}

#[test]
fn test_create_collection_request_with_storage_mode() {
    let json = r#"{"name": "test", "dimension": 128, "storage_mode": "sq8"}"#;
    let req: CreateCollectionRequest =
        serde_json::from_str(json).expect("test: valid CreateCollectionRequest JSON");
    assert_eq!(req.storage_mode, "sq8");
}

#[test]
fn test_search_request_deserialize() {
    let json = r#"{"vector": [0.1, 0.2, 0.3], "top_k": 5}"#;
    let req: SearchRequest = serde_json::from_str(json).expect("test: valid SearchRequest JSON");
    assert_eq!(req.vector, vec![0.1, 0.2, 0.3]);
    assert_eq!(req.top_k, 5);
}

#[test]
fn test_batch_search_request_deserialize() {
    let json = r#"{"searches": [{"vector": [0.1, 0.2], "top_k": 3}]}"#;
    let req: BatchSearchRequest =
        serde_json::from_str(json).expect("test: valid BatchSearchRequest JSON");
    assert_eq!(req.searches.len(), 1);
    assert_eq!(req.searches[0].top_k, 3);
}

#[test]
fn test_text_search_request_deserialize() {
    let json = r#"{"query": "machine learning", "top_k": 10}"#;
    let req: TextSearchRequest =
        serde_json::from_str(json).expect("test: valid TextSearchRequest JSON");
    assert_eq!(req.query, "machine learning");
    assert_eq!(req.top_k, 10);
}

#[test]
fn test_hybrid_search_request_deserialize() {
    let json = r#"{"vector": [0.1, 0.2], "query": "test", "top_k": 5}"#;
    let req: HybridSearchRequest =
        serde_json::from_str(json).expect("test: valid HybridSearchRequest JSON");
    assert_eq!(req.vector, vec![0.1, 0.2]);
    assert_eq!(req.query, "test");
    assert_eq!(req.top_k, 5);
}

#[test]
fn test_upsert_points_request_deserialize() {
    let json = r#"{"points": [{"id": 1, "vector": [0.1, 0.2]}]}"#;
    let req: UpsertPointsRequest =
        serde_json::from_str(json).expect("test: valid UpsertPointsRequest JSON");
    assert_eq!(req.points.len(), 1);
    assert_eq!(req.points[0].id, 1);
}

#[test]
fn test_collection_response_serialize() {
    let resp = CollectionResponse {
        name: "test".to_string(),
        dimension: 128,
        metric: "cosine".to_string(),
        storage_mode: "full".to_string(),
        point_count: 100,
    };
    let json = serde_json::to_string(&resp).expect("test: serialize CollectionResponse");
    assert!(json.contains("\"name\":\"test\""));
    assert!(json.contains("\"dimension\":128"));
    assert!(json.contains("\"metric\":\"cosine\""));
    assert!(json.contains("\"storage_mode\":\"full\""));
    assert!(json.contains("\"point_count\":100"));
}

#[test]
fn test_search_response_serialize() {
    let resp = SearchResponse {
        results: vec![SearchResultResponse {
            id: 1,
            score: 0.95,
            payload: None,
        }],
    };
    let json = serde_json::to_string(&resp).expect("test: serialize SearchResponse");
    assert!(json.contains("\"results\""));
    // IDs are serialized as strings to prevent JavaScript precision loss (WP-0D).
    assert!(json.contains("\"id\":\"1\""));
}

#[test]
fn test_error_response_serialize() {
    let resp = ErrorResponse {
        error: "Test error".to_string(),
        code: None,
    };
    let json = serde_json::to_string(&resp).expect("test: serialize ErrorResponse");
    assert!(json.contains("\"error\":\"Test error\""));
    // code: None is omitted from JSON output
    assert!(!json.contains("\"code\""));
}

// ========================================================================
// OpenAPI <-> Router structural conformance
// ========================================================================

/// Extracts every `(path_template, HTTP method)` pair declared in the
/// OpenAPI spec. Returns a sorted `Vec` for deterministic assertions.
fn extract_openapi_operations() -> Vec<(String, axum::http::Method)> {
    let openapi = ApiDoc::openapi();
    let mut ops = Vec::new();
    for (path, item) in &openapi.paths.paths {
        if item.get.is_some() {
            ops.push((path.clone(), axum::http::Method::GET));
        }
        if item.post.is_some() {
            ops.push((path.clone(), axum::http::Method::POST));
        }
        if item.put.is_some() {
            ops.push((path.clone(), axum::http::Method::PUT));
        }
        if item.delete.is_some() {
            ops.push((path.clone(), axum::http::Method::DELETE));
        }
        if item.patch.is_some() {
            ops.push((path.clone(), axum::http::Method::PATCH));
        }
    }
    ops.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.as_str().cmp(b.1.as_str())));
    ops
}

/// Converts an OpenAPI path template into a concrete URI by replacing
/// each `{param}` placeholder with a safe dummy value.
fn template_to_uri(template: &str) -> String {
    template
        .replace("{name}", "test_col")
        .replace("{id}", "1")
        .replace("{node_id}", "1")
        .replace("{edge_id}", "1")
        .replace("{label}", "test_label")
        .replace("{property}", "test_prop")
}

/// Creates a minimal [`AppState`] backed by an ephemeral directory.
/// Returns both the state and the `TempDir` guard (must stay alive).
fn create_conformance_state() -> (std::sync::Arc<AppState>, tempfile::TempDir) {
    let dir = tempfile::TempDir::new().expect("test: create temp dir");
    let db = Database::open(dir.path()).expect("test: open database");
    let state = std::sync::Arc::new(AppState {
        db,
        onboarding_metrics: OnboardingMetrics::default(),
        ready: AtomicBool::new(true),
        operational_metrics: velesdb_core::metrics::OperationalMetrics::new_arc(),
        query_duration_histogram: Arc::new(velesdb_core::metrics::DurationHistogram::new()),
    });
    (state, dir)
}

/// Returns `true` when the response is Axum's built-in fallback (route
/// not found), which is a `404` with an empty body. Handler-generated
/// 404s always carry a non-empty JSON body.
async fn is_axum_fallback(resp: axum::http::Response<axum::body::Body>) -> bool {
    if resp.status() != axum::http::StatusCode::NOT_FOUND {
        return false;
    }
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("test: read response body");
    body.is_empty()
}

/// Structural conformance: every `(path, method)` declared in the OpenAPI
/// spec must be reachable through the Axum router (must NOT hit Axum's
/// built-in fallback 404).
#[tokio::test]
async fn test_openapi_routes_match_router() {
    let operations = extract_openapi_operations();
    assert!(
        !operations.is_empty(),
        "OpenAPI spec should declare at least one operation"
    );

    let (state, _dir) = create_conformance_state();
    let router = crate::routes::api_routes().with_state(state);

    let mut failures: Vec<String> = Vec::new();
    for (template, method) in &operations {
        let uri = template_to_uri(template);
        let req = axum::http::Request::builder()
            .method(method)
            .uri(&uri)
            .header("content-type", "application/json")
            .body(axum::body::Body::from("{}"))
            .expect("test: build request");

        let resp = tower::ServiceExt::oneshot(router.clone(), req)
            .await
            .expect("test: send request");

        if is_axum_fallback(resp).await {
            failures.push(format!("{method} {template}"));
        }
    }

    assert!(
        failures.is_empty(),
        "OpenAPI operations with no matching router route:\n  {}",
        failures.join("\n  ")
    );
}

/// An operation with a body documents what it answers to one it cannot read:
/// no JSON, a wrong type of field, a wrong `Content-Type`, too large.
#[tokio::test]
async fn test_every_refusal_of_a_body_is_documented() {
    let (state, _dir) = create_conformance_state();
    let limit = crate::routes::JSON_BODY_LIMIT;
    let router = crate::routes::api_routes_with_body_limit(limit).with_state(state);
    let spec = serde_json::to_value(crate::ApiDoc::openapi()).expect("test: the document");
    let too_large = " ".repeat(limit + 1);
    let json = "application/json";
    let refused = [
        ("400", json, "{"),
        ("422", json, "\"a string\""),
        ("415", "text/csv", "{}"),
        ("413", json, too_large.as_str()),
    ];
    let mut wrong = Vec::new();
    for (path, item) in spec["paths"].as_object().expect("test: paths") {
        for (method, operation) in item.as_object().expect("test: operations") {
            if operation["requestBody"]["content"].get(json).is_none() {
                continue;
            }
            for (expected, content_type, body) in refused {
                let uri = template_to_uri(path);
                let method = method.to_uppercase();
                let status = status_of(&router, &method, &uri, content_type, body).await;
                let documented = operation["responses"].get(expected).is_some();
                if status.as_str() != expected || !documented {
                    wrong.push(format!(
                        "{method} {path} {expected}: {status}, {documented}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

async fn status_of(
    router: &axum::Router,
    method: &str,
    uri: &str,
    content_type: &str,
    body: &str,
) -> axum::http::StatusCode {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", content_type)
        .body(axum::body::Body::from(body.to_string()))
        .expect("test: build request");
    let response = tower::ServiceExt::oneshot(router.clone(), request).await;
    response.expect("test: send request").status()
}

/// Status of `POST uri` with a body of `size` bytes through `router`.
async fn post_status(router: &axum::Router, uri: &str, size: usize) -> axum::http::StatusCode {
    let req = axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        // The type each route documents: the raw route refuses any other
        // with 415 before it reads a byte (`handlers::content_type`).
        .header(
            "content-type",
            if uri.ends_with("/raw") {
                "application/octet-stream"
            } else {
                "application/json"
            },
        )
        .body(axum::body::Body::from(vec![b' '; size]))
        .expect("test: build request");
    tower::ServiceExt::oneshot(router.clone(), req)
        .await
        .expect("test: send request")
        .status()
}

/// `[server] max_body_size` above 2 MiB raises the point-upload routes alone:
/// the upload sub-router's own limit must win over the router-wide cap, and
/// the cap must still hold everywhere else.
#[tokio::test]
async fn test_max_body_size_above_the_json_cap_raises_upload_routes_only() {
    let (state, _dir) = create_conformance_state();
    let max_body_size = 2 * crate::routes::JSON_BODY_LIMIT;
    let router = crate::routes::api_routes_with_body_limit(max_body_size).with_state(state);
    let between = crate::routes::JSON_BODY_LIMIT + 1024;
    let too_large = axum::http::StatusCode::PAYLOAD_TOO_LARGE;

    for upload in ["/collections/c/points", "/collections/c/points/raw"] {
        assert_ne!(
            post_status(&router, upload, between).await,
            too_large,
            "{upload}"
        );
        assert_eq!(
            post_status(&router, upload, max_body_size + 1).await,
            too_large,
            "{upload}"
        );
    }
    for other in ["/query", "/collections/c/search"] {
        assert_eq!(
            post_status(&router, other, between).await,
            too_large,
            "{other}"
        );
    }
}

/// Every operation that takes a body refuses the content types a browser can
/// send without a CORS preflight. The JSON routes get that from axum's
/// `Json` extractor, the stream and raw routes from
/// `handlers::content_type`; a route that read its body raw with neither
/// would let a page on any site send it data — this is what would catch
/// one. Derived from the spec, so a new body-taking route is covered by
/// declaring it.
#[tokio::test]
async fn test_every_body_route_refuses_preflight_free_content_types() {
    let spec = openapi_json();
    let operations: Vec<(String, String)> = spec["paths"]
        .as_object()
        .expect("paths")
        .iter()
        .flat_map(|(path, ops)| {
            ops.as_object()
                .expect("operations")
                .iter()
                .filter(|(_, op)| op.get("requestBody").is_some())
                .map(move |(method, _)| (path.clone(), method.to_ascii_uppercase()))
        })
        .collect();
    assert!(
        operations.len() > 20,
        "only {} operations take a body — the spec or this filter broke",
        operations.len()
    );

    let (state, _dir) = create_conformance_state();
    let router = crate::routes::api_routes().with_state(state);
    let mut accepted = Vec::new();
    for (template, method) in &operations {
        for content_type in [
            "text/plain",
            "application/x-www-form-urlencoded",
            "multipart/form-data; boundary=x",
        ] {
            let req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(template_to_uri(template))
                .header("content-type", content_type)
                .body(axum::body::Body::from("x"))
                .expect("test: build request");
            let status = tower::ServiceExt::oneshot(router.clone(), req)
                .await
                .expect("test: send request")
                .status();
            if status != axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE {
                accepted.push(format!("{method} {template} [{content_type}] -> {status}"));
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "body-taking routes that did not refuse a preflight-free content type:\n  {}",
        accepted.join("\n  ")
    );
}

/// `POST path` with `body` and `content_type` through `router`.
async fn post_body(
    router: &axum::Router,
    path: &str,
    content_type: &str,
    body: axum::body::Body,
) -> axum::http::Response<axum::body::Body> {
    let req = axum::http::Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", content_type)
        .body(body)
        .expect("test: build request");
    tower::ServiceExt::oneshot(router.clone(), req)
        .await
        .expect("test: send request")
}

/// The NDJSON stream route has no body limit, so `[server] max_body_size`
/// bounds one line instead: a line longer than it is dropped and counted as
/// malformed, and the lines around it are still inserted. This pins the
/// response contract; that the line is not held in memory is pinned by
/// `ndjson_lines_tests`, the response being the same either way.
#[tokio::test]
async fn test_stream_route_drops_a_line_longer_than_max_body_size() {
    const MAX_BODY_SIZE: usize = 1024;
    let (state, _dir) = create_conformance_state();
    let router = crate::routes::api_routes_with_body_limit(MAX_BODY_SIZE).with_state(state);

    let created = post_body(
        &router,
        "/collections",
        "application/json",
        axum::body::Body::from(r#"{"name":"lines","dimension":2,"metric":"cosine"}"#),
    )
    .await;
    assert_eq!(created.status(), axum::http::StatusCode::CREATED);

    // The oversized line arrives in chunks, none of which holds its newline.
    let mut chunks = vec![b"{\"id\":1,\"vector\":[1.0,0.0]}\n".to_vec()];
    chunks.extend(std::iter::repeat_n(vec![b'a'; 512], 64));
    chunks.push(b"\n{\"id\":2,\"vector\":[0.0,1.0]}\n".to_vec());
    let body = axum::body::Body::from_stream(futures::stream::iter(
        chunks.into_iter().map(Ok::<_, std::io::Error>),
    ));

    let response = post_body(
        &router,
        "/collections/lines/points/stream",
        "application/x-ndjson",
        body,
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("test: read response body");
    let report: Value = serde_json::from_slice(&bytes).expect("test: JSON report");
    assert_eq!(report["inserted"], 2, "{report}");
    assert_eq!(report["malformed"], 1, "{report}");
}
