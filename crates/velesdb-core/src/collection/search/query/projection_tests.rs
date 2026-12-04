use super::*;
use crate::point::Point;
use crate::velesql::{Column, SimilarityScoreExpr};

fn make_result(id: u64, score: f32, payload: serde_json::Value) -> SearchResult {
    SearchResult::new(
        Point {
            id,
            vector: vec![0.0; 4],
            payload: Some(payload),
            sparse_vectors: None,
        },
        score,
    )
}

#[test]
fn test_project_wildcard_returns_id_and_payload() {
    let result = make_result(42, 0.95, serde_json::json!({"title": "Hello", "count": 5}));
    let projected = project_single(&result, &SelectColumns::All);
    let obj = projected.as_object().expect("should be object");
    assert_eq!(obj["id"], 42);
    assert_eq!(obj["title"], "Hello");
    assert_eq!(obj["count"], 5);
    assert!(!obj.contains_key("vector"));
}

#[test]
fn test_project_wildcard_system_id_prevails() {
    let result = make_result(42, 0.95, serde_json::json!({"id": 999, "title": "Hello"}));
    let projected = project_single(&result, &SelectColumns::All);
    let obj = projected.as_object().unwrap();
    // System ID (42) must prevail over payload id (999)
    assert_eq!(obj["id"], 42);
}

#[test]
fn test_project_specific_columns() {
    let result = make_result(
        1,
        0.9,
        serde_json::json!({"title": "Doc", "category": "tech", "author": "Alice"}),
    );
    let columns = SelectColumns::Columns(vec![Column::new("title"), Column::new("category")]);
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();
    assert_eq!(obj.len(), 2);
    assert_eq!(obj["title"], "Doc");
    assert_eq!(obj["category"], "tech");
    assert!(!obj.contains_key("author"));
}

#[test]
fn test_project_similarity_score() {
    let result = make_result(1, 0.875, serde_json::json!({"title": "Doc"}));
    let expr = SimilarityScoreExpr {
        alias: Some("relevance".to_string()),
    };
    let projected = project_single(&result, &SelectColumns::SimilarityScore(expr));
    let obj = projected.as_object().unwrap();
    assert_eq!(obj.len(), 1);
    let relevance = obj["relevance"].as_f64().unwrap();
    assert!((relevance - 0.875).abs() < 1e-3);
}

#[test]
fn test_project_similarity_default_key() {
    let result = make_result(1, 0.5, serde_json::json!({}));
    let expr = SimilarityScoreExpr { alias: None };
    let projected = project_single(&result, &SelectColumns::SimilarityScore(expr));
    let obj = projected.as_object().unwrap();
    assert!(obj.contains_key("similarity"));
}

#[test]
fn test_project_nested_path() {
    let result = make_result(
        1,
        0.9,
        serde_json::json!({"meta": {"source": "wiki", "lang": "en"}}),
    );
    let columns = SelectColumns::Columns(vec![Column::new("meta.source")]);
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();
    assert_eq!(obj["meta.source"], "wiki");
}

#[test]
fn test_project_missing_field_returns_null() {
    let result = make_result(1, 0.9, serde_json::json!({"title": "Doc"}));
    let columns = SelectColumns::Columns(vec![Column::new("nonexistent")]);
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();
    assert!(obj["nonexistent"].is_null());
}

#[test]
fn test_project_mixed_columns_and_similarity() {
    let result = make_result(
        1,
        0.85,
        serde_json::json!({"title": "Doc", "author": "Bob"}),
    );
    let columns = SelectColumns::Mixed {
        columns: vec![Column::new("title")],
        aggregations: vec![],
        similarity_scores: vec![SimilarityScoreExpr {
            alias: Some("score".to_string()),
        }],
        qualified_wildcards: vec![],
        window_functions: vec![],
    };
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();
    assert_eq!(obj["title"], "Doc");
    assert!(!obj.contains_key("author"));
    let score = obj["score"].as_f64().unwrap();
    assert!((score - 0.85).abs() < 1e-3);
}

