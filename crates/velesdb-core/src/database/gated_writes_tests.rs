//! A typed write asks the observer first, and answers as the statement does.

use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::json;

use crate::collection::write_hooks::pause_before_text_wal;
use crate::database::unread_row_tests::{fill, run, Damaged, KINDS};
use crate::observer::{
    AccessDecision, AccessScope, DatabaseObserver, QueryAccessContext, WriteOperation,
};
use crate::velesql::Parser;
use crate::{Database, Error, Point, Result, EXPIRES_AT_KEY};

/// Refuses every mutation once told to, and keeps what it was asked.
#[derive(Default)]
struct Policy {
    refuses: Mutex<bool>,
    asked: Mutex<Vec<(String, String)>>,
}

impl Policy {
    fn hear(&self, operation: &str, collection: &str) -> Result<()> {
        let asked = (operation.to_owned(), collection.to_owned());
        self.asked.lock().push(asked);
        if *self.refuses.lock() {
            return Err(Error::AccessDenied("read-only".to_owned()));
        }
        Ok(())
    }
}

impl DatabaseObserver for Policy {
    fn on_dml_mutation_request(&self, operation: &str, collection: &str) -> Result<()> {
        self.hear(operation, collection)
    }

    fn on_ddl_request(&self, operation: &str, collection: &str) -> Result<()> {
        self.hear(&format!("ddl {operation}"), collection)
    }
}

fn database(dir: &std::path::Path) -> Arc<Database> {
    let db = Arc::new(Database::open(dir).expect("test: database"));
    fill(&db, |id| json!({ "n": id }));
    db
}

fn stored(db: &Database, name: &str, id: u64) -> Option<serde_json::Value> {
    let collection = db.resolve_collection(name).expect("test: registered");
    let row = collection.get(&[id]).expect("test: read").pop().flatten();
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

/// Every operation, with what the observer hears of it and a statement that
/// is one. The first word of a DDL operation is its hook.
const OPERATIONS: &[(WriteOperation, &str, &str)] = &[
    (
        WriteOperation::INSERT,
        "INSERT",
        "INSERT INTO docs (id, n) VALUES (1, 2)",
    ),
    (
        WriteOperation::UPSERT,
        "UPSERT",
        "UPSERT INTO docs (id, n) VALUES (1, 2)",
    ),
    (
        WriteOperation::UPDATE,
        "UPDATE",
        "UPDATE docs SET n = 2 WHERE id = 1",
    ),
    (
        WriteOperation::DELETE,
        "DELETE",
        "DELETE FROM docs WHERE id = 1",
    ),
    (
        WriteOperation::INSERT_EDGE,
        "INSERT_EDGE",
        "INSERT EDGE INTO docs (source = 1, target = 2, label = 'L')",
    ),
    (
        WriteOperation::DELETE_EDGE,
        "DELETE_EDGE",
        "DELETE EDGE 7 FROM docs",
    ),
    (
        WriteOperation::INSERT_NODE,
        "INSERT_NODE",
        "INSERT NODE INTO docs (id = 1, n = 2)",
    ),
    (
        WriteOperation::CREATE,
        "ddl CREATE",
        "CREATE COLLECTION docs (dimension = 2, metric = 'cosine')",
    ),
    (WriteOperation::DROP, "ddl DROP", "DROP COLLECTION docs"),
    (
        WriteOperation::CREATE_INDEX,
        "ddl CREATE_INDEX",
        "CREATE INDEX ON docs (n)",
    ),
    (
        WriteOperation::DROP_INDEX,
        "ddl DROP_INDEX",
        "DROP INDEX ON docs (n)",
    ),
    (WriteOperation::ANALYZE, "ddl ANALYZE", "ANALYZE docs"),
    (
        WriteOperation::TRUNCATE,
        "ddl TRUNCATE",
        "TRUNCATE COLLECTION docs",
    ),
    (
        WriteOperation::ALTER,
        "ddl ALTER",
        "ALTER COLLECTION docs SET (auto_reindex = true)",
    ),
];

/// A write that is no statement is asked about in the words of the statement,
/// through the same hook. The names are pinned: policies compare them.
#[test]
fn a_write_is_asked_about_as_its_statement_is() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let policy = Arc::new(Policy::default());
    let observer = Arc::clone(&policy) as Arc<dyn DatabaseObserver>;
    let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
    *policy.refuses.lock() = true;
    for &(operation, heard, statement) in OPERATIONS {
        assert_eq!(operation.name(), heard.trim_start_matches("ddl "));
        let expected = [(heard.to_owned(), "docs".to_owned())];
        let direct = db.authorize_write(operation, "docs");
        assert!(
            matches!(direct, Err(Error::AccessDenied(_))),
            "{heard}: {direct:?}"
        );
        assert_eq!(std::mem::take(&mut *policy.asked.lock()), expected);
        let stated = run(&db, statement);
        assert!(
            matches!(stated, Err(Error::AccessDenied(_))),
            "{statement}: {stated:?}"
        );
        assert_eq!(
            std::mem::take(&mut *policy.asked.lock()),
            expected,
            "{statement}"
        );
    }
    *policy.refuses.lock() = false;
    db.authorize_write(WriteOperation::DROP, "docs")
        .expect("test: allowed");
}

