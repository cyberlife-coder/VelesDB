#![cfg(feature = "persistence")]
//! Vector GROUP BY consumes the rows produced by the JOIN.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::{velesql::Parser, Database, DistanceMetric, Point, SearchResult};

fn fixture() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: temporary directory");
    let db = Database::open(dir.path()).expect("test: open database");
    db.create_collection("docs", 2, DistanceMetric::Euclidean)
        .unwrap();
    db.create_collection("sides", 2, DistanceMetric::Euclidean)
        .unwrap();
    let docs = db.get_vector_collection("docs").unwrap();
    let sides = db.get_vector_collection("sides").unwrap();
    docs.upsert([
        Point::new(
            1,
            vec![9.0, 0.0],
            Some(json!({"team":"A","code":"missing"})),
        ),
        Point::new(2, vec![8.0, 0.0], Some(json!({"team":"A","code":"x"}))),
        Point::new(3, vec![6.0, 0.0], Some(json!({"team":"B","code":"y"}))),
        Point::new(4, vec![5.0, 0.0], Some(json!({"team":"A","code":"y"}))),
    ])
    .unwrap();
    sides
        .upsert([
            Point::new(2, vec![0.0; 2], Some(json!({"code":"x","zone":"north"}))),
            Point::new(3, vec![0.0; 2], Some(json!({"code":"x","zone":"west"}))),
            Point::new(4, vec![0.0; 2], Some(json!({"code":"y","zone":"north"}))),
            Point::new(
                5,
                vec![0.0; 2],
                Some(json!({"code":"orphan","zone":"east"})),
            ),
        ])
        .unwrap();
    sides.create_index("code").unwrap();
    (dir, db)
}

fn execute(db: &Database, columns: &str, join: &str, group: &str) -> Vec<SearchResult> {
    let sql = format!("SELECT {columns} FROM docs d JOIN sides t ON {join} WHERE vector NEAR [9.0, 0.0] GROUP BY {group}");
    let query = Parser::parse(&sql).unwrap();
    db.execute_query(&query, &HashMap::new()).unwrap()
}

#[test]
fn a_group_survives_when_its_closest_base_row_has_no_partner() {
    let (_dir, db) = fixture();
    let rows = execute(
        &db,
        "team, COUNT(*) AS n, FIRST(id) AS winner",
        "d.id = t.id",
        "team",
    );
    let values: Vec<_> = rows
        .iter()
        .map(|r| r.point.payload.as_ref().unwrap())
        .collect();
    assert_eq!(
        values,
        [
            &json!({"team":"A","n":2,"winner":2}),
            &json!({"team":"B","n":1,"winner":3})
        ]
    );
}

#[test]
fn one_to_many_matches_contribute_separately_and_first_uses_the_best_joined_hit() {
    let (_dir, db) = fixture();
    let rows = execute(
        &db,
        "team, COUNT(*) AS n, FIRST(id) AS winner, FIRST(score) AS distance",
        "d.code = t.code",
        "team",
    );
    let groups: Vec<_> = rows
        .iter()
        .map(|r| (r.point.id, r.score, r.point.payload.as_ref().unwrap()))
        .collect();
    assert_eq!(
        groups,
        [
            (2, 1.0, &json!({"team":"A","n":3,"winner":2,"distance":1.0})),
            (3, 3.0, &json!({"team":"B","n":1,"winner":3,"distance":3.0})),
        ]
    );
}

