//! Agent tests — offline mode is always exercised (no LLM ever required in
//! tests). Single-threaded per repo convention.

use super::*;
use tempfile::TempDir;

/// An endpoint nothing listens on: the run is always offline, whatever the
/// environment says — no test reads or writes `VELESDB_AGENT_*`.
fn offline() -> LlmEndpoint {
    LlmEndpoint {
        url: "http://127.0.0.1:1".to_string(),
        model: LlmEndpoint::DEFAULT_MODEL.to_string(),
    }
}

/// The endpoint of a fake Ollama listening on `port`, serving `model`.
fn at(port: u16, model: &str) -> LlmEndpoint {
    LlmEndpoint {
        url: format!("http://127.0.0.1:{port}"),
        model: model.to_string(),
    }
}

fn demo_db() -> (TempDir, Database) {
    let dir = TempDir::new().expect("tempdir");
    let db = Database::open(dir.path()).expect("open");
    db.create_collection("docs", 4, velesdb_core::DistanceMetric::Cosine)
        .expect("create docs");
    (dir, db)
}

#[test]
fn offline_run_lists_collections_and_composes_a_sourced_answer() {
    let (_dir, db) = demo_db();
    let report = run(&db, "describe docs", MaxIterations::default(), &offline());
    assert_eq!(report.backend, "offline");
    assert!(report.iterations.len() >= 2);
    assert_eq!(report.iterations[0].action, "list()");
    assert!(!report.sources.is_empty());
    assert!(!report.answer.is_empty());
}

#[test]
fn iterations_never_exceed_the_bound() {
    let (_dir, db) = demo_db();
    for cap in ["1", "2", "8"] {
        let max: MaxIterations = cap.parse().expect("valid cap");
        let report = run(&db, "describe docs and count by kind", max, &offline());
        assert!(report.iterations.len() <= max.get(), "cap {cap} exceeded");
    }
}

#[test]
fn max_iterations_parses_only_the_documented_range() {
    assert_eq!(MaxIterations::default().get(), MAX_ITERATIONS);
    assert_eq!("1".parse::<MaxIterations>().map(MaxIterations::get), Ok(1));
    assert_eq!(
        " 32 ".parse::<MaxIterations>().map(MaxIterations::get),
        Ok(32)
    );
    for bad in ["0", "33", "-3", "", "x"] {
        assert!(bad.parse::<MaxIterations>().is_err(), "{bad:?} accepted");
    }
}

#[test]
fn save_report_round_trips_report_json() {
    let (dir, db) = demo_db();
    let report = run(
        &db,
        "what collections exist",
        MaxIterations::default(),
        &offline(),
    );
    let path = dir.path().join("transcript.json");
    save_report(&report, &path).expect("save");
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
    assert_eq!(saved, report_json(&report));
}

#[test]
fn unknown_tool_is_refused_by_the_whitelist() {
    let (_dir, db) = demo_db();
    let obs = tools::call(&db, "rm_rf", "");
    assert!(obs.is_err());
    assert!(obs.unwrap_err().contains("whitelist"));
}

#[test]
fn every_whitelisted_tool_dispatches() {
    let (_dir, db) = demo_db();
    for name in tools::TOOL_NAMES {
        // All tools except `list` need args; assert only that dispatch
        // reaches the tool (arg-shape refusals are fine, unknown-tool is not).
        let r = tools::call(&db, name, "docs content x");
        if let Err(e) = &r {
            assert!(!e.contains("unknown tool"), "{name} was not dispatched");
        }
    }
}

#[test]
fn report_json_carries_answer_backend_sources_iterations() {
    let (_dir, db) = demo_db();
    let v = report_json(&run(
        &db,
        "what collections exist",
        MaxIterations::default(),
        &offline(),
    ));
    assert!(v.get("answer").is_some());
    assert!(v.get("backend").is_some());
    assert!(v.get("sources").is_some());
    assert!(v.get("iterations").is_some());
    assert!(
        v["fallback"]
            .as_str()
            .is_some_and(|f| f.contains("127.0.0.1:1")),
        "json must carry the fallback cause, got {v}"
    );
}

