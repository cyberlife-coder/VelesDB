#![cfg(feature = "persistence")]
use std::collections::HashMap;
use serde_json::json;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

#[test]
fn zz_r9_join_strategy() {
    for n in [6u64, 500] {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        for name in ["docs", "other"] {
            db.create_vector_collection(name, 4, DistanceMetric::Cosine).unwrap();
            let c = db.get_vector_collection(name).unwrap();
            c.upsert((1..=n).map(|id| Point::new(id, vec![1.0, id as f32 * 0.01, 0.0, 0.0], Some(json!({"x": id, "cat": if id % 2 == 0 {"a"} else {"b"}}))))).unwrap();
        }
        let p: HashMap<String, serde_json::Value> = HashMap::from([("v".to_string(), json!([1.0, 0.1, 0.0, 0.0]))]);
        for sql in [
            "SELECT * FROM docs JOIN other ON docs.id = other.id WHERE vector NEAR $v AND docs.x > 2 LIMIT 3",
            "SELECT * FROM docs JOIN other ON docs.id = other.id WHERE vector NEAR $v AND x > 2 LIMIT 3",
            "SELECT * FROM docs JOIN other ON docs.id = other.id WHERE vector NEAR $v AND other.x > 2 LIMIT 3",
            "SELECT * FROM docs JOIN other ON docs.id = other.id WHERE vector NEAR $v LIMIT 3",
            "SELECT * FROM docs WHERE vector NEAR $v AND content MATCH 'zebra' LIMIT 3",
        ] {
            let r = db.explain_analyze_query(&Parser::parse(sql).unwrap(), &p);
            let s = r.map(|o| format!("{:?} rows={:?}", o.actual_stats.as_ref().and_then(|s| s.executed_filter_strategy), o.actual_stats.map(|s| s.actual_rows))).unwrap_or_else(|e| format!("ERR {e}"));
            println!("ZZ n={n} {s} :: {sql}");
        }
    }
}