#[test]
fn a_delete_is_asked_of_the_observer_before_anything_is_looked_at() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let policy = Arc::new(Policy::default());
    let observer = Arc::clone(&policy) as Arc<dyn DatabaseObserver>;
    let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
    fill(&db, |id| json!({ "n": id }));
    policy.asked.lock().clear();
    *policy.refuses.lock() = true;
    for name in ["docs", "absent"] {
        let refused = db.delete_points(name, &[1]);
        assert!(
            matches!(refused, Err(Error::AccessDenied(_))),
            "{name}: {refused:?}"
        );
        let asked = std::mem::take(&mut *policy.asked.lock());
        assert_eq!(asked, [("DELETE".to_owned(), name.to_owned())]);
    }
    assert_eq!(stored(&db, "docs", 1), Some(json!({ "n": 1 })));
    *policy.refuses.lock() = false;
    assert_eq!(db.delete_points("docs", &[1]).expect("test: allowed"), 1);
    let absent = db.delete_points("absent", &[1]);
    assert!(
        matches!(absent, Err(Error::CollectionNotFound(_))),
        "{absent:?}"
    );
}

/// Under a scope the rows of another are not there: they stay, uncounted.
#[test]
fn a_delete_keeps_to_the_scope_of_its_caller() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = Database::open_with_observer(dir.path(), Arc::new(OfAlice)).expect("test: open");
        let owner = |id| if id == 1 { "alice" } else { "bob" };
        fill(&db, |id| json!({ "owner": owner(id) }));
        let removed = db
            .delete_points(name, &[2, 1, 99, 1])
            .expect("test: deleted");
        assert_eq!(removed, 1, "{name}");
        assert_eq!(stored(&db, name, 1), None, "{name}");
        let others = Some(json!({ "owner": "bob" }));
        assert_eq!(stored(&db, name, 2), others, "{name}");
    }
}

/// A row whose payload cannot be read is not shown to be in a scope, so it is
/// not there within one. Without a scope its id is enough to remove it.
#[test]
fn a_delete_of_an_unreadable_row_needs_no_scope() {
    for name in KINDS {
        for scoped in [true, false] {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let db = if scoped {
                Database::open_with_observer(dir.path(), Arc::new(OfAlice))
            } else {
                Database::open(dir.path())
            };
            let db = db.expect("test: open");
            fill(
                &db,
                |id| json!({ "owner": "alice", "tag": format!("old{id}") }),
            );
            let damaged = Damaged::row(dir.path(), name, 1);
            let counted = db.delete_points(name, &[1]).expect("test: answered");
            assert_eq!(counted, usize::from(!scoped), "{name} scoped: {scoped}");
            damaged.repair();
            let stays = stored(&db, name, 1).is_some();
            assert_eq!(stays, scoped, "{name} scoped: {scoped}");
        }
    }
}

/// Without an observer the count and what goes are those of `delete_counted`.
#[test]
fn an_unscoped_delete_counts_each_row_once() {
    for name in KINDS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = database(dir.path());
        assert_eq!(db.delete_points(name, &[]).expect("test: none"), 0);
        let removed = db.delete_points(name, &[1, 99, 1]).expect("test: deleted");
        assert_eq!(removed, 1, "{name}");
        assert_eq!(stored(&db, name, 1), None, "{name}");
        assert_eq!(stored(&db, name, 2), Some(json!({ "n": 2 })), "{name}");
    }
}

/// A quantizer changes how a collection stores its vectors.
#[test]
fn training_a_quantizer_is_asked_about_as_an_alter() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let policy = Arc::new(Policy::default());
    let observer = Arc::clone(&policy) as Arc<dyn DatabaseObserver>;
    let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
    *policy.refuses.lock() = true;
    let refused = run(&db, "TRAIN QUANTIZER ON absent WITH (m = 1, k = 2)");
    assert!(
        matches!(refused, Err(Error::AccessDenied(_))),
        "{refused:?}"
    );
    let asked = std::mem::take(&mut *policy.asked.lock());
    assert_eq!(asked, [("ddl ALTER".to_owned(), "absent".to_owned())]);
}