#[test]
fn tool_identifier_arguments_cannot_smuggle_velesql() {
    let (_dir, db) = demo_db();
    // Bad input in the collection slot — all four SQL-building tools refuse.
    for args in [
        "docs;DROP content x",
        "docs' content x",
        "docs/**/ content x",
        "docs,tmp content x",
        "1docs content x",
    ] {
        for tool in ["search", "hybrid", "explain", "aggregate"] {
            let e = tools::call(&db, tool, args).unwrap_err();
            assert!(e.contains("invalid"), "{tool}({args}) -> {e}");
        }
    }
    // Bad input in the field slot refuses too.
    for args in ["docs content;DROP x", "docs a,b x"] {
        for tool in ["search", "hybrid", "explain", "aggregate"] {
            let e = tools::call(&db, tool, args).unwrap_err();
            assert!(e.contains("invalid"), "{tool}({args}) -> {e}");
        }
    }
}

/// Fake Ollama: the first accepted connection gets `tags_body` with 200,
/// every later connection gets `generate_status` with `{}`. Returns the port.
fn fake_ollama(tags_body: &'static str, generate_status: &'static str) -> u16 {
    fake_ollama_with("200 OK", tags_body, generate_status)
}

/// [`fake_ollama`] with a chosen status for the `/api/tags` probe too.
fn fake_ollama_with(
    tags_status: &'static str,
    tags_body: &'static str,
    generate_status: &'static str,
) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        let mut first = true;
        while let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let (status, body) = if first {
                first = false;
                (tags_status, tags_body)
            } else {
                (generate_status, "{}")
            };
            let _ = s.write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    port
}

#[test]
fn model_pulled_matches_tagged_and_latest_names() {
    let tags = serde_json::json!([
        {"name": "qwen3:14b"},
        {"name": "llama3.1:latest"}
    ]);
    let models = tags.as_array().expect("array");
    assert!(llm::model_pulled(models, "qwen3:14b"));
    assert!(llm::model_pulled(models, "llama3.1")); // untagged -> :latest
    assert!(!llm::model_pulled(models, "qwen3:4b"));
    assert!(!llm::model_pulled(models, "other"));
}

#[test]
fn backend_refuses_a_model_that_is_not_pulled() {
    let port = fake_ollama(r#"{"models":[{"name":"qwen3:14b"}]}"#, "200 OK");
    let endpoint = at(port, "no-such-model:9b");
    let why = llm::backend(&endpoint)
        .err()
        .expect("absent model must not select ollama");
    assert!(why.contains("not pulled") && why.contains("ollama pull no-such-model:9b"));
}

/// An `https://` endpoint is asked as an `http://` one is: with nothing behind
/// it, the cause is told.
#[test]
fn backend_asks_an_https_endpoint() {
    let endpoint = llm::LlmEndpoint {
        url: "https://127.0.0.1:1".to_string(),
        model: "qwen3:4b".to_string(),
    };
    let why = llm::backend(&endpoint).err().expect("nothing answers");
    assert!(why.contains("no LLM reachable at https://"), "{why}");
    assert!(why.contains("refused"), "{why}");
}

/// Asserts the run fell back to the offline router, still answered, and
/// carries a fallback cause containing `cause`.
fn assert_offline_fallback(report: &AgentReport, cause: &str) {
    assert_eq!(report.backend, "offline");
    let why = report.fallback.as_deref().unwrap_or_default();
    assert!(why.contains(cause), "fallback {why:?} hides {cause:?}");
    assert!(report.answer.contains("docs"), "offline router answered");
}

#[test]
fn unreachable_llm_falls_back_with_a_notice() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("addr").port()
    }; // listener dropped: nothing answers on `port`
    let endpoint = at(port, "m:1");
    let (_dir, db) = demo_db();
    assert_offline_fallback(
        &run(
            &db,
            "what collections exist",
            MaxIterations::default(),
            &endpoint,
        ),
        "no LLM reachable",
    );
}

