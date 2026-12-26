//! `POST /collections` creates a collection with all its settings in one
//! step: once the collection can be seen, by the observer or by another
//! caller, nothing of its creation is left to do.

mod common;

use std::sync::{Arc, Mutex, OnceLock, Weak};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::json;
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::{CollectionType, Database, DatabaseObserver, DistanceMetric};
use velesdb_server::AppState;

type Step = Box<dyn FnOnce(&Database) + Send>;

/// Runs `step` when it hears of the first creation.
struct OnFirstCreation {
    state: OnceLock<Weak<AppState>>,
    step: Mutex<Option<Step>>,
}

impl DatabaseObserver for OnFirstCreation {
    fn on_collection_created(&self, _name: &str, _kind: &CollectionType) {
        let step = self.step.lock().expect("test: lock").take();
        if let Some(step) = step {
            let state = self.state.get().and_then(Weak::upgrade);
            step(&state.expect("test: the server runs").db);
        }
    }
}

/// Creates `docs` with every advanced setting, `step` running at the moment
/// the collection exists; returns the status and the server's state.
async fn create_docs(dir: &TempDir, step: Step) -> (StatusCode, Arc<AppState>) {
    let observer = Arc::new(OnFirstCreation {
        state: OnceLock::new(),
        step: Mutex::new(Some(step)),
    });
    let db = Database::open_with_observer(dir.path(), Arc::clone(&observer) as _)
        .expect("test: database");
    let (app, state) = common::create_full_app(db);
    assert!(observer.state.set(Arc::downgrade(&state)).is_ok());

    let body = json!({
        "name": "docs",
        "dimension": 4,
        "pq_rescore_oversampling": 8,
        "deferred_indexing": { "enabled": true, "merge_threshold": 64 },
        "async_index_builder": { "merge_threshold": 500 }
    });
    let request = Request::post("/collections")
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("test: request");
    let response = app.oneshot(request).await.expect("test: response");
    let heard = observer.step.lock().expect("test: lock").is_none();
    assert!(heard, "the creation was heard of");
    (response.status(), state)
}

/// The settings of `docs`, as `(rescore, deferred, builder)`.
fn settings(db: &Database) -> (Option<u32>, Option<usize>, Option<usize>) {
    let docs = db.get_vector_collection("docs").expect("docs is there");
    let config = docs.config();
    (
        config.pq_rescore_oversampling,
        config.deferred_indexing.map(|set| set.merge_threshold),
        config.async_index_builder.map(|set| set.merge_threshold),
    )
}

/// A crash at this moment would leave what is stored then.
#[tokio::test]
async fn a_collection_that_can_be_seen_has_its_settings() {
    let dir = TempDir::new().expect("test: temp dir");
    let seen = Arc::new(OnceLock::new());
    let kept = Arc::clone(&seen);
    let step: Step = Box::new(move |db| kept.set(settings(db)).expect("test: once"));

    let (status, state) = create_docs(&dir, step).await;

    let asked = (Some(8), Some(64), Some(500));
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(seen.get(), Some(&asked), "when the creation is heard of");
    assert_eq!(settings(&state.db), asked, "once it is answered");
}

/// Another caller deletes the collection as soon as it exists, and creates
/// one of its own under the name: the first creation does not touch it.
#[tokio::test]
async fn a_creation_leaves_the_collection_created_after_it_alone() {
    let dir = TempDir::new().expect("test: temp dir");
    let step: Step = Box::new(|db| {
        db.delete_collection("docs").expect("test: delete");
        db.create_vector_collection("docs", 4, DistanceMetric::Cosine)
            .expect("test: create again");
    });

    let (status, state) = create_docs(&dir, step).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(settings(&state.db), (Some(4), None, None));
}
