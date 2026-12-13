//! Ordering of computed similarity scores and prefixes of a ranked result.

use crate::velesql::OrderByExpr;
use serde_json::json;

#[test]
fn window_alias_keeps_the_input_embedding() {
    use crate::point::Point;
    use crate::velesql::Parser;

    let (_dir, col) = crate::test_fixtures::fixtures::setup_collection(2);
    let points = [(1, [0.0, 1.0]), (2, [1.0, 0.0])]
        .into_iter()
        .map(|(id, emb)| {
            let payload = json!({ "emb": emb, "meta": { "emb": emb } });
            Point::new(id, vec![1.0, 0.0], Some(payload))
        });
    col.upsert(points).expect("test: seed embeddings");
    let params = std::collections::HashMap::from([("q".to_owned(), json!([1.0, 0.0]))]);
    for (prefix, alias, order, expected) in [
        ("", "rn", "similarity(emb, $q) DESC", 2),
        ("", "emb", "similarity(emb, $q) DESC", 2),
        ("", "meta", "similarity(meta.emb, $q) DESC", 2),
        ("", "emb", "emb ASC", 1),
        ("", "emb", "emb DESC", 2),
        ("", "meta", "(meta * 2) DESC", 2),
        ("LET k = emb * 2 ", "emb", "k DESC", 2),
    ] {
        let sql = format!(
            "{prefix}SELECT id, ROW_NUMBER() OVER (ORDER BY id) AS {alias} \
             FROM docs ORDER BY {order} LIMIT 1"
        );
        let query = Parser::parse(&sql).expect("test: parse window query");
        let rows = col
            .execute_query(&query, &params)
            .expect("test: order window");
        assert_eq!(rows.len(), 1, "{sql}");
        assert_eq!(rows[0].point.id, expected, "{sql}");
        assert_eq!(
            rows[0].point.payload.as_ref().unwrap()[alias],
            expected,
            "{sql}"
        );
        if order.starts_with("similarity(") {
            assert_eq!(rows[0].component_score("vector_score"), Some(1.0), "{sql}");
        }
    }
}

#[test]
fn similarity_score_order_keeps_nan_last_and_signed_zeros_tied() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    for descending in [true, false] {
        let key = crate::velesql::SelectOrderBy {
            expr: OrderByExpr::SimilarityBare,
            descending,
        };
        for higher in [true, false] {
            let cmp = |a, b| key.directed_score(a, b, higher);
            let numeric = if descending == higher { Greater } else { Less };
            assert_eq!(cmp(Some(-1.0), Some(1.0)), numeric);
            assert_eq!(cmp(Some(-0.0), Some(0.0)), Equal);
            for nan in [f32::NAN, -f32::NAN] {
                assert_eq!(cmp(Some(nan), Some(f32::INFINITY)), Greater);
                assert_eq!(cmp(Some(f32::NEG_INFINITY), Some(nan)), Less);
                assert_eq!(cmp(Some(nan), Some(-nan)), Equal);
                assert_eq!(
                    cmp(None, Some(nan)),
                    if descending { Less } else { Greater }
                );
            }
        }
    }
}

/// Ordering only the `leading` first rows puts exactly the rows a full
/// sort puts there, in the same order — ties broken by id, a missing key
/// last under `ASC` and first under `DESC` — for every `leading` from
/// none to past the end.
#[test]
fn test_leading_rows_equal_the_full_sort_prefix() {
    use crate::point::{Point, SearchResult};
    use crate::velesql::SelectOrderBy;

    let (_dir, col) = crate::test_fixtures::fixtures::setup_collection(2);
    let rows: Vec<SearchResult> = (1..=30u64)
        .map(|id| {
            // Four equal-key buckets in an order unrelated to the id,
            // and every seventh row without the key.
            let payload = if id.is_multiple_of(7) {
                json!({})
            } else {
                json!({ "g": (id * 5) % 4 })
            };
            SearchResult::new(Point::new(id, vec![1.0, 0.0], Some(payload)), 0.0)
        })
        .collect();
    let params = std::collections::HashMap::new();
    for descending in [false, true] {
        let order_by = [SelectOrderBy {
            expr: OrderByExpr::Field("g".to_string()),
            descending,
        }];
        let mut full = rows.clone();
        col.apply_order_by(&mut full, &order_by, &params)
            .expect("test: full sort");
        for leading in 0..=rows.len() + 1 {
            let mut partial = rows.clone();
            col.apply_order_by_with_let(&mut partial, &order_by, &params, &[], leading)
                .expect("test: leading sort");
            let kept = leading.min(rows.len());
            let ids = |r: &[SearchResult]| r[..kept].iter().map(|r| r.point.id).collect::<Vec<_>>();
            assert_eq!(
                ids(&partial),
                ids(&full),
                "descending {descending}, leading {leading}"
            );
        }
    }
}