#[test]
fn having_and_output_windows_apply_to_the_right_hand_groups() {
    let (_dir, db) = fixture();
    let select = "t.zone, COUNT(*) AS n, FIRST(id) AS winner";
    let join = "d.code = t.code";
    let run = |tail| {
        execute(&db, select, join, tail)
            .into_iter()
            .map(|r| r.point.payload.unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run("t.zone HAVING COUNT(*) > 1"),
        [json!({"t.zone":"north","n":3,"winner":2})]
    );
    assert_eq!(
        run("t.zone ORDER BY COUNT(*) DESC LIMIT 1 OFFSET 1"),
        [json!({"t.zone":"west","n":1,"winner":2})]
    );
}

#[test]
fn a_compound_operand_groups_its_join_matches_before_the_union() {
    let (_dir, db) = fixture();
    let query = Parser::parse(
        "SELECT team, COUNT(*) AS n FROM docs WHERE vector NEAR [9.0, 0.0] GROUP BY team \
         UNION ALL SELECT team, COUNT(*) AS n FROM docs d JOIN sides t ON d.id = t.id \
         WHERE vector NEAR [9.0, 0.0] GROUP BY team",
    )
    .unwrap();
    let rows = db.execute_query(&query, &HashMap::new()).unwrap();
    let mut groups: Vec<_> = rows
        .iter()
        .map(|r| {
            let row = r.point.payload.as_ref().unwrap();
            (row["team"].as_str().unwrap(), row["n"].as_u64().unwrap())
        })
        .collect();
    groups.sort_unstable();
    assert_eq!(groups, [("A", 2), ("A", 3), ("B", 1), ("B", 1)]);
}

/// Each group of a ranked search over a RIGHT or FULL JOIN is the group of
/// the rows the same statement joins without the GROUP BY: a hit's row each,
/// since a search holds for no row without a base point.
#[test]
fn right_and_full_joins_group_the_rows_they_join() {
    let (_dir, db) = fixture();
    let params = HashMap::from([
        ("v".to_string(), json!([9.0, 0.0])),
        ("w".to_string(), json!([5.0, 0.0])),
    ]);
    let run = |sql: &str| {
        let query = Parser::parse(sql).unwrap();
        db.explain_query_with_params(&query, &params).unwrap();
        db.execute_query(&query, &params).unwrap()
    };
    for search in ["vector NEAR $v", "vector NEAR_FUSED [$v, $w]"] {
        for join in ["RIGHT", "FULL"] {
            for key in ["d.id = t.id", "d.code = t.code"] {
                let from = format!("FROM docs d {join} JOIN sides t ON {key} WHERE {search}");
                let mut groups: BTreeMap<String, (u64, f64)> = BTreeMap::new();
                let mut hits = BTreeSet::new();
                for row in run(&format!("SELECT * {from} LIMIT 1000")) {
                    let payload = row.point.payload.as_ref().unwrap();
                    assert!(payload["d"]["id"].is_u64(), "{from}: {payload}");
                    hits.insert(row.point.id);
                    let group = groups.entry(payload["d"]["team"].to_string()).or_default();
                    group.0 += 1;
                    group.1 += f64::from(row.score);
                }
                // Points 1 to 4; 1 matches no side, on either key.
                let first = if join == "FULL" { 1 } else { 2 };
                assert_eq!(hits, (first..=4).collect(), "{from}");
                let sql =
                    format!("SELECT team, COUNT(*) AS n, SUM(score) AS total {from} GROUP BY team");
                let sql = sql.replace("team", "d.team");
                let got: BTreeMap<String, (u64, f64)> = run(&sql)
                    .iter()
                    .map(|r| {
                        let row = r.point.payload.as_ref().unwrap();
                        let total = row["total"].as_f64().unwrap();
                        (
                            row["d.team"].to_string(),
                            (row["n"].as_u64().unwrap(), total),
                        )
                    })
                    .collect();
                assert_eq!(got.len(), groups.len(), "{sql}");
                for (team, (n, total)) in groups {
                    assert_eq!(got[&team].0, n, "{sql}: {team}");
                    assert!((got[&team].1 - total).abs() < 1e-4, "{sql}: {team}");
                }
            }
        }
    }
}

#[test]
fn left_join_keeps_unmatched_base_scores_and_relational_outer_groups_still_execute() {
    let (_dir, db) = fixture();
    let left = Parser::parse(
        "SELECT team, COUNT(*) AS n, FIRST(score) AS distance FROM docs d \
         LEFT JOIN sides t ON d.id = t.id WHERE vector NEAR [9.0, 0.0] GROUP BY team",
    )
    .unwrap();
    let rows = db.execute_query(&left, &HashMap::new()).unwrap();
    let groups: Vec<_> = rows.into_iter().map(|r| r.point.payload.unwrap()).collect();
    assert_eq!(
        groups,
        [
            json!({"team":"A","n":3,"distance":0.0}),
            json!({"team":"B","n":1,"distance":3.0})
        ]
    );

    for (join, a_count) in [("RIGHT", 2), ("FULL", 3)] {
        let sql = format!(
            "SELECT team, COUNT(*) AS n FROM docs d {join} JOIN sides t ON d.id = t.id \
             GROUP BY team ORDER BY team"
        );
        let query = Parser::parse(&sql).unwrap();
        let groups = db.execute_aggregate(&query, &HashMap::new()).unwrap();
        assert_eq!(
            groups,
            json!([{"team":"A","n":a_count},{"team":"B","n":1},{"team":null,"n":1}])
        );
    }
}
