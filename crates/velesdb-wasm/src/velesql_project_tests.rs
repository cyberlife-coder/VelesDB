use super::*;

fn rows() -> Vec<OwnedScanRow> {
    vec![
        OwnedScanRow::new(1, 0.9, Some(serde_json::json!({"cat": "a", "title": "X"}))),
        OwnedScanRow::new(2, 0.5, Some(serde_json::json!({"cat": "b", "title": "Y"}))),
    ]
}

#[test]
fn test_to_search_results_preserves_id_score_payload() {
    let results = to_search_results(rows());
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].point.id, 1);
    assert!((results[0].score - 0.9).abs() < f32::EPSILON);
    assert_eq!(results[1].point.payload.as_ref().unwrap()["cat"], "b");
}

#[test]
fn test_to_search_results_tags_only_a_vector_scored_row() {
    let rows = vec![
        OwnedScanRow::vector_scored(1, 0.75, None),
        OwnedScanRow::new(2, 1.0, None),
    ];
    let results = to_search_results(rows);
    let tagged = results[0]
        .component_scores
        .as_deref()
        .expect("test: a vector-scored row carries its vector component");
    assert_eq!(tagged, [("vector_score", 0.75)]);
    assert!(
        results[1].component_scores.is_none(),
        "a row whose score is not a vector similarity carries no breakdown"
    );
}

#[test]
fn test_project_specific_columns_only() {
    let mut stmt = SelectStatement::empty();
    stmt.columns = SelectColumns::Columns(vec![velesdb_core::velesql::Column::new("cat")]);
    let results = to_search_results(rows());
    let out = project(&stmt, &results).expect("test: project");
    let body: serde_json::Value = serde_json::from_str(out[0].data_json_ref()).expect("test: json");
    let obj = body.as_object().expect("test: obj");
    assert_eq!(obj.keys().collect::<Vec<_>>(), vec!["cat"]);
    // Real id/score are preserved on the row handle even though the body
    // only carries the projected column.
    assert_eq!(out[0].id(), 1);
}

#[test]
fn test_project_alias_renames() {
    let mut stmt = SelectStatement::empty();
    stmt.columns = SelectColumns::Columns(vec![velesdb_core::velesql::Column::with_alias(
        "title", "name",
    )]);
    let results = to_search_results(rows());
    let out = project(&stmt, &results).expect("test: project");
    let body: serde_json::Value = serde_json::from_str(out[0].data_json_ref()).expect("test: json");
    assert!(body.get("name").is_some());
    assert!(body.get("title").is_none());
}

#[test]
fn test_inject_window_functions_noop_without_window() {
    let stmt = SelectStatement::empty();
    let mut results = to_search_results(rows());
    inject_window_functions(&stmt, &mut results, &mut WindowInputs::default(), &[], true)
        .expect("test: noop");
    // Payload untouched.
    assert_eq!(results[0].point.payload.as_ref().unwrap()["cat"], "a");
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn projected_window_ranks_keep_scores_and_similarly_named_fields_distinct() {
    use velesdb_core::velesql::Parser;
    let scores = [
        f32::NAN,
        f32::NEG_INFINITY,
        -0.0,
        0.0,
        f32::INFINITY,
        -f32::NAN,
    ];
    for keyword in ["ASC", "DESC"] {
        let sql = format!(
            "SELECT id, RANK() OVER (ORDER BY similarity() {keyword}) AS sr, \
            RANK() OVER (ORDER BY similarity ASC) AS fr, \
            RANK() OVER (ORDER BY \"similarity()\" DESC) AS qr FROM docs"
        );
        let stmt = Parser::parse(&sql).unwrap().select;
        for higher in [false, true] {
            let projected = project_window_scores(&stmt, &scores, higher);
            for (i, row) in projected.iter().enumerate() {
                let body: serde_json::Value = serde_json::from_str(row.data_json_ref()).unwrap();
                let higher_first = (keyword == "DESC") == higher;
                let rank = 1 + scores
                    .iter()
                    .filter(|&&other| {
                        velesdb_core::distance::rank_scores(other, scores[i], higher_first).is_lt()
                    })
                    .count();
                assert_eq!(body["sr"], rank, "{keyword}, higher={higher}, id={i}");
                assert_eq!(body["fr"], i + 1, "unquoted field at {i}");
                assert_eq!(body["qr"], scores.len() - i, "quoted field at {i}");
            }
        }
    }
}

fn project_window_scores(
    stmt: &SelectStatement,
    scores: &[f32],
    higher: bool,
) -> Vec<crate::velesql_result::QueryResultRow> {
    let rows = scores
        .iter()
        .enumerate()
        .map(|(i, &score)| {
            OwnedScanRow::vector_scored(
                i as u64,
                score,
                Some(serde_json::json!({"similarity": i, "similarity()": i})),
            )
        })
        .collect();
    let mut results = to_search_results(rows);
    inject_window_functions(
        stmt,
        &mut results,
        &mut WindowInputs::default(),
        &[],
        higher,
    )
    .unwrap();
    project(stmt, &results).unwrap()
}