/// `RANK() OVER (ORDER BY similarity() DESC)` ranks the most similar row
/// first under every metric, as the statement's own ORDER BY does: under a
/// distance metric the smallest score is the most similar.
#[test]
fn window_similarity_desc_ranks_the_most_similar_row_first() {
    use crate::collection::Collection;
    use crate::point::Point;
    use crate::velesql::Parser;
    use crate::DistanceMetric;

    // Against [1, 0], ids 1..=4 are both ever less cosine-similar and ever
    // farther in Euclidean distance.
    let vectors = [
        (1, [1.0, 0.0]),
        (2, [1.0, 1.0]),
        (3, [0.0, 1.0]),
        (4, [-1.0, 1.0]),
    ];
    let sql = "SELECT id, RANK() OVER (ORDER BY similarity() DESC) AS r \
               FROM docs WHERE vector NEAR $q LIMIT 4";
    let query = Parser::parse(sql).expect("test: parse window query");
    let params = std::collections::HashMap::from([("q".to_owned(), json!([1.0, 0.0]))]);
    for metric in [DistanceMetric::Cosine, DistanceMetric::Euclidean] {
        let dir = tempfile::tempdir().expect("test: temp dir");
        let col = Collection::create(dir.path().to_path_buf(), 2, metric)
            .expect("test: create collection");
        col.upsert(
            vectors
                .iter()
                .map(|&(id, v)| Point::new(id, v.to_vec(), None)),
        )
        .expect("test: seed vectors");
        let rows = col.execute_query(&query, &params).expect("test: rank");
        assert_eq!(rows.len(), 4, "{metric:?}");
        for row in rows {
            let rank = row.point.payload.as_ref().expect("test: rank payload")["r"].clone();
            assert_eq!(rank, json!(row.point.id), "{metric:?}: id {}", row.point.id);
        }
    }
}

/// Even vectors with finite components can produce non-finite metric scores.
#[test]
fn window_score_ranks_match_select_in_both_directions() {
    use crate::velesql::Parser;

    let scores = [
        f32::NAN,
        -0.0,
        f32::INFINITY,
        0.0,
        -f32::NAN,
        f32::NEG_INFINITY,
        1.0,
    ];
    for keyword in ["ASC", "DESC"] {
        let sql = format!(
            "SELECT id, RANK() OVER (ORDER BY similarity() {keyword}) AS r, \
            DENSE_RANK() OVER (ORDER BY similarity() {keyword}) AS d, \
            ROW_NUMBER() OVER (ORDER BY similarity() {keyword}) AS n \
            FROM docs ORDER BY similarity() {keyword}"
        );
        let stmt = Parser::parse(&sql).unwrap().select;
        let window_functions = stmt.columns.window_functions();
        assert_eq!(window_functions.len(), 3);
        for higher in [false, true] {
            let mut rows: Vec<_> = scores
                .iter()
                .enumerate()
                .map(|(i, &score)| {
                    crate::SearchResult::new(crate::Point::new(i as u64, vec![], None), score)
                })
                .collect();
            crate::velesql::window_evaluator::evaluate_projection_windows(
                &mut rows,
                window_functions,
                &mut crate::velesql::window_evaluator::WindowInputs::default(),
                &[],
                higher,
            )
            .unwrap();
            assert_window_ranks(&rows, &scores, &stmt.order_by.as_ref().unwrap()[0], higher);
        }
    }
}

fn assert_window_ranks(
    rows: &[crate::SearchResult],
    scores: &[f32],
    order: &crate::velesql::SelectOrderBy,
    higher: bool,
) {
    let mut indices: Vec<_> = (0..scores.len()).collect();
    let compare =
        |a: usize, b: usize| order.directed_score(Some(scores[a]), Some(scores[b]), higher);
    indices.sort_by(|&a, &b| compare(a, b));
    let (mut rank, mut dense) = (1, 1);
    for (position, &i) in indices.iter().enumerate() {
        if position > 0 && !compare(i, indices[position - 1]).is_eq() {
            rank = position + 1;
            dense += 1;
        }
        let actual = rows[i].point.payload.as_ref().unwrap();
        assert_eq!(
            (
                actual["r"].as_u64(),
                actual["d"].as_u64(),
                actual["n"].as_u64()
            ),
            (Some(rank as u64), Some(dense), Some(position as u64 + 1)),
            "{order:?}, higher={higher}, score={:?}",
            scores[i]
        );
    }
}

/// A quoted segment of a dotted ORDER BY key names the field WHERE names:
/// ``meta.`order` `` sorts by `meta.order`, not by a field whose name
/// holds the quotes (which no row has, leaving the rows unsorted).
#[test]
fn a_quoted_dotted_key_sorts_by_the_field_it_names() {
    use crate::point::Point;
    use crate::velesql::Parser;

    let (_dir, col) = crate::test_fixtures::fixtures::setup_collection(2);
    let points = [(1, 3), (2, 1), (3, 2)].into_iter().map(|(id, order)| {
        Point::new(
            id,
            vec![1.0, 0.0],
            Some(json!({ "meta": { "order": order } })),
        )
    });
    col.upsert(points).expect("test: seed rows");
    for (key, expected) in [
        ("meta.`order` ASC", [2, 3, 1]),
        (r#""meta"."order" DESC"#, [1, 3, 2]),
    ] {
        let sql = format!("SELECT * FROM docs ORDER BY {key} LIMIT 10");
        let query = Parser::parse(&sql).expect("test: parse");
        let rows = col
            .execute_query(&query, &std::collections::HashMap::new())
            .expect("test: order rows");
        let ids: Vec<u64> = rows.iter().map(|row| row.point.id).collect();
        assert_eq!(ids, expected, "{sql}");
    }
}
