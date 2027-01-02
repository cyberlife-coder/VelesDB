//! The app the `write_gate*` suites send their requests to, and the observer
//! it asks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::{body::Body, http::Request, http::StatusCode, Router};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::observer::{AccessDecision, AccessScope, QueryAccessContext};
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DatabaseObserver, Error};
use velesdb_server::AppState;

use super::{Sent, Write};

/// Keeps every question it is asked, and answers as it is told to.
#[derive(Default)]
pub struct Policy {
    pub denies_writes: AtomicBool,
    pub denies_reads: AtomicBool,
    /// Shows the rows of `alice` alone, or those `shows` says.
    pub scopes: AtomicBool,
    /// A `WHERE`, when it is set.
    pub shows: Mutex<Option<&'static str>>,
    asked: Mutex<Vec<String>>,
}

impl Policy {
    fn write(&self, hook: &str, operation: &str, collection: &str) -> velesdb_core::Result<()> {
        let question = format!("{hook} {operation} {collection}");
        self.asked.lock().expect("test: lock").push(question);
        if self.denies_writes.load(Ordering::SeqCst) {
            return Err(Error::AccessDenied("read-only".to_string()));
        }
        Ok(())
    }

    /// The questions since the last call.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().expect("test: lock"))
    }
}

impl DatabaseObserver for Policy {
    fn on_ddl_request(&self, operation: &str, collection: &str) -> velesdb_core::Result<()> {
        self.write("ddl", operation, collection)
    }

    fn on_dml_mutation_request(
        &self,
        operation: &str,
        collection: &str,
    ) -> velesdb_core::Result<()> {
        self.write("dml", operation, collection)
    }

    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        let question = format!("read {:?} {}", ctx.operation, ctx.collection);
        self.asked.lock().expect("test: lock").push(question);
        if self.denies_reads.load(Ordering::SeqCst) {
            return Ok(AccessDecision::Deny(Error::AccessDenied(
                "no reads".to_string(),
            )));
        }
        if !self.scopes.load(Ordering::SeqCst) {
            return Ok(AccessDecision::Allow);
        }
        #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
        let mut scope = AccessScope::default();
        let shows = self.shows.lock().expect("test: lock");
        let shows = shows.unwrap_or("owner = 'alice'");
        scope.filter = Parser::parse(&format!("SELECT * FROM docs WHERE {shows}"))
            .expect("test: parse scope")
            .select
            .where_clause;
        Ok(AccessDecision::AllowWithScope(scope))
    }
}

/// An app over `docs`, rows 1 of `alice` and 2 of `bob` with a property index
/// on `L.p` and streaming enabled, and `links`, a graph of nodes 1 and 2 with
/// edge 7 between them. No collection is called `gone`.
pub struct App {
    pub router: Router,
    pub state: Arc<AppState>,
    pub policy: Arc<Policy>,
    pub dir: TempDir,
}

impl App {
    pub async fn new() -> Self {
        let dir = TempDir::new().expect("test: dir");
        let policy = Arc::new(Policy::default());
        let observer = Arc::clone(&policy) as Arc<dyn DatabaseObserver>;
        let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
        Self::over(db, policy, dir).await
    }

    /// The same, over a database without an observer: `policy` hears nothing.
    pub async fn without_observer() -> Self {
        let dir = TempDir::new().expect("test: dir");
        let db = Database::open(dir.path()).expect("test: open");
        Self::over(db, Arc::default(), dir).await
    }

    /// An app over `db`, in `dir`, as it is.
    pub fn on(db: Database, dir: TempDir) -> Self {
        let (router, state) = crate::common::create_full_app(db);
        Self {
            router,
            state,
            policy: Arc::default(),
            dir,
        }
    }

    async fn over(db: Database, policy: Arc<Policy>, dir: TempDir) -> Self {
        let app = Self {
            policy,
            ..Self::on(db, dir)
        };
        app.fill().await;
        app.policy.take();
        app
    }

    async fn fill(&self) {
        let rows = json!({"points": [
            {"id": 1, "vector": [1.0, 0.0], "payload": {"owner": "alice"}},
            {"id": 2, "vector": [0.0, 1.0], "payload": {"owner": "bob"}}
        ]});
        let edge = json!({"id": 7, "source": 1, "target": 2, "label": "L"});
        let index = json!({"label": "L", "property": "p", "index_type": "hash"});
        for (method, uri, body) in [
            (
                "POST",
                "/collections",
                json!({"name": "docs", "dimension": 2, "metric": "cosine"}),
            ),
            (
                "POST",
                "/collections",
                json!({"name": "links", "collection_type": "graph"}),
            ),
            ("POST", "/collections/docs/points", rows),
            ("POST", "/collections/docs/indexes", index),
            (
                "POST",
                "/collections/docs/stream/enable",
                json!({"flush_interval_ms": 3_600_000}),
            ),
            (
                "PUT",
                "/collections/links/graph/nodes/1/payload",
                json!({"payload": {}}),
            ),
            (
                "PUT",
                "/collections/links/graph/nodes/2/payload",
                json!({"payload": {}}),
            ),
            ("POST", "/collections/links/graph/edges", edge),
        ] {
            let (status, answer) = self.send(method, uri, Sent::Json(body)).await;
            assert!(
                status.is_success(),
                "test: {method} {uri}: {status} {answer}"
            );
        }
    }

    pub async fn send(&self, method: &str, uri: &str, sent: Sent) -> (StatusCode, String) {
        let (kind, body) = match sent {
            Sent::Nothing => ("application/json", Body::empty()),
            Sent::Json(body) => ("application/json", Body::from(body.to_string())),
            Sent::Raw(kind, bytes) => (kind, Body::from(bytes)),
        };
        self.send_body(method, uri, kind, body).await
    }

    /// Sends `write` the request it accepts, on `collection`.
    pub async fn run(&self, write: &Write, collection: &str) -> (StatusCode, String) {
        let body = write.body(collection);
        self.send(write.method, &write.uri(collection), body).await
    }

    /// Runs a `VelesQL` statement through `/query`.
    pub async fn query(&self, statement: &str) -> (StatusCode, String) {
        let mut body = json!({ "query": statement });
        if statement.contains("$v") {
            body["params"] = json!({"v": [1.0, 0.0]});
        }
        self.send("POST", "/query", Sent::Json(body)).await
    }

    /// Every file of the data directory with what it holds.
    pub fn files(&self) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        let mut dirs = vec![self.dir.path().to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).expect("test: dir") {
                let path = entry.expect("test: entry").path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let holds = std::fs::read(&path).expect("test: file");
                    files.push((path, holds));
                }
            }
        }
        files.sort();
        files
    }

    /// The payload of row `id` of `docs`.
    pub fn row(&self, id: u64) -> Option<Value> {
        let docs = self
            .state
            .db
            .get_vector_collection("docs")
            .expect("test: docs");
        docs.get(&[id])
            .expect("test: read")
            .pop()
            .flatten()
            .and_then(|row| row.payload)
    }

    pub async fn send_body(
        &self,
        method: &str,
        uri: &str,
        kind: &str,
        body: Body,
    ) -> (StatusCode, String) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("Content-Type", kind)
            .body(body)
            .expect("test: build request");
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("test: request");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        let bytes = bytes.expect("test: body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }
}
