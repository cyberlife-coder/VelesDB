//! A write route asks the observer what the `VelesQL` statement asks: once,
//! before it says anything of the collection, and it writes nothing when it is
//! refused. `write_routes` lists the routes.

mod common;
mod write_routes;

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::{body::Body, http::StatusCode};
use serde_json::Value;
use write_routes::{App, Sent, NO_WRITES, WRITES};

/// The routes of `routes.rs` that are no `GET`, as `METHOD path`.
fn declared() -> BTreeSet<String> {
    let source = include_str!("../src/routes.rs");
    let mut found = BTreeSet::new();
    for declaration in source.split(".route(").skip(1) {
        let path = declaration.split('"').nth(1).expect("test: a path");
        let handlers = declaration.split_once('"').expect("test: a path").1;
        for (call, method) in [
            ("post(", "POST"),
            ("put(", "PUT"),
            ("patch(", "PATCH"),
            ("delete(", "DELETE"),
        ] {
            // A whole word: `post(`, never the end of `some_post(`.
            let calls = handlers.match_indices(call);
            let is_word =
                |at: usize| !handlers[..at].ends_with(|c: char| c == '_' || c.is_alphanumeric());
            if calls.into_iter().any(|(at, _)| is_word(at)) {
                found.insert(format!("{method} {path}"));
            }
        }
    }
    found
}

/// A route added to the server is a write of the table, whose questions the
/// tests below count, or is named with the routes that are none.
#[test]
fn every_route_is_known_to_write_or_not() {
    let writes = WRITES.iter().map(write_routes::Write::name);
    let others = NO_WRITES
        .iter()
        .map(|(method, route)| format!("{method} {route}"));
    let known: BTreeSet<String> = writes.chain(others).collect();
    let declared = declared();
    assert!(
        declared.len() > 30,
        "test: the routes are read: {declared:?}"
    );
    assert_eq!(declared, known);
}

#[test]
fn every_write_route_documents_its_refusal() {
    let spec = velesdb_server::ApiDoc::openapi()
        .to_json()
        .expect("test: spec");
    let spec: Value = serde_json::from_str(&spec).expect("test: json");
    let mut silent = Vec::new();
    for write in WRITES {
        let operation = &spec["paths"][write.route][write.method.to_lowercase()];
        let mut refusal = &operation["responses"]["403"];
        if let Some(target) = refusal["$ref"].as_str() {
            refusal = spec.pointer(&target[1..]).expect("test: a component");
        }
        let text = refusal["description"].as_str().unwrap_or_default();
        if !text.contains("VELES-037") {
            silent.push(write.name());
        }
    }
    assert!(silent.is_empty(), "no 403 VELES-037: {silent:#?}");
}

