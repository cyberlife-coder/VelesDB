//! An observer is foreign code: from any of its callbacks it may use the
//! database it observes, the collection it hears of included, as any other
//! caller — delete it, create another, read, write, flush. Nothing the
//! database holds while it calls one can be waited for.

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::json;

use super::open_hooks::{run_once_at, At};
use super::Database;
use crate::collection::graph::GraphSchema;
use crate::observer::{AccessDecision, DatabaseObserver, QueryAccessContext};
use crate::{CollectionType, DistanceMetric, Error, Point, Result};

/// Far longer than any of these runs takes, and than a loaded machine needs.
const STUCK: Duration = Duration::from_secs(60);
/// Long enough for a thread to reach the wait it is going to.
const SETTLE: Duration = Duration::from_millis(200);

type Act = Box<dyn FnOnce(&Database) + Send>;

/// Runs what it was given at the callback it was given it for, once.
#[derive(Default)]
struct Acting {
    db: Mutex<Weak<Database>>,
    act: Mutex<Option<(&'static str, Act)>>,
}

impl Acting {
    fn called(&self, callback: &str) {
        let act = {
            let mut act = self.act.lock();
            match act.as_ref() {
                Some((at, _)) if *at == callback => act.take(),
                _ => None,
            }
        };
        let db = self.db.lock().upgrade();
        if let (Some((_, act)), Some(db)) = (act, db) {
            act(&db);
        }
    }
}

impl DatabaseObserver for Acting {
    fn on_collection_created(&self, _: &str, _: &CollectionType) {
        self.called("created");
    }
    fn on_collection_deleted(&self, _: &str) {
        self.called("deleted");
    }
    fn on_upsert(&self, _: &str, _: usize) {
        self.called("upsert");
    }
    fn on_delete(&self, _: &str, _: usize) {
        self.called("delete");
    }
    fn on_query(&self, _: &str, _: u64) {
        self.called("query");
    }
    fn on_ddl_request(&self, _: &str, _: &str) -> Result<()> {
        self.called("ddl");
        Ok(())
    }
    fn on_dml_mutation_request(&self, _: &str, _: &str) -> Result<()> {
        self.called("dml");
        Ok(())
    }
    fn on_query_request(&self, _: &QueryAccessContext) -> Result<AccessDecision> {
        self.called("query request");
        Ok(AccessDecision::Allow)
    }
}

/// A database whose observer acts, with a vector collection `v`, a graph
/// `g` and a metadata collection `m`, each holding row 1.
fn observed(dir: &std::path::Path) -> (Arc<Database>, Arc<Acting>) {
    let acting = Arc::new(Acting::default());
    let observer = Arc::clone(&acting) as Arc<dyn DatabaseObserver>;
    let db = Database::open_with_observer(dir, observer).expect("test: open");
    let db = Arc::new(db);
    db.create_collection("v", 2, DistanceMetric::Euclidean)
        .expect("test: v");
    db.create_graph_collection("g", GraphSchema::schemaless())
        .expect("test: g");
    db.create_metadata_collection("m").expect("test: m");
    let rows = [("v", vec![1.0, 0.0]), ("g", vec![]), ("m", vec![])];
    for (name, vector) in rows {
        write(&db, name, vector).expect("test: row 1");
    }
    *acting.db.lock() = Arc::downgrade(&db);
    (db, acting)
}

fn write(db: &Database, name: &str, vector: Vec<f32>) -> Result<()> {
    let row = Point::new(1, vector, Some(json!({"text": "alpha"})));
    match db.get_any_collection(name) {
        Some(coll) => coll.upsert(vec![row]),
        None => Err(Error::CollectionNotFound(name.to_owned())),
    }
}

fn run(db: &Database, sql: &str) -> Result<()> {
    let query = crate::velesql::Parser::parse(sql).expect("test: a statement");
    db.execute_query(&query, &std::collections::HashMap::new())
        .map(drop)
}

/// Runs `work` on a thread of its own; its end is what is received.
fn started(work: impl FnOnce() + Send + 'static) -> Receiver<()> {
    let (done, ended) = channel();
    std::thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    ended
}

fn assert_ends(ended: &Receiver<()>, what: &str) {
    ended
        .recv_timeout(STUCK)
        .unwrap_or_else(|end| panic!("{what}: {end}"));
}

type Named<F> = (&'static str, F);

/// What an observer does with its database.
const ACTS: [Named<fn(&Database)>; 5] = [
    ("deletes", |db| {
        for name in ["v", "g", "m"] {
            db.delete_collection(name).expect("test: deleted");
        }
    }),
    ("creates", |db| {
        db.create_collection("other", 2, DistanceMetric::Euclidean)
            .expect("test: created");
    }),
    ("reads", |db| {
        db.list_collections();
        for name in ["v", "g", "m"] {
            let coll = db.get_any_collection(name).expect("test: there");
            assert_eq!(coll.get(&[1, 2]).expect("test: read").len(), 2);
        }
        run(db, "SELECT * FROM v LIMIT 1").expect("test: read");
    }),
    ("writes", |db| {
        write(db, "v", vec![0.0, 1.0]).expect("test: v");
        write(db, "g", vec![]).expect("test: g");
        write(db, "m", vec![]).expect("test: m");
    }),
    ("flushes", |db| {
        assert_eq!(db.flush_all(), 0);
        run(db, "FLUSH").expect("test: flushed");
    }),
];

type Trigger = fn(&Database) -> Result<()>;

/// A call that reaches each callback, by every way that reports one.
const TRIGGERS: [(&str, &str, Trigger); 18] = [
    ("upsert", "upsert on v", |db| write(db, "v", vec![1.0, 1.0])),
    ("upsert", "upsert on g", |db| write(db, "g", vec![])),
    ("upsert", "upsert on m", |db| write(db, "m", vec![])),
    ("upsert", "upsert_bulk", |db| {
        let v = db.get_vector_collection("v").expect("test: v");
        v.upsert_bulk(&[Point::without_payload(2, vec![1.0, 1.0])])
            .map(drop)
    }),
    ("upsert", "upsert_bulk_from_raw", |db| {
        let v = db.get_vector_collection("v").expect("test: v");
        v.upsert_bulk_from_raw(&[1.0, 1.0], &[2], 2, None).map(drop)
    }),
    ("upsert", "upsert_metadata on v", |db| {
        let v = db.get_vector_collection("v").expect("test: v");
        v.upsert_metadata([Point::metadata_only(1, json!({"text": "beta"}))])
    }),
    ("upsert", "upsert_metadata on m", |db| {
        let m = db.get_metadata_collection("m").expect("test: m");
        m.upsert_metadata([Point::metadata_only(1, json!({"text": "beta"}))])
    }),
    ("upsert", "upsert_node_payload", |db| {
        let g = db.get_graph_collection("g").expect("test: g");
        g.upsert_node_payload(2, &json!({"text": "beta"}))
    }),
    ("upsert", "UPDATE", |db| {
        run(db, "UPDATE v SET text = 'beta' WHERE id = 1")
    }),
    ("delete", "delete on v", |db| {
        db.get_vector_collection("v").expect("test: v").delete(&[1])
    }),
    ("delete", "delete on m", |db| {
        db.get_metadata_collection("m").expect("test").delete(&[1])
    }),
    ("delete", "TRUNCATE g", |db| run(db, "TRUNCATE g")),
    ("query request", "SELECT", |db| {
        run(db, "SELECT * FROM v LIMIT 1")
    }),
    ("query", "SELECT", |db| run(db, "SELECT * FROM v LIMIT 1")),
    ("dml", "UPDATE", |db| {
        run(db, "UPDATE v SET text = 'beta' WHERE id = 1")
    }),
    ("ddl", "DROP", |db| run(db, "DROP COLLECTION IF EXISTS v")),
    ("created", "create", |db| {
        db.create_metadata_collection("another")
    }),
    ("deleted", "delete_collection", |db| {
        db.create_metadata_collection("another")?;
        db.delete_collection("another")
    }),
];

/// Every act, in every callback, however it is reached: the call ends, and
/// so does the act. A call that goes on with a collection its observer
/// deleted is refused, or did its work before; it is not waiting for it.
#[test]
fn an_observer_uses_the_database_it_observes() {
    for (callback, how, trigger) in TRIGGERS {
        for (act_name, act) in ACTS {
            let what = format!("an observer that {act_name} at '{callback}' of {how}");
            let dir = tempfile::tempdir().expect("test: tempdir");
            let (db, acting) = observed(dir.path());
            let (acted, acts_end) = channel();
            let act: Act = Box::new(move |db| {
                act(db);
                let _ = acted.send(());
            });
            *acting.act.lock() = Some((callback, act));

            let called = {
                let db = Arc::clone(&db);
                started(move || {
                    let answered = trigger(&db);
                    assert!(answered.is_ok() || act_name == "deletes", "{answered:?}");
                })
            };
            assert_ends(&acts_end, &format!("{what}: the act"));
            assert_ends(&called, &format!("{what}: the call"));
        }
    }
}

/// Four threads that waited for each other in a ring: a write whose
/// observer reads the database, a delete of the collection waiting for the
/// write, a flush of every collection waiting for the delete, and a create
/// waiting for the flush — with every getter behind it, the observer's too.
#[test]
fn a_write_a_delete_a_flush_and_a_create_do_not_wait_in_a_ring() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, acting) = observed(dir.path());
    let (reached, at_observer) = channel();
    let (go, resume) = channel::<()>();
    let act: Act = Box::new(move |db| {
        let _ = reached.send(());
        let _ = resume.recv();
        drop(db.get_vector_collection("v"));
        db.list_collections();
    });
    *acting.act.lock() = Some(("upsert", act));

