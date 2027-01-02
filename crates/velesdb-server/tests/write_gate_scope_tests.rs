//! A write route under a row scope: what it removes is chosen among the rows
//! of the scope, as a `DELETE` is, and what it states is not bounded by it, as
//! an `UPSERT` is not.

mod common;
mod write_routes;

use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use serde_json::{json, Value};
use write_routes::{App, Sent};

/// The app of a caller who sees the rows of `alice` alone.
async fn scoped() -> App {
    let app = App::new().await;
    app.policy.scopes.store(true, Ordering::SeqCst);
    app
}

const DELETE_MANY: &str = "/collections/docs/points/delete";

#[tokio::test]
async fn a_row_of_another_is_answered_as_an_absent_one_and_stays() {
    let app = scoped().await;
    let mut answers = Vec::new();
    for id in ["2", "99"] {
        let uri = format!("/collections/docs/points/{id}");
        let (status, answer) = app.send("DELETE", &uri, Sent::Nothing).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{id}: {answer}");
        answers.push(answer.replace(id, "N"));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(app.row(2), Some(json!({"owner": "bob"})));
    let uri = "/collections/docs/points/1";
    let (status, answer) = app.send("DELETE", uri, Sent::Nothing).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.row(1), None);
}

#[tokio::test]
async fn a_batch_counts_the_rows_it_removed() {
    let app = scoped().await;
    let ids = Sent::Json(json!({"ids": [2, 1, 99, 1]}));
    let (status, answer) = app.send("POST", DELETE_MANY, ids).await;
    let answer: Value = serde_json::from_str(&answer).expect("test: json");
    assert_eq!(
        (status, &answer["deleted_count"]),
        (StatusCode::OK, &json!(1))
    );
    assert_eq!(app.row(1), None);
    assert_eq!(app.row(2), Some(json!({"owner": "bob"})));
}

/// An edge holds no row a scope could keep: its removal is refused within
/// one, by either route as by the statement.
#[tokio::test]
async fn an_edge_is_not_removed_within_a_scope() {
    let app = scoped().await;
    for collection in ["links", "gone"] {
        for path in ["relations/7", "graph/edges/7"] {
            let uri = format!("/collections/{collection}/{path}");
            let (status, answer) = app.send("DELETE", &uri, Sent::Nothing).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {answer}");
            assert!(answer.contains("VELES-009"), "{uri}: {answer}");
        }
    }
    let (status, _) = app.query("DELETE EDGE 7 FROM links").await;
    assert!(status.is_client_error(), "{status}");
    let links = app
        .state
        .db
        .get_any_collection("links")
        .expect("test: links");
    assert!(links.edge_exists(7));
}

/// An upsert states its rows: it chooses none, so the scope narrows neither
/// the statement nor the routes, and each replaces the row of another.
#[tokio::test]
async fn an_upsert_is_bounded_by_no_scope_on_either_way() {
    let point = json!({"id": 2, "vector": [1.0, 0.0], "payload": {"owner": "mallory"}});
    let app = scoped().await;
    let upsert = "UPSERT INTO docs (id, vector, owner) VALUES (2, $v, 'mallory')";
    let (status, answer) = app.query(upsert).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let by_statement = app.row(2);
    assert_eq!(by_statement, Some(json!({"owner": "mallory"})));

    let rows = Sent::Json(json!({ "points": [point] }));
    let lines = Sent::Raw("application/x-ndjson", format!("{point}\n").into_bytes());
    for (path, body) in [("points", rows), ("points/stream", lines)] {
        let app = scoped().await;
        let uri = format!("/collections/docs/{path}");
        let (status, answer) = app.send("POST", &uri, body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert_eq!(app.row(2), by_statement, "{path}");
    }
}

/// How many rows a collection holds is a read of it: who may not read them all
/// has the index rebuilt, and is not told.
#[tokio::test]
async fn a_rebuild_counts_rows_for_who_may_read_them() {
    for path in ["index/rebuild", "vacuum"] {
        let uri = format!("/collections/docs/{path}");
        let app = App::new().await;
        let mut counts = Vec::new();
        for (denied, scoped, shows) in [
            (false, false, None),
            (true, false, None),
            (false, true, None),
            (false, true, Some("owner MATCH 'alice'")),
        ] {
            app.policy.denies_reads.store(denied, Ordering::SeqCst);
            app.policy.scopes.store(scoped, Ordering::SeqCst);
            *app.policy.shows.lock().expect("test: lock") = shows;
            let (status, answer) = app.send("POST", &uri, Sent::Nothing).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
            let answer: Value = serde_json::from_str(&answer).expect("test: json");
            counts.push(answer["compacted_entries"].clone());
        }
        let withheld = Value::Null;
        assert_eq!(
            counts,
            [json!(2), withheld.clone(), withheld.clone(), withheld],
            "{uri}"
        );
    }
}

/// A scope that a filter of rows cannot express refuses what chooses rows.
#[tokio::test]
async fn a_scope_no_row_filter_expresses_is_refused() {
    let app = scoped().await;
    *app.policy.shows.lock().expect("test: lock") = Some("owner MATCH 'alice'");
    let ids = Sent::Json(json!({"ids": [1]}));
    let ttl = Sent::Json(json!({"ttl_seconds": 60}));
    for (method, uri, body) in [
        ("DELETE", "/collections/docs/points/1", Sent::Nothing),
        ("POST", DELETE_MANY, ids),
        ("PATCH", "/collections/docs/points/1/ttl", ttl),
    ] {
        let (status, answer) = app.send(method, uri, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {answer}");
        assert!(answer.contains("VELES-009"), "{uri}: {answer}");
    }
    assert_eq!(app.row(1), Some(json!({"owner": "alice"})));
}

/// A collection kept on another disk, its directory a link, loses a point by
/// either route.
#[cfg(unix)]
#[tokio::test]
async fn a_point_of_a_linked_collection_is_deleted() {
    use velesdb_core::{Database, DistanceMetric, Point};

    let data = tempfile::tempdir().expect("test: data");
    let disk = tempfile::tempdir().expect("test: disk");
    let kept = disk.path().join("big");
    {
        let db = Database::open(data.path()).expect("test: open");
        db.create_collection("big", 2, DistanceMetric::Cosine)
            .expect("test: create");
        let big = db.find_vector_collection("big").expect("test: big");
        let rows = (1..=3).map(|id| Point::new(id, vec![1.0, 0.5], None));
        big.upsert(rows).expect("test: rows");
        big.flush().expect("test: flush");
    }
    std::fs::rename(data.path().join("big"), &kept).expect("test: moved");
    std::os::unix::fs::symlink(&kept, data.path().join("linked")).expect("test: linked");

    let app = App::on(Database::open(data.path()).expect("test: reopen"), data);
    let one = "/collections/linked/points/1";
    let (status, answer) = app.send("DELETE", one, Sent::Nothing).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let many = "/collections/linked/points/delete";
    let ids = Sent::Json(json!({"ids": [2]}));
    let (status, answer) = app.send("POST", many, ids).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let linked = app.state.db.find_vector_collection("linked");
    assert_eq!(linked.expect("test: linked").all_ids(), [3]);
}