#[test]
fn hung_llm_times_out_and_falls_back_with_a_notice() {
    // Bound but never accepted: the handshake completes in the backlog and
    // the probe hangs until its 400 ms budget expires.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let endpoint = at(listener.local_addr().expect("addr").port(), "m:1");
    let (_dir, db) = demo_db();
    let started = std::time::Instant::now();
    assert_offline_fallback(
        &run(
            &db,
            "what collections exist",
            MaxIterations::default(),
            &endpoint,
        ),
        "no LLM reachable",
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    drop(listener);
}

#[test]
fn probe_5xx_falls_back_with_a_notice() {
    let port = fake_ollama_with("503 Service Unavailable", "{}", "200 OK");
    let endpoint = at(port, "m:1");
    let (_dir, db) = demo_db();
    assert_offline_fallback(
        &run(
            &db,
            "what collections exist",
            MaxIterations::default(),
            &endpoint,
        ),
        "503",
    );
}

#[test]
fn generate_500_falls_back_to_the_offline_router() {
    let port = fake_ollama(
        r#"{"models":[{"name":"m:1"}]}"#,
        "500 Internal Server Error",
    );
    let endpoint = at(port, "m:1");
    let (_dir, db) = demo_db();
    assert_offline_fallback(
        &run(
            &db,
            "what collections exist",
            MaxIterations::default(),
            &endpoint,
        ),
        "500",
    );
}

#[test]
fn generate_404_falls_back_to_the_offline_router() {
    // tags lists the model (probe passes), /api/generate then 404s — the
    // documented gap: the run must still answer via the offline router.
    let port = fake_ollama(r#"{"models":[{"name":"m:1"}]}"#, "404 Not Found");
    let endpoint = at(port, "m:1");
    let (_dir, db) = demo_db();
    let report = run(
        &db,
        "what collections exist",
        MaxIterations::default(),
        &endpoint,
    );
    assert_offline_fallback(&report, "404");
    assert!(report
        .fallback
        .unwrap_or_default()
        .contains("ollama pull m:1"));
}

/// GIVEN two runs on threads at once, one against a live fake Ollama, one
///       against a dead port
/// WHEN both run concurrently
/// THEN each is decided by the endpoint it was given — the endpoint is an
///      argument, not process-global state one run could change under the
///      other (the old `VELESDB_AGENT_*` reads raced under parallel tests).
#[test]
fn concurrent_runs_each_use_their_own_endpoint() {
    let live = fake_ollama(r#"{"models":[{"name":"m:1"}]}"#, "404 Not Found");
    let handles: Vec<_> = [at(live, "m:1"), offline()]
        .into_iter()
        .map(|endpoint| {
            std::thread::spawn(move || {
                let (_dir, db) = demo_db();
                let report = run(
                    &db,
                    "what collections exist",
                    MaxIterations::default(),
                    &endpoint,
                );
                (endpoint, report.fallback.unwrap_or_default())
            })
        })
        .collect();
    for handle in handles {
        let (endpoint, why) = handle.join().expect("test: run thread");
        if endpoint == offline() {
            assert!(why.contains("no LLM reachable"), "{why}");
        } else {
            assert!(why.contains("404"), "{why}");
        }
    }
}

/// `demo_db`, whose collection `docs` another process has open.
fn demo_db_held() -> (TempDir, Database, std::fs::File) {
    let (dir, db) = demo_db();
    db.create_collection("others", 4, velesdb_core::DistanceMetric::Cosine)
        .expect("create others");
    drop(db);
    let lock =
        std::fs::File::create(dir.path().join("docs").join("collection.lock")).expect("lock file");
    lock.lock().expect("lock");
    let db = Database::open(dir.path()).expect("open");
    (dir, db, lock)
}

/// The model takes the list for whole: it is told what is left out.
#[test]
fn the_list_given_to_the_model_leaves_no_collection_out_in_silence() {
    let (_dir, db, _theirs) = demo_db_held();

    let list = tools::call(&db, "list", "").expect("list");

    let expected = "1 collection(s): others. Not shown: docs. Open in another process, not opened \
                    yet, or damaged: ask for one by its name";
    assert_eq!(list, expected);
}

/// A question that names a collection is answered on that one: not on another
/// because it was not open when the question came.
#[test]
fn an_offline_run_describes_the_collection_named_in_use_or_let_go() {
    let (_dir, db, theirs) = demo_db_held();
    let ask = || run(&db, "describe docs", MaxIterations::default(), &offline());

    let held = ask().iterations.remove(1);
    drop(theirs);
    let free = ask().iterations.remove(1);

    assert_eq!(
        (&*held.action, &*free.action),
        ("describe(docs)", "describe(docs)")
    );
    assert!(
        held.observation.contains("VELES-041"),
        "{}",
        held.observation
    );
    assert!(
        !free.observation.contains("VELES-041"),
        "{}",
        free.observation
    );
}