    let on = |work: fn(&Database)| {
        let db = Arc::clone(&db);
        let ended = started(move || work(&db));
        std::thread::sleep(SETTLE);
        ended
    };
    let written = on(|db| write(db, "v", vec![1.0, 1.0]).expect("test: written"));
    assert_ends(&at_observer, "the write reaches its observer");
    let deleted = on(|db| db.delete_collection("v").expect("test: deleted"));
    let flushed = on(|db| assert_eq!(db.flush_all(), 0));
    let created = on(|db| {
        db.create_metadata_collection("another")
            .expect("test: created");
    });
    go.send(()).expect("test: the observer waits");

    assert_ends(&written, "the write");
    assert_ends(&deleted, "the delete");
    assert_ends(&flushed, "the flush");
    assert_ends(&created, "the create");
}

/// A flush of every collection that meets one deleted after it took its
/// handles skips it: there is nothing of it to flush, and no failure to
/// report.
#[test]
fn a_flush_skips_a_collection_deleted_meanwhile() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, _acting) = observed(dir.path());
    let flushes: [fn(&Database); 3] = [
        |db| assert_eq!(db.flush_all(), 0),
        |db| run(db, "FLUSH").expect("test: FLUSH"),
        |db| run(db, "FLUSH FULL").expect("test: FLUSH FULL"),
    ];
    for flush in flushes {
        let deleting = Arc::clone(&db);
        let _armed = run_once_at(At::Flushing, move || {
            deleting.delete_collection("v").expect("test: deleted");
        });
        flush(&db);
        assert!(db.get_vector_collection("v").is_none(), "deleted meanwhile");
        db.create_vector_collection("v", 2, crate::DistanceMetric::Cosine)
            .expect("test: for the next flush");
    }
}