#[test]
fn test_project_qualified_wildcard_with_similarity() {
    let result = make_result(
        5,
        0.75,
        serde_json::json!({"title": "Article", "views": 100}),
    );
    let columns = SelectColumns::Mixed {
        columns: vec![],
        aggregations: vec![],
        similarity_scores: vec![SimilarityScoreExpr {
            alias: Some("relevance".to_string()),
        }],
        qualified_wildcards: vec!["ctx".to_string()],
        window_functions: vec![],
    };
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();
    assert_eq!(obj["id"], 5);
    assert_eq!(obj["title"], "Article");
    assert_eq!(obj["views"], 100);
    let rel = obj["relevance"].as_f64().unwrap();
    assert!((rel - 0.75).abs() < 1e-3);
}

#[test]
fn test_project_column_with_alias() {
    let result = make_result(1, 0.9, serde_json::json!({"title": "Hello World"}));
    let columns = SelectColumns::Columns(vec![Column::with_alias("title", "name")]);
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();
    assert_eq!(obj["name"], "Hello World");
    assert!(!obj.contains_key("title"));
}

#[test]
fn test_project_results_multiple() {
    let results = vec![
        make_result(1, 0.9, serde_json::json!({"title": "A"})),
        make_result(2, 0.8, serde_json::json!({"title": "B"})),
    ];
    let projected = project_results(&results, &SelectColumns::All);
    assert_eq!(projected.len(), 2);
    assert_eq!(projected[0]["id"], 1);
    assert_eq!(projected[1]["id"], 2);
}

#[test]
fn raw_projection_reads_the_source_even_if_output_names_are_present() {
    let query =
        crate::velesql::Parser::parse("SELECT meta AS whole, meta.v AS child FROM docs").unwrap();
    let raw = [
        make_result(
            1,
            0.0,
            serde_json::json!({"meta":{"v":7},"meta.v":9,"whole":0,"child":8}),
        ),
        make_result(2, 0.0, serde_json::json!({"meta":"scalar","child":8})),
        make_result(3, 0.0, serde_json::json!({"whole":0,"child":8})),
    ];
    let expected = vec![
        serde_json::json!({"whole":{"v":7},"child":7}),
        serde_json::json!({"whole":"scalar","child":null}),
        serde_json::json!({"whole":null,"child":null}),
    ];
    assert_eq!(project_results(&raw, &query.select.columns), expected);
    assert_eq!(project_query_results(&raw, &query), expected);
}

#[test]
fn test_order_by_similarity_bare_sorts_by_existing_score() {
    // This test validates the integration with ordering.rs SimilarityBare
    let results = vec![
        make_result(1, 0.5, serde_json::json!({"title": "Low"})),
        make_result(2, 0.9, serde_json::json!({"title": "High"})),
        make_result(3, 0.7, serde_json::json!({"title": "Mid"})),
    ];
    // Verify scores are preserved correctly for bare similarity ordering
    let projected = project_results(
        &results,
        &SelectColumns::SimilarityScore(SimilarityScoreExpr {
            alias: Some("score".to_string()),
        }),
    );
    let scores: Vec<f64> = projected
        .iter()
        .map(|r| r["score"].as_f64().unwrap())
        .collect();
    assert!((scores[0] - 0.5).abs() < 1e-3);
    assert!((scores[1] - 0.9).abs() < 1e-3);
    assert!((scores[2] - 0.7).abs() < 1e-3);
}

#[test]
fn test_project_wildcard_no_payload() {
    let result = SearchResult::new(
        Point {
            id: 7,
            vector: vec![0.0; 4],
            payload: None,
            sparse_vectors: None,
        },
        0.5,
    );
    let projected = project_single(&result, &SelectColumns::All);
    let obj = projected.as_object().unwrap();
    assert_eq!(obj.len(), 1);
    assert_eq!(obj["id"], 7);
}

