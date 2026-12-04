use super::{GroupInput, Grouper};
use crate::velesql::Parser;
use serde_json::json;

#[test]
fn the_last_projected_use_moves_the_best_rows_json() {
    let query = Parser::parse(
        "SELECT g, FIRST(doc) AS a, COUNT(*) AS n, FIRST(doc) AS b FROM c GROUP BY g",
    )
    .expect("test: parse");
    let payload = json!({"g": 1, "doc": {"levels": [{"text": "x".repeat(4096)}]}});
    let mut groups = Grouper::new(&query.select, None, true).expect("test: group");
    groups
        .push(GroupInput::new(1, 0.0, Some(&payload)))
        .expect("test: push");

    let captured = &groups.groups[0].first_values;
    assert_eq!(captured.len(), 1);
    let allocation = captured[0]["levels"][0]["text"]
        .as_str()
        .expect("test: captured")
        .as_ptr();
    let rows = groups.finish();
    assert_eq!(rows[0].row["a"], payload["doc"]);
    assert_eq!(rows[0].row["a"], rows[0].row["b"]);
    assert_eq!(
        rows[0].row["b"]["levels"][0]["text"]
            .as_str()
            .expect("test: projected")
            .as_ptr(),
        allocation
    );
}

#[test]
fn having_reads_best_row_slots_across_composite_groups() {
    let query = Parser::parse(
        "SELECT a, b, FIRST(id) AS winner, FIRST(doc) AS doc FROM c GROUP BY a, b \
         HAVING FIRST(threshold) = 9007199254740993 OR FIRST(id) > 1 AND COUNT(*) > 1",
    )
    .expect("test: parse");
    let mut groups =
        Grouper::new(&query.select, query.select.having.as_ref(), true).expect("test: group");
    let rows = [
        (9, json!({"a": 1, "b": "x", "threshold": 0})),
        (
            1,
            json!({"a": 1.0, "b": "x", "threshold": 9_007_199_254_740_993_u64, "doc": {"deep": [1]}}),
        ),
        (
            4,
            json!({"a": 1, "b": "y", "threshold": {"not": ["numeric"]}, "doc": null}),
        ),
        (5, json!({"a": 1, "b": "y"})),
        (
            7,
            json!({"a": 1, "b": "z", "threshold": 9_007_199_254_740_992_u64}),
        ),
    ];
    for (id, payload) in &rows {
        groups
            .push(GroupInput::new(*id, 0.0, Some(payload)))
            .expect("test: push");
    }
    let output: Vec<_> = groups.finish().into_iter().map(|g| g.row).collect();
    assert_eq!(
        output,
        [
            json!({"a": 1, "b": "x", "winner": 1, "doc": {"deep": [1]}}),
            json!({"a": 1, "b": "y", "winner": 4, "doc": null}),
        ]
    );
}

#[test]
fn having_only_first_uses_the_winning_vector_and_its_score() {
    let query = Parser::parse(
        "SELECT g, FIRST(id) AS winner FROM c WHERE vector NEAR $v GROUP BY g \
         HAVING FIRST(score) < 1 AND FIRST(cost) != 0",
    )
    .expect("test: parse");
    let payloads = [json!({"g": "a", "cost": [2]}), json!({"g": "a", "cost": 2})];
    let run = |higher_is_better| {
        let mut groups = Grouper::new(
            &query.select,
            query.select.having.as_ref(),
            higher_is_better,
        )
        .expect("test: group");
        for (id, score, payload) in [(1, 0.75, &payloads[0]), (2, 0.25, &payloads[1])] {
            groups
                .push(GroupInput::new(id, score, Some(payload)))
                .expect("test: push");
        }
        groups.finish()
    };
    assert!(run(true).is_empty());
    assert_eq!(run(false)[0].row, json!({"g": "a", "winner": 2}));
}
