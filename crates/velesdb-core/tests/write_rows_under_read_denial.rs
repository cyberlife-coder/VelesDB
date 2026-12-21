//! What a write that returns rows tells a caller the read gate denies.
//!
//! `UPDATE`, `INSERT` and `UPSERT` return the rows they wrote, which is a read
//! of them: the read gate (`DatabaseObserver::on_query_request`) is asked
//! before the statement runs (`VELESQL_SPEC`, DML results). Under an observer
//! that allows every write:
//!
//! - an unscoped allow returns the rows written;
//! - a denial, or a scope, runs the statement and returns one row,
//!   `{"affected_count": N}`: never a row it wrote, never an error once it
//!   has written;
//! - an observer that fails refuses the statement before anything is written.
#![cfg(feature = "persistence")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use velesdb_core::velesql::Parser;
use velesdb_core::{
    AccessDecision, AccessScope, Database, DatabaseObserver, DistanceMetric, Error, Point,
    QueryAccessContext, SearchResult,
};

#[derive(Clone, Copy)]
enum Policy {
    Allow,
    Deny,
    Scope,
    Fail,
}

/// Answers every read by the policy it holds; allows every write.
struct Reads(Mutex<Policy>);

impl DatabaseObserver for Reads {
    fn on_query_request(&self, _ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        let policy = *self.0.lock().expect("test: policy");
        match policy {
            Policy::Allow => Ok(AccessDecision::Allow),
            Policy::Deny => Ok(AccessDecision::Deny(Error::Query("reads denied".into()))),
            Policy::Scope => {
                #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
                let mut scope = AccessScope::default();
                scope.filter = Parser::parse("SELECT * FROM c WHERE x > 100")
                    .expect("test: scope")
                    .select
                    .where_clause;
                Ok(AccessDecision::AllowWithScope(scope))
            }
            Policy::Fail => Err(Error::Query("policy store down".into())),
        }
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    db: Database,
    reads: Arc<Reads>,
}

/// `docs`: points 1..6, `x = id`, `y = 0`.
fn fixture(policy: Policy) -> Fixture {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let reads = Arc::new(Reads(Mutex::new(Policy::Allow)));
    let db = Database::open_with_observer(dir.path(), reads.clone()).expect("test: open");
    db.create_vector_collection("docs", 4, DistanceMetric::Cosine)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    docs.upsert((1..=6_u64).map(|id| {
        Point::new(
            id,
            vec![1.0, 0.0, 0.0, 0.0],
            Some(json!({ "x": id, "y": 0 })),
        )
    }))
    .expect("test: upsert");
    *reads.0.lock().expect("test: policy") = policy;
    Fixture {
        _dir: dir,
        db,
        reads,
    }
}

impl Fixture {
    fn run(&self, sql: &str) -> velesdb_core::Result<Vec<SearchResult>> {
        let params = HashMap::from([("v".to_string(), json!([1.0, 0.0, 0.0, 0.0]))]);
        let query = Parser::parse(sql).expect("test: parse");
        self.db.execute_query(&query, &params)
    }

    /// What `docs` stores at `id`, read under an allow.
    fn stored(&self, id: u64) -> Option<Value> {
        *self.reads.0.lock().expect("test: policy") = Policy::Allow;
        let rows = self
            .run(&format!("SELECT * FROM docs WHERE id = {id} LIMIT 1"))
            .expect("test: read back");
        rows.first().and_then(|row| row.point.payload.clone())
    }
}

fn affected(rows: &[SearchResult]) -> Vec<Value> {
    rows.iter()
        .map(|row| row.point.payload.clone().unwrap_or_default())
        .collect()
}

#[test]
fn under_denial_an_update_returns_its_count_and_writes() {
    let fx = fixture(Policy::Deny);
    assert!(
        fx.run("SELECT * FROM docs LIMIT 1").is_err(),
        "reads are denied"
    );
    let rows = fx
        .run("UPDATE docs SET y = 1 WHERE x > 2")
        .expect("test: update");
    assert_eq!(affected(&rows), [json!({ "affected_count": 4 })]);
    let none = fx
        .run("UPDATE docs SET y = 2 WHERE x > 100")
        .expect("test: update");
    assert_eq!(affected(&none), [json!({ "affected_count": 0 })]);
    assert_eq!(fx.stored(3).expect("test: row 3")["y"], json!(1));
    assert_eq!(fx.stored(2).expect("test: row 2")["y"], json!(0));
}

#[test]
fn under_denial_an_insert_and_an_upsert_return_their_count_and_write() {
    let fx = fixture(Policy::Deny);
    let insert = "INSERT INTO docs (id, vector, x) VALUES (20, $v, 20)";
    let rows = fx.run(insert).expect("test: insert");
    assert_eq!(affected(&rows), [json!({ "affected_count": 1 })]);
    let upsert = "UPSERT INTO docs (id, vector, x) VALUES (20, $v, 21)";
    let rows = fx.run(upsert).expect("test: upsert");
    assert_eq!(affected(&rows), [json!({ "affected_count": 1 })]);
    assert_eq!(fx.stored(20).expect("test: row 20")["x"], json!(21));
}

#[test]
fn under_a_scope_a_write_returns_its_count() {
    let fx = fixture(Policy::Scope);
    let rows = fx
        .run("UPDATE docs SET y = 1 WHERE x < 3")
        .expect("test: update");
    assert_eq!(affected(&rows), [json!({ "affected_count": 2 })]);
    assert_eq!(fx.stored(1).expect("test: row 1")["y"], json!(1));
}

#[test]
fn under_an_allow_a_write_returns_its_rows() {
    let fx = fixture(Policy::Allow);
    let rows = fx
        .run("UPDATE docs SET y = 1 WHERE x < 3")
        .expect("test: update");
    let ids: Vec<u64> = rows.iter().map(|row| row.point.id).collect();
    assert_eq!(ids, [1, 2]);
    assert_eq!(affected(&rows)[0]["y"], json!(1));
}

#[test]
fn an_observer_that_fails_refuses_the_write_before_it_runs() {
    let fx = fixture(Policy::Fail);
    assert!(fx.run("UPDATE docs SET y = 1 WHERE x > 2").is_err());
    assert!(fx
        .run("INSERT INTO docs (id, vector, x) VALUES (20, $v, 20)")
        .is_err());
    assert_eq!(fx.stored(3).expect("test: row 3")["y"], json!(0));
    assert_eq!(fx.stored(20), None);
}
