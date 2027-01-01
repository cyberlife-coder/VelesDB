//! A typed write asks the observer first, and answers as the statement does.

use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::json;

use crate::collection::write_hooks::pause_before_text_wal;
use crate::database::unread_row_tests::{fill, run, KINDS};
use crate::observer::{AccessDecision, AccessScope, DatabaseObserver, QueryAccessContext};
use crate::velesql::Parser;
use crate::{Database, Error, Point, Result, EXPIRES_AT_KEY};

/// Refuses every mutation once told to, and keeps what it was asked.
#[derive(Default)]
struct Policy {
    refuses: Mutex<bool>,
    asked: Mutex<Vec<(String, String)>>,
}

impl DatabaseObserver for Policy {
    fn on_dml_mutation_request(&self, operation: &str, collection: &str) -> Result<()> {
        let asked = (operation.to_owned(), collection.to_owned());
        self.asked.lock().push(asked);
        if *self.refuses.lock() {
            return Err(Error::AccessDenied("read-only".to_owned()));
        }
        Ok(())
    }
}

fn database(dir: &std::path::Path) -> Arc<Database> {
    let db = Arc::new(Database::open(dir).expect("test: database"));
    fill(&db, |id| json!({ "n": id }));
    db
}

fn stored(db: &Database, name: &str, id: u64) -> Option<serde_json::Value> {
    let collection = db.resolve_collection(name).expect("test: registered");
    let row = collection.get(&[id]).pop().flatten();
    row.and_then(|row| row.payload)
}

#[test]
fn a_ttl_is_asked_of_the_observer_before_anything_is_looked_at() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let policy = Arc::new(Policy::default());
    let observer = Arc::clone(&policy) as Arc<dyn DatabaseObserver>;
    let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
    fill(&db, |id| json!({ "n": id }));
    *policy.refuses.lock() = true;
    for (name, id) in [("docs", 1), ("docs", 99), ("absent", 1)] {
        let refused = db.set_point_ttl(name, id, 60);
        assert!(
            matches!(refused, Err(Error::AccessDenied(_))),
            "{name} {id}: {refused:?}"
        );
        let asked = policy.asked.lock().pop();
        assert_eq!(asked, Some(("UPDATE".to_owned(), name.to_owned())));
    }
    assert_eq!(stored(&db, "docs", 1), Some(json!({ "n": 1 })));
    *policy.refuses.lock() = false;
    db.set_point_ttl("docs", 1, 60).expect("test: allowed");
}

#[test]
fn a_ttl_expires_its_point_and_no_other() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        db.set_point_ttl(name, 1, 3_600).expect("test: an hour");
        let fields = stored(&db, name, 1).expect("test: still live");
        assert!(fields[EXPIRES_AT_KEY].is_u64(), "{name}: {fields}");
        assert_eq!(fields["n"], 1, "{name}");
        db.set_point_ttl(name, 1, 0).expect("test: at once");
        assert_eq!(stored(&db, name, 1), None, "{name}");
        let gone = db.set_point_ttl(name, 1, 3_600);
        assert!(
            matches!(gone, Err(Error::PointNotFound(1))),
            "{name}: {gone:?}"
        );
        assert_eq!(stored(&db, name, 2), Some(json!({ "n": 2 })), "{name}");
    }
}

#[test]
fn a_ttl_keeps_what_another_wrote_meanwhile() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        let crossing = pause_before_text_wal({
            let db = Arc::clone(&db);
            move || {
                let sql = format!("UPDATE {name} SET b = 2 WHERE id = 1");
                let other = std::thread::spawn(move || run(&db, &sql).map(drop));
                other.join().expect("test: joined").expect("test: written");
            }
        });
        db.set_point_ttl(name, 1, 3_600).expect("test: ttl");
        drop(crossing);
        let fields = stored(&db, name, 1).expect("test: row 1");
        assert_eq!(
            (&fields["n"], &fields["b"]),
            (&json!(1), &json!(2)),
            "{name}"
        );
        assert!(fields[EXPIRES_AT_KEY].is_u64(), "{name}: {fields}");
    }
}

#[test]
fn a_ttl_is_refused_where_no_field_can_hold_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let docs = db.resolve_collection("docs").expect("test: docs");
    docs.upsert([Point::new(1, vec![1.0, 0.0], Some(json!("text")))])
        .expect("test: a payload that is no object");
    let refused = db.set_point_ttl("docs", 1, 60);
    assert!(
        matches!(refused, Err(Error::SchemaValidation(_))),
        "{refused:?}"
    );
    assert_eq!(stored(&db, "docs", 1), Some(json!("text")));
}

/// Shows its caller the rows of `alice` alone.
struct OfAlice;

impl DatabaseObserver for OfAlice {
    fn on_query_request(&self, asked: &QueryAccessContext<'_>) -> Result<AccessDecision> {
        let table = asked.collection;
        let sql = format!("SELECT * FROM {table} WHERE {table}.owner = 'alice'");
        let parsed = Parser::parse(&sql).expect("test: parses");
        let scope = AccessScope {
            filter: parsed.select.where_clause,
            ..AccessScope::default()
        };
        Ok(AccessDecision::AllowWithScope(scope))
    }
}

/// A row outside the caller's scope is not there for a TTL, as for an `UPDATE`: it keeps
/// its payload, and the answer is that of an id no row has.
#[test]
fn a_ttl_leaves_a_row_outside_the_scope_of_its_caller() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = Database::open_with_observer(dir.path(), Arc::new(OfAlice)).expect("test: open");
        let owner = |id| if id == 1 { "alice" } else { "bob" };
        fill(&db, |id| json!({ "owner": owner(id) }));
        for id in [2, 99] {
            let hidden = db.set_point_ttl(name, id, 0);
            let absent = matches!(hidden, Err(Error::PointNotFound(at)) if at == id);
            assert!(absent, "{name} {id}: {hidden:?}");
        }
        assert_eq!(
            stored(&db, name, 2),
            Some(json!({ "owner": "bob" })),
            "{name}"
        );
        db.set_point_ttl(name, 1, 0).expect("test: her own");
        assert_eq!(stored(&db, name, 1), None, "{name}");
    }
}