/// A grant serves the collection of the name it was asked for, in the database
/// that gave it.
#[test]
fn a_delete_grant_serves_no_other_database() {
    let (dir, elsewhere) = (tempfile::tempdir(), tempfile::tempdir());
    let dir = dir.expect("test: tempdir");
    let elsewhere = elsewhere.expect("test: tempdir");
    let (db, foreign) = (database(dir.path()), database(elsewhere.path()));
    let granted = foreign.admit_delete("docs").expect("test: granted");
    let refused = granted.delete_in(&db, &[1]);
    assert!(
        matches!(refused, Err(Error::AccessDenied(_))),
        "{refused:?}"
    );
    assert!(stored(&db, "docs", 1).is_some());
    let granted = db.admit_delete("docs").expect("test: granted");
    assert_eq!(granted.delete_in(&db, &[1]).expect("test: deleted"), 1);
}

/// A collection may be kept on another disk behind a link, or have been moved
/// by hand, which leaves the old name in its configuration.
#[cfg(unix)]
#[test]
fn points_are_deleted_from_a_collection_kept_elsewhere() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let disk = tempfile::tempdir().expect("test: tempdir");
    drop(database(dir.path()));
    let kept = disk.path().join("big");
    std::fs::rename(dir.path().join("docs"), &kept).expect("test: moved");
    std::os::unix::fs::symlink(&kept, dir.path().join("linked")).expect("test: linked");
    for observer in [None, Some(Arc::new(Policy::default()))] {
        let id = if observer.is_some() { 1 } else { 2 };
        let db = match observer {
            Some(policy) => Database::open_with_observer(dir.path(), policy),
            None => Database::open(dir.path()),
        };
        let db = db.expect("test: reopen");
        assert_eq!(db.delete_points("linked", &[id]).expect("test: deleted"), 1);
        assert_eq!(stored(&db, "linked", id), None);
    }
}

/// Shows rows by a scope a filter of rows cannot express, or cannot answer.
struct Unsure {
    fails: bool,
}

impl DatabaseObserver for Unsure {
    fn on_query_request(&self, _ctx: &QueryAccessContext) -> Result<AccessDecision> {
        if self.fails {
            return Err(Error::Internal("policy down".to_owned()));
        }
        let scope = Parser::parse("SELECT * FROM docs WHERE owner MATCH 'alice'");
        #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
        let scope = {
            let mut shown = AccessScope::default();
            shown.filter = scope.expect("test: parse").select.where_clause;
            shown
        };
        Ok(AccessDecision::AllowWithScope(scope))
    }
}

/// What a write counts is told or withheld: no scope refuses the write.
#[test]
fn a_scope_no_row_filter_expresses_withholds_a_count() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(database(dir.path()));
    let observer = Arc::new(Unsure { fails: false });
    let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
    assert!(!db.reads_every_row("docs").expect("test: told"));
    for statement in [
        "TRAIN QUANTIZER ON docs WITH (m = 1, k = 2)",
        "TRUNCATE COLLECTION docs",
    ] {
        run(&db, statement).unwrap_or_else(|e| panic!("{statement}: {e}"));
    }
    let refused = db.delete_points("docs", &[1]);
    assert!(matches!(refused, Err(Error::Config(_))), "{refused:?}");
}

/// The policy is asked everything before a training changes anything.
#[test]
fn a_policy_that_fails_leaves_the_quantizer_as_it_was() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(database(dir.path()));
    let observer = Arc::new(Unsure { fails: true });
    let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
    let failed = run(&db, "TRAIN QUANTIZER ON docs WITH (m = 1, k = 2)");
    assert!(matches!(failed, Err(Error::Internal(_))), "{failed:?}");
    let docs = db.resolve_collection("docs").expect("test: docs");
    assert!(docs.pq_quantizer_read().is_none());
}

/// The error of a training reaches who may not count the rows.
#[test]
fn a_refused_training_does_not_say_how_many_rows_there_are() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    for kind in ["pq", "opq"] {
        let sql = format!("TRAIN QUANTIZER ON docs WITH (m = 1, k = 200, type = '{kind}')");
        let refused = run(&db, &sql).expect_err("test: refused").to_string();
        assert!(refused.contains("(200) exceeds"), "{refused}");
        assert!(!refused.contains('3'), "{refused}");
    }
}

/// How many rows a collection holds is a read of it: a training tells it to
/// who may read them all.
#[test]
fn a_training_counts_rows_for_who_may_read_them() {
    for scoped in [true, false] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = if scoped {
            Database::open_with_observer(dir.path(), Arc::new(OfAlice))
        } else {
            Database::open(dir.path())
        };
        let db = db.expect("test: open");
        fill(&db, |_| json!({ "owner": "alice" }));
        assert_eq!(db.reads_every_row("docs").expect("test: told"), !scoped);
        let trained = run(&db, "TRAIN QUANTIZER ON docs WITH (m = 1, k = 2)");
        let trained = trained.expect("test: trained");
        let answer = trained[0].point.payload.as_ref().expect("test: an answer");
        assert_eq!(answer["status"], "trained");
        assert_eq!(answer.get("training_vectors").is_some(), !scoped);
    }
}