/// The same between the delete's commit and its unregistering: the
/// collection is still in its registry, and has nothing to flush.
#[test]
fn a_flush_skips_a_collection_whose_delete_is_committed() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, _acting) = observed(dir.path());
    let flushing = Arc::clone(&db);
    let _armed = run_once_at(At::Unregistering, move || {
        assert!(flushing.get_vector_collection("v").is_some());
        assert_eq!(flushing.flush_all(), 0);
        run(&flushing, "FLUSH").expect("test: FLUSH");
        run(&flushing, "FLUSH FULL").expect("test: FLUSH FULL");
    });
    db.delete_collection("v").expect("test: deleted");
}

/// Uses the database when it is dropped, as what a caller's callback holds
/// may.
struct UsesOnDrop(Weak<Database>, std::sync::mpsc::Sender<()>);

impl Drop for UsesOnDrop {
    fn drop(&mut self) {
        if let Some(db) = self.0.upgrade() {
            assert!(db.get_any_collection("v").is_none(), "deleted");
            db.create_metadata_collection("v")
                .expect("the name is free");
            let _ = self.1.send(());
        }
    }
}

/// The delete drops the last handle on the collection, and with it the
/// callback the caller gave its auto-reindex manager: with nothing held.
#[test]
fn what_a_deleted_collection_held_of_the_caller_s_uses_the_database_as_it_goes() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, _acting) = observed(dir.path());
    let (dropped, drops) = channel();
    let held = UsesOnDrop(Arc::downgrade(&db), dropped);
    let manager = crate::collection::auto_reindex::AutoReindexManager::with_defaults();
    manager.on_event(move |_| {
        let _held = &held;
    });
    db.get_vector_collection("v")
        .expect("test: v")
        .attach_auto_reindex(Arc::new(manager));
    let deleted = {
        let db = Arc::clone(&db);
        started(move || db.delete_collection("v").expect("test: deleted"))
    };
    assert_ends(&drops, "the drop of the callback");
    assert_ends(&deleted, "the delete");
}

/// The caller's points are taken before the write starts: walking them may
/// use the collection, even delete it.
#[test]
fn an_iterator_of_points_uses_the_database() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, _acting) = observed(dir.path());
    let ended = started(move || {
        let v = db.get_vector_collection("v").expect("test: v");
        let points = std::iter::once_with(|| {
            db.delete_collection("v").expect("test: deleted");
            Point::without_payload(3, vec![1.0, 1.0])
        });
        let refused = v.upsert(points).expect_err("test: deleted by then");
        assert!(matches!(refused, Error::CollectionDropped(_)), "{refused}");
    });
    assert_ends(&ended, "the write");
}
