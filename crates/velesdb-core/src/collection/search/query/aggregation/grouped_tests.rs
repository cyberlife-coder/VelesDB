use super::{feed_joined_groups, Grouper};
use crate::error::{Error, GuardRailKind, TimeoutBudget};
use crate::guardrails::{QueryContext, QueryLimits};
use crate::point::{Point, SearchResult};
use crate::velesql::Parser;
use std::cell::Cell;

#[test]
fn joined_grouping_stops_between_batches_before_the_next_group_limit() {
    let query =
        Parser::parse("SELECT bucket, COUNT(*) FROM items GROUP BY bucket WITH (max_groups=255)")
            .expect("grouped query");
    let rows: Vec<_> = (0..512)
        .map(|id| {
            SearchResult::new(
                Point::new(id, vec![], Some(serde_json::json!({"bucket":id}))),
                0.0,
            )
        })
        .collect();
    let ordered: Vec<_> = rows.iter().collect();
    let grouper = || Grouper::new(&query.select, None, true).expect("grouper");
    let mut control = grouper();
    assert!(matches!(
        feed_joined_groups(&ordered, &mut control, &|| Ok(())),
        Err(Error::Config(_))
    ));

    let expired = QueryContext::new(QueryLimits::default().with_timeout_ms(10_000))
        .with_clock_skew_ms(20_000);
    let first_batch = Cell::new(true);
    let mut timed = grouper();
    let result = feed_joined_groups(&ordered, &mut timed, &|| {
        if first_batch.replace(false) {
            Ok(())
        } else {
            expired.check_timeout().map_err(Error::from)
        }
    });
    assert!(matches!(
        result,
        Err(Error::GuardRail {
            kind: GuardRailKind::Timeout(TimeoutBudget::Configured),
            ..
        })
    ));
    assert!((1..255).contains(&timed.finish().len()));
}

#[test]
fn grouped_windows_rank_survivors_before_paging() {
    let (_tmp, col) = crate::test_fixtures::fixtures::setup_collection(2);
    let points = [(1, 9, 10), (2, 3, 10), (3, 3, 10), (4, 12, 0), (5, 6, 25)].map(
        |(id, similarity, price)| {
            let team = if similarity == 6 { 2 } else { 1 };
            Point::new(
                id,
                vec![if similarity == 3 { 0.0 } else { 1.0 }, 1.0],
                Some(serde_json::json!({
                    "similarity": similarity, "price": price, "meta": {"team": team}
                })),
            )
        },
    );
    col.upsert(points).unwrap();
    let query = Parser::parse(
        "SELECT similarity, COUNT(*) AS id, SUM(price) AS score, \
        RANK() OVER (ORDER BY similarity DESC) AS r, \
        RANK() OVER (ORDER BY id ASC) AS by_count, \
        RANK() OVER (PARTITION BY meta.team ORDER BY score DESC) AS in_team \
        FROM docs GROUP BY similarity, meta.team HAVING FIRST(price) > 0 \
        ORDER BY r DESC LIMIT 1",
    )
    .unwrap();
    let rows = col
        .execute_aggregate(&query, &std::collections::HashMap::new())
        .unwrap();
    let row = &rows[0];
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(
        (row["similarity"].as_u64(), row["r"].as_u64()),
        (Some(3), Some(3))
    );
    assert_eq!(
        (row["by_count"].as_u64(), row["in_team"].as_u64()),
        (Some(3), Some(1))
    );

    let filtered = Parser::parse("SELECT similarity, COUNT(*) AS n, RANK() OVER (ORDER BY similarity() DESC) AS r \
        FROM docs WHERE similarity(vector,[1.0,0.0]) >= 0.0 GROUP BY similarity HAVING FIRST(price)>0").unwrap();
    let rows = col
        .execute_aggregate(&filtered, &std::collections::HashMap::new())
        .unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["r"] == 1));

    let global =
        Parser::parse("SELECT COUNT(*) AS n, RANK() OVER (ORDER BY similarity) AS r FROM docs")
            .unwrap();
    let row = col
        .execute_aggregate(&global, &std::collections::HashMap::new())
        .unwrap();
    assert_eq!(row, serde_json::json!({"n":5,"r":1}));
}