#[test]
fn test_project_column_no_payload() {
    let result = SearchResult::new(
        Point {
            id: 7,
            vector: vec![0.0; 4],
            payload: None,
            sparse_vectors: None,
        },
        0.5,
    );
    let columns = SelectColumns::Columns(vec![Column::new("title")]);
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();
    assert!(obj["title"].is_null());
}

/// Issue #473: LET-injected values in the payload are visible through
/// `SelectColumns::Mixed` qualified wildcard expansion.
///
/// The execution pipeline injects LET binding values into `point.payload`
/// before calling `project_results`. This test verifies that those injected
/// keys survive the `project_mixed` path (wildcard expansion + named column).
#[test]
fn test_project_mixed_wildcard_exposes_let_injected_payload_field() {
    // Simulate post-LET-injection payload: original fields plus "hybrid" injected
    // by inject_let_into_payloads in select_dispatch.rs.
    let result = make_result(
        3,
        0.88,
        serde_json::json!({"title": "Doc", "idx": 7, "hybrid": 0.5}),
    );
    let columns = SelectColumns::Mixed {
        // SELECT docs.*, hybrid — qualified wildcard + explicit named column
        columns: vec![Column::new("hybrid")],
        aggregations: vec![],
        similarity_scores: vec![],
        qualified_wildcards: vec!["docs".to_string()],
        window_functions: vec![],
    };
    let projected = project_single(&result, &columns);
    let obj = projected.as_object().unwrap();

    // Wildcard expansion must include original payload fields.
    assert_eq!(obj["id"], 3);
    assert_eq!(obj["title"], "Doc");
    assert_eq!(obj["idx"], 7);
    // LET-injected value must appear: both via wildcard expansion and explicit column.
    let hybrid = obj["hybrid"].as_f64().expect("hybrid should be f64");
    assert!(
        (hybrid - 0.5).abs() < 1e-5,
        "hybrid should be 0.5, got {hybrid}"
    );
}

#[test]
fn vector_groups_publish_dotted_keys_counts_and_window_ranks() {
    let (_tmp, col) = crate::test_fixtures::fixtures::setup_collection(2);
    let points = [(1, "A"), (2, "B"), (3, "B")].map(|(id, team)| {
        crate::Point::new(
            id,
            vec![1.0, 0.0],
            Some(serde_json::json!({"meta":{"team":team}})),
        )
    });
    col.upsert(points).unwrap();
    for alias in ["meta", "ordinary"] {
        let sql = format!(
            "SELECT meta.team, COUNT(*) AS n, RANK() OVER (ORDER BY meta.team ASC) AS {alias} \
            FROM docs WHERE vector NEAR [1,0] GROUP BY meta.team ORDER BY meta.team DESC"
        );
        let query = crate::velesql::Parser::parse(&sql).unwrap();
        let hits = col
            .execute_query(&query, &std::collections::HashMap::new())
            .unwrap();
        let expected = vec![
            serde_json::json!({"meta.team":"B","n":2,(alias):2}),
            serde_json::json!({"meta.team":"A","n":1,(alias):1}),
        ];
        let raw: Vec<_> = hits
            .iter()
            .map(|r| r.point.payload.clone().unwrap())
            .collect();
        assert_eq!(raw, expected, "{sql}");
        assert_eq!(
            super::project_query_results(&hits, &query),
            expected,
            "{sql}"
        );
    }
}