/// Refused, a route answers the same whether the collection is there or not,
/// has asked its one question, and has left every file as it was.
#[tokio::test]
async fn a_refused_write_says_nothing_and_writes_nothing() {
    let app = App::new().await;
    app.policy.denies_writes.store(true, Ordering::SeqCst);
    let files = app.files();
    let mut wrong = Vec::new();
    for write in WRITES {
        let mut answers = BTreeSet::new();
        for collection in ["docs", "links", "gone"] {
            let (status, answer) = app.run(write, collection).await;
            let asked = app.policy.take();
            let first = write.questions(collection).swap_remove(0);
            let refused = status == StatusCode::FORBIDDEN && answer.contains("VELES-037");
            if !refused || asked != [first] {
                wrong.push(format!(
                    "{} {collection}: {asked:?} {status} {answer}",
                    write.name()
                ));
            }
            answers.insert(answer);
        }
        if answers.len() != 1 {
            wrong.push(format!("{}: {answers:?}", write.name()));
        }
        let kept = app.files() == files;
        assert!(kept, "{} wrote though refused: {wrong:#?}", write.name());
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A write that chooses what it removes is refused as its statement is when
/// the caller may not read: the same answer for every collection.
#[tokio::test]
async fn a_write_that_reads_is_refused_with_its_read() {
    let app = App::new().await;
    app.policy.denies_reads.store(true, Ordering::SeqCst);
    let files = app.files();
    let reads = |write: &&write_routes::Write| write.asks.len() > 1;
    for write in WRITES.iter().filter(reads) {
        let mut answers = BTreeSet::new();
        for collection in ["docs", "links", "gone"] {
            let (status, answer) = app.run(write, collection).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{} {collection}: {answer}",
                write.name()
            );
            assert_eq!(
                app.policy.take(),
                write.questions(collection),
                "{}",
                write.name()
            );
            answers.insert(answer);
        }
        assert_eq!(answers.len(), 1, "{}: {answers:?}", write.name());
        assert!(app.files() == files, "{} wrote", write.name());
    }
}

/// Allowed, a route asks the same once, and does its work.
#[tokio::test]
async fn an_allowed_write_asks_once() {
    let mut wrong = Vec::new();
    for write in WRITES {
        let app = App::new().await;
        let on = if write.route == "/collections" {
            "gone"
        } else {
            write.on
        };
        let (status, answer) = app.run(write, on).await;
        let asked = app.policy.take();
        if !status.is_success() || asked != write.questions(on) {
            wrong.push(format!("{}: {asked:?} {status} {answer}", write.name()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The statement a route stands for asks the same questions. An `UPSERT` asks
/// one more: whether it may return the rows it wrote, which no route does.
#[tokio::test]
async fn a_statement_asks_what_its_route_asks() {
    for write in WRITES {
        let app = App::new().await;
        let (_, answer) = app.query(write.statement).await;
        let asked: BTreeSet<String> = app.policy.take().into_iter().collect();
        let mut expected: BTreeSet<String> = write.questions(write.on).into_iter().collect();
        if write.asks == ["dml UPSERT"] {
            expected.insert(format!("read Select {}", write.on));
        }
        assert_eq!(
            asked,
            expected,
            "{}: {} {answer}",
            write.name(),
            write.statement
        );
    }
}

/// The order: a body that does not read, then the policy, then the
/// collection, then what the body asks for.
#[tokio::test]
async fn the_policy_comes_after_the_body_and_before_the_collection() {
    let app = App::new().await;
    let mut wrong = Vec::new();
    for write in WRITES {
        let name = write.name();
        let uri = write.uri("gone");
        app.policy.denies_writes.store(true, Ordering::SeqCst);
        if matches!(write.body("gone"), Sent::Json(_)) {
            let unread = Sent::Json(serde_json::json!("text"));
            let (status, _) = app.send(write.method, &uri, unread).await;
            let asked = app.policy.take();
            if status != StatusCode::UNPROCESSABLE_ENTITY || !asked.is_empty() {
                wrong.push(format!("{name}: unread body: {asked:?} {status}"));
            }
        }
        let Some(misshapen) = write.misshapen("gone") else {
            continue;
        };
        let (status, answer) = app.send(write.method, &uri, misshapen).await;
        if status != StatusCode::FORBIDDEN {
            wrong.push(format!("{name}: refused, misshapen: {status} {answer}"));
        }
        app.policy.take();
        if write.route == "/collections" {
            continue; // It looks no collection up.
        }
        app.policy.denies_writes.store(false, Ordering::SeqCst);
        let misshapen = write.misshapen("gone").expect("test: a body");
        let (status, answer) = app.send(write.method, &uri, misshapen).await;
        if status != StatusCode::NOT_FOUND {
            wrong.push(format!("{name}: allowed, misshapen: {status} {answer}"));
        }
        app.policy.take();
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

const STREAM: &str = "/collections/docs/points/stream";
const NDJSON: &str = "application/x-ndjson";

/// The stream asks before it reads: a refused one answers though its body
/// never comes.
#[tokio::test]
async fn a_refused_stream_is_not_read() {
    let app = App::new().await;
    app.policy.denies_writes.store(true, Ordering::SeqCst);
    let never = futures::stream::pending::<Result<Vec<u8>, std::io::Error>>();
    let sent = app.send_body("POST", STREAM, NDJSON, Body::from_stream(never));
    let answered = tokio::time::timeout(Duration::from_secs(20), sent).await;
    let (status, _) = answered.expect("the refusal does not wait for the body");
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// One question a request, however many batches it writes.
#[tokio::test]
async fn a_stream_asks_once_for_all_its_batches() {
    let app = App::new().await;
    let line = |id: u64| format!("{{\"id\": {id}, \"vector\": [1.0, 0.0], \"payload\": null}}\n");
    let chunks = (0..250).map(move |id| Ok::<_, std::io::Error>(line(id + 10)));
    let body = Body::from_stream(futures::stream::iter(chunks));
    let (status, answer) = app.send_body("POST", STREAM, NDJSON, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer.contains("\"inserted\":250"), "{answer}");
    assert_eq!(app.policy.take(), ["dml UPSERT docs"]);
}

/// A flush changes nothing a caller stored, and `FLUSH` asks nothing either;
/// the guard-rails are no collection's.
#[tokio::test]
async fn a_flush_and_the_guard_rails_ask_nothing() {
    let app = App::new().await;
    app.policy.denies_writes.store(true, Ordering::SeqCst);
    let limits = Sent::Json(serde_json::json!({"max_depth": 7}));
    for (method, uri, body) in [
        ("POST", "/collections/docs/flush", Sent::Nothing),
        ("PUT", "/guardrails", limits),
    ] {
        let (status, answer) = app.send(method, uri, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}: {answer}");
        assert!(app.policy.take().is_empty(), "{method} {uri}");
    }
}