#[test]
fn vector_group_windows_use_group_scores_fields_and_representative_ids() {
    let (_tmp, col) = crate::test_fixtures::fixtures::setup_collection(2);
    let points = [
        (9, "a", [1.0, 0.0]),
        (3, "b", [0.0, 1.0]),
        (5, "c", [1.0, 1.0]),
    ]
    .map(|(id, team, v)| {
        Point::new(
            id,
            v.to_vec(),
            Some(serde_json::json!({"meta":{"team":team}})),
        )
    });
    col.upsert(points).unwrap();
    let query = Parser::parse("SELECT meta.team, COUNT(*) AS n, RANK() OVER (ORDER BY similarity() DESC) AS metric_rank, \
            RANK() OVER (ORDER BY meta.team ASC) AS key_rank, RANK() OVER (ORDER BY id ASC) AS id_rank \
            FROM docs WHERE vector NEAR $v GROUP BY meta.team ORDER BY similarity() DESC LIMIT 10").unwrap();
    let params = std::collections::HashMap::from([("v".to_owned(), serde_json::json!([1.0, 0.0]))]);
    let rows = col.execute_query(&query, &params).unwrap();
    assert_eq!(rows.len(), 3);
    for (row, (team, metric_rank, key_rank, id_rank)) in
        rows.iter()
            .zip([("a", 1, 1, 3), ("c", 2, 3, 2), ("b", 3, 2, 1)])
    {
        let p = row.point.payload.as_ref().unwrap();
        assert_eq!(p["meta.team"], team);
        assert_eq!(p["metric_rank"], metric_rank);
        assert_eq!(p["key_rank"], key_rank);
        assert_eq!(p["id_rank"], id_rank);
    }
}

#[test]
fn vector_groups_follow_the_score_produced_by_the_search() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::Database::open(dir.path()).unwrap();
    db.create_collection("docs", 2, crate::DistanceMetric::Euclidean)
        .unwrap();
    let col = db.get_vector_collection("docs").unwrap();
    for (id, team, weight) in [(1, "A", 9_i16), (2, "A", 1), (3, "B", 5)] {
        let content = match weight {
            9 => "banana",
            5 => "banana filler",
            _ => "banana filler filler",
        };
        let payload = serde_json::json!({"team": team, "weight": weight, "content": content});
        let sparse = crate::sparse_index::SparseVector::new(vec![(7, f32::from(weight))]);
        col.upsert([Point::with_sparse(
            id,
            vec![10.0 - f32::from(weight), 0.0],
            Some(payload),
            Some(std::collections::BTreeMap::from([(String::new(), sparse)])),
        )])
        .unwrap();
    }
    let params = std::collections::HashMap::from([("v".to_owned(), serde_json::json!([0, 0]))]);
    for (predicate, relevance) in [
        ("vector SPARSE_NEAR {7: 1.0}", true),
        ("vector NEAR $v AND content MATCH 'banana'", true),
        ("vector NEAR $v AND vector SPARSE_NEAR {7: 1.0}", true),
        ("vector NEAR_FUSED [$v, $v] USING FUSION 'rrf'", true),
        ("vector NEAR_FUSED [$v, $v] USING FUSION 'average'", false),
        ("vector NEAR $v", false),
    ] {
        let sql = format!("SELECT team, FIRST(weight) AS best, RANK() OVER (ORDER BY similarity() DESC) AS r \
            FROM docs WHERE {predicate} GROUP BY team HAVING FIRST(weight) > 4 ORDER BY similarity() DESC");
        let query = Parser::parse(&sql).unwrap();
        let rows = db.execute_query(&query, &params).unwrap();
        // Explicit statement ordering uses the collection metric. The window and FIRST
        // use the primary score produced by this search.
        let expected = if relevance {
            [("B", 5, 2), ("A", 9, 1)]
        } else {
            [("A", 9, 1), ("B", 5, 2)]
        };
        assert_eq!(rows.len(), 2, "{sql}");
        for (row, (team, best, rank)) in rows.iter().zip(expected) {
            let row = row.point.payload.as_ref().unwrap();
            assert_eq!(row["team"], team, "{sql}");
            assert_eq!(row["best"].as_i64(), Some(best), "{sql}");
            assert_eq!(row["r"], rank, "{sql}");
        }
    }
}