#[test]
fn compound_set_keys_keep_each_operands_group_or_source_fields() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::Database::open(dir.path()).unwrap();
    seed_grouped_set_operands(&db);
    let grouped = "SELECT meta.team, COUNT(*) AS n, RANK() OVER (ORDER BY meta.team) AS r FROM grp WHERE vector NEAR [1,0] GROUP BY meta.team";
    let a = serde_json::json!({"meta.team":"A","n":1,"r":1});
    for (name, other, equal) in [
        ("same", a.clone(), true),
        (
            "diff",
            serde_json::json!({"meta.team":"B","n":7,"r":1}),
            false,
        ),
        (
            "count_diff",
            serde_json::json!({"meta.team":"A","n":7,"r":1}),
            false,
        ),
        (
            "rank_diff",
            serde_json::json!({"meta.team":"A","n":1,"r":2}),
            false,
        ),
    ] {
        let rank = if name == "rank_diff" {
            "rank"
        } else {
            "RANK() OVER (ORDER BY meta.team)"
        };
        let plain = format!("SELECT meta.team, k AS n, {rank} AS r FROM {name}");
        for (lhs, rhs, first) in [
            (grouped, plain.as_str(), &a),
            (plain.as_str(), grouped, &other),
        ] {
            for op in ["UNION ALL", "UNION", "INTERSECT", "EXCEPT"] {
                let sql = format!("{lhs} {op} {rhs} ORDER BY meta.team, n, r");
                let expected = match (op, equal) {
                    ("UNION ALL", _) | ("UNION", false) => vec![a.clone(), other.clone()],
                    ("INTERSECT" | "UNION", true) => vec![a.clone()],
                    ("EXCEPT", false) => vec![first.clone()],
                    _ => vec![],
                };
                assert_eq!(run_projected_sql(&db, &sql), expected, "{sql}");
            }
        }
    }
}

fn run_projected_sql(db: &crate::Database, sql: &str) -> Vec<serde_json::Value> {
    let query = crate::velesql::Parser::parse(sql).unwrap();
    crate::velesql::QueryValidator::validate(&query).unwrap();
    let rows = db
        .execute_query(&query, &std::collections::HashMap::new())
        .unwrap();
    super::project_query_results(&rows, &query)
}

fn seed_grouped_set_operands(db: &crate::Database) {
    for (name, team, dotted, k, rank) in [
        ("grp", "A", "unused", 1, 1),
        ("same", "A", "other", 1, 1),
        ("diff", "B", "A", 7, 1),
        ("count_diff", "A", "A", 7, 1),
        ("rank_diff", "A", "A", 1, 2),
    ] {
        db.create_collection(name, 2, crate::DistanceMetric::Euclidean)
            .unwrap();
        db.get_vector_collection(name)
            .unwrap()
            .upsert([crate::Point::new(
                1,
                vec![1., 0.],
                Some(
                    serde_json::json!({"meta":{"team":team},"meta.team":dotted,"k":k,"rank":rank}),
                ),
            )])
            .unwrap();
    }
}

#[test]
fn distinct_keys_read_published_group_columns_and_aggregates() {
    let (_dir, col) = crate::test_fixtures::fixtures::setup_collection(2);
    let points = [(1, "A"), (2, "B"), (3, "C"), (4, "C")].map(|(id, team)| {
        crate::Point::new(
            id,
            vec![1., 0.],
            Some(serde_json::json!({"meta":{"team":team}})),
        )
    });
    col.upsert(points).unwrap();
    for (project, expected) in [
        (
            "meta.team, COUNT(*) AS n",
            vec![
                serde_json::json!({"meta.team":"A","n":1}),
                serde_json::json!({"meta.team":"B","n":1}),
                serde_json::json!({"meta.team":"C","n":2}),
            ],
        ),
        (
            "COUNT(*) AS n",
            vec![serde_json::json!({"n":1}), serde_json::json!({"n":2})],
        ),
        (
            "COUNT(*) AS n, RANK() OVER (ORDER BY n DESC) AS r",
            vec![
                serde_json::json!({"n":1,"r":2}),
                serde_json::json!({"n":2,"r":1}),
            ],
        ),
    ] {
        let sql = format!("SELECT DISTINCT {project} FROM docs WHERE vector NEAR [1,0] GROUP BY meta.team ORDER BY meta.team");
        let query = crate::velesql::Parser::parse(&sql).unwrap();
        let hits = col
            .execute_query(&query, &std::collections::HashMap::new())
            .unwrap();
        assert_eq!(super::project_query_results(&hits, &query), expected);
    }
}
