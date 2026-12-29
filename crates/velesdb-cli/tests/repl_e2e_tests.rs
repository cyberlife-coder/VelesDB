//! E2E tests for REPL commands against the `VelesDB` core.
//!
//! These tests validate that REPL dot-commands (`.sample`, `.browse`, `.nodes`,
//! `.export`, `.count`, `.stats`) work end-to-end for all three collection types:
//! Vector, Graph, and Metadata. Commands are piped via stdin to the `repl`
//! subcommand; the test asserts on the captured stdout.
//!
//! [`repl_run`] is a thin helper that pipes commands + `.quit` via stdin.

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;
use velesdb_core::{DistanceMetric, GraphEdge, GraphSchema, Point};

mod common;

// ============================================================================
// Helpers
// ============================================================================

fn velesdb_cmd() -> Command {
    common::velesdb()
}

/// Runs a sequence of REPL commands (one per line) against `db_path` and returns
/// the asserted output. Each command string should NOT include a trailing newline.
///
/// `.quit` is appended automatically.
fn repl_run(db_path: &std::path::Path, commands: &[&str]) -> assert_cmd::assert::Assert {
    let mut input = commands.join("\n");
    input.push_str("\n.quit\n");

    velesdb_cmd()
        .arg("repl")
        .arg(db_path)
        .write_stdin(input)
        .assert()
        .success()
}

/// Create a vector collection with a few points and return `(db_path, TempDir)`.
fn setup_vector(name: &str, dim: usize) -> (std::path::PathBuf, TempDir) {
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("db");
    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_vector_collection(name, dim, DistanceMetric::Cosine)
        .unwrap();
    let col = db.get_vector_collection(name).unwrap();
    for i in 1u64..=5 {
        #[allow(clippy::cast_precision_loss)]
        let vec: Vec<f32> = (0..dim).map(|j| (i as f32 + j as f32) / 100.0).collect();
        col.upsert(vec![Point {
            id: i,
            vector: vec,
            payload: Some(serde_json::json!({"label": format!("vec_{}", i)})),
            sparse_vectors: None,
        }])
        .unwrap();
    }
    drop(db);
    (db_path, temp)
}

/// Create a graph collection with edges and node payloads.
fn setup_graph(name: &str) -> (std::path::PathBuf, TempDir) {
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("db");
    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_graph_collection(name, GraphSchema::schemaless())
        .unwrap();
    let col = db.get_graph_collection(name).unwrap();
    for i in 1u64..=3 {
        // add_edge requires both endpoints to be stored nodes
        // (#1442) — store both nodes before creating the edge.
        col.upsert_node_payload(
            i * 10,
            &serde_json::json!({"name": format!("node_{}", i * 10)}),
        )
        .unwrap();
        col.upsert_node_payload(
            i * 10 + 1,
            &serde_json::json!({"name": format!("node_{}", i * 10 + 1)}),
        )
        .unwrap();
        let edge = GraphEdge::new(i, i * 10, i * 10 + 1, "LINKS").unwrap();
        col.add_edge(edge).unwrap();
    }
    col.flush().unwrap();
    drop(db);
    (db_path, temp)
}

/// Create a metadata-only collection with a few items.
fn setup_metadata(name: &str) -> (std::path::PathBuf, TempDir) {
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("db");
    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_metadata_collection(name).unwrap();
    let col = db.get_metadata_collection(name).unwrap();
    let points: Vec<Point> = (1u64..=5)
        .map(|i| Point::metadata_only(i, serde_json::json!({"title": format!("item_{}", i)})))
        .collect();
    col.upsert(points).unwrap();
    drop(db);
    (db_path, temp)
}

// ============================================================================
// .collections — lists all collection types
// ============================================================================

#[test]
fn test_repl_collections_lists_all_types() {
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("db");
    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_vector_collection("vecs", 4, DistanceMetric::Cosine)
        .unwrap();
    db.create_graph_collection("kg", GraphSchema::schemaless())
        .unwrap();
    db.create_metadata_collection("meta").unwrap();
    drop(db);

    repl_run(&db_path, &[".collections"])
        .stdout(predicate::str::contains("vecs"))
        .stdout(predicate::str::contains("kg"))
        .stdout(predicate::str::contains("meta"));
}

// ============================================================================
// .count
// ============================================================================

#[test]
fn test_repl_count_vector_collection() {
    let (db_path, _temp) = setup_vector("vecs", 8);
    repl_run(&db_path, &[".count vecs"]).stdout(predicate::str::contains("5"));
}

#[test]
fn test_repl_count_metadata_collection() {
    let (db_path, _temp) = setup_metadata("meta");
    repl_run(&db_path, &[".count meta"]).stdout(predicate::str::contains("5"));
}

// ============================================================================
// .sample — works for Vector, Graph, Metadata
// ============================================================================

#[test]
fn test_repl_sample_vector_shows_vector_column() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &[".sample vecs 3"])
        .stdout(predicate::str::contains("sample(s) from"))
        .stdout(predicate::str::contains("vector"));
}

#[test]
fn test_repl_sample_graph_no_vector_column() {
    let (db_path, _temp) = setup_graph("kg");
    let assert = repl_run(&db_path, &[".sample kg 5"]);
    // Should show nodes but NOT a "vector" column header
    assert
        .stdout(predicate::str::contains("sample(s) from").or(predicate::str::contains("node")))
        .stdout(predicate::str::contains("vector").not());
}

#[test]
fn test_repl_sample_metadata_no_vector_column() {
    let (db_path, _temp) = setup_metadata("meta");
    repl_run(&db_path, &[".sample meta 3"])
        .stdout(predicate::str::contains("sample(s) from"))
        .stdout(predicate::str::contains("vector").not());
}

#[test]
fn test_repl_sample_unknown_collection_returns_error() {
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("db");
    velesdb_core::Database::open(&db_path).unwrap();

    repl_run(&db_path, &[".sample nonexistent"])
        .stdout(predicate::str::contains("not found").or(predicate::str::contains("Error")));
}

// ============================================================================
// .browse — paginated display for all types
// ============================================================================

#[test]
fn test_repl_browse_vector_page1() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &[".browse vecs 1"])
        .stdout(predicate::str::contains("Page 1"))
        .stdout(predicate::str::contains("total records"));
}

#[test]
fn test_repl_browse_graph_shows_unique_nodes() {
    let (db_path, _temp) = setup_graph("kg");
    repl_run(&db_path, &[".browse kg 1"])
        .stdout(predicate::str::contains("Page 1"))
        .stdout(predicate::str::contains("unique nodes"));
}

#[test]
fn test_repl_browse_metadata_no_vector_column() {
    let (db_path, _temp) = setup_metadata("meta");
    repl_run(&db_path, &[".browse meta 1"])
        .stdout(predicate::str::contains("Page 1"))
        .stdout(predicate::str::contains("vector").not());
}

// ============================================================================
// .nodes — graph-specific paginated node browsing
// ============================================================================

#[test]
fn test_repl_nodes_graph_shows_header() {
    let (db_path, _temp) = setup_graph("kg");
    repl_run(&db_path, &[".nodes kg 1"])
        .stdout(predicate::str::contains("Nodes"))
        .stdout(predicate::str::contains("kg"));
}

#[test]
fn test_repl_nodes_graph_shows_node_ids() {
    let (db_path, _temp) = setup_graph("kg");
    // Edges: 10→11, 20→21, 30→31 — node IDs should appear
    repl_run(&db_path, &[".nodes kg"])
        .stdout(predicate::str::contains("10").or(predicate::str::contains("20")));
}

#[test]
fn test_repl_nodes_non_graph_returns_error() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &[".nodes vecs"])
        .stdout(predicate::str::contains("not found").or(predicate::str::contains("Error")));
}

// ============================================================================
// .export — Vector and Metadata; Graph returns informative error
// ============================================================================

#[test]
fn test_repl_export_vector_creates_file() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    let export_path = db_path.parent().unwrap().join("vecs_export.json");

    repl_run(
        &db_path,
        &[&format!(".export vecs {}", export_path.display())],
    )
    .stdout(predicate::str::contains("Exported"));

    // File should exist and be valid JSON
    let content = std::fs::read_to_string(&export_path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).expect("should be valid JSON");
    assert!(parsed.is_array());
    assert_eq!(parsed.as_array().unwrap().len(), 5);
}

#[test]
fn test_repl_export_metadata_no_vector_field() {
    let (db_path, _temp) = setup_metadata("meta");
    let export_path = db_path.parent().unwrap().join("meta_export.json");

    repl_run(
        &db_path,
        &[&format!(".export meta {}", export_path.display())],
    )
    .stdout(predicate::str::contains("Exported"));

    let content = std::fs::read_to_string(&export_path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).expect("should be valid JSON");
    let records = parsed.as_array().unwrap();
    assert_eq!(records.len(), 5);
    // No "vector" field in metadata export
    for record in records {
        assert!(
            record.get("vector").is_none(),
            "metadata export should not contain 'vector' field"
        );
        assert!(record.get("id").is_some());
    }
}

#[test]
fn test_repl_export_graph_returns_informative_error() {
    let (db_path, _temp) = setup_graph("kg");
    repl_run(&db_path, &[".export kg"])
        .stdout(predicate::str::contains("not supported").or(predicate::str::contains("Error")));
}

// ============================================================================
// .stats — shows collection-type-specific stats
// ============================================================================

#[test]
fn test_repl_stats_vector() {
    let (db_path, _temp) = setup_vector("vecs", 8);
    repl_run(&db_path, &[".stats vecs"])
        .stdout(predicate::str::contains("Vector"))
        .stdout(predicate::str::contains("Point Count"));
}

#[test]
fn test_repl_stats_graph() {
    let (db_path, _temp) = setup_graph("kg");
    repl_run(&db_path, &[".stats kg"])
        .stdout(predicate::str::contains("Graph"))
        .stdout(predicate::str::contains("Edge Count"));
}

#[test]
fn test_repl_stats_metadata() {
    let (db_path, _temp) = setup_metadata("meta");
    repl_run(&db_path, &[".stats meta"])
        .stdout(predicate::str::contains("Metadata"))
        .stdout(predicate::str::contains("Item Count"));
}

// ============================================================================
// .diagnostics — collection health snapshot
// ============================================================================

#[test]
fn test_repl_diagnostics_command() {
    let (db_path, _temp) = setup_vector("vecs", 8);
    repl_run(&db_path, &[".diagnostics vecs"])
        .stdout(predicate::str::contains("Diagnostics"))
        .stdout(predicate::str::contains("Search Ready"))
        .stdout(predicate::str::contains("Index Health"))
        .stdout(predicate::str::contains("Point Count"))
        .stdout(predicate::str::contains("5"));
}

#[test]
fn test_repl_diagnostics_unknown_collection_returns_error() {
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("db");
    velesdb_core::Database::open(&db_path).unwrap();

    repl_run(&db_path, &[".diagnostics nonexistent"])
        .stdout(predicate::str::contains("not found").or(predicate::str::contains("Error")));
}

// ============================================================================
// VelesQL via REPL stdin
// ============================================================================

#[test]
fn test_repl_velesql_select_vector() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    // REPL displays results in a table; "id" and "score" are always present columns
    repl_run(&db_path, &["SELECT * FROM vecs LIMIT 3"])
        .stdout(predicate::str::contains("id").and(predicate::str::contains("3 rows")));
}

#[test]
fn test_repl_velesql_select_metadata() {
    let (db_path, _temp) = setup_metadata("meta");
    repl_run(&db_path, &["SELECT * FROM meta LIMIT 5"])
        .stdout(predicate::str::contains("id").and(predicate::str::contains("rows")));
}

// ============================================================================
// .graph subcommands via REPL
// ============================================================================

#[test]
fn test_repl_graph_edges_command() {
    let (db_path, _temp) = setup_graph("kg");
    repl_run(&db_path, &[".graph edges kg"])
        .stdout(predicate::str::contains("LINKS").or(predicate::str::contains("edge")));
}

#[test]
fn test_repl_graph_degree_command() {
    let (db_path, _temp) = setup_graph("kg");
    // Node 10 has one outgoing edge (10→11)
    repl_run(&db_path, &[".graph degree kg 10"])
        .stdout(predicate::str::contains("Node Degree").or(predicate::str::contains("degree")));
}

// ============================================================================
// .schema and .describe
// ============================================================================

#[test]
fn test_repl_schema_vector() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &[".schema vecs"])
        .stdout(predicate::str::contains("Vector"))
        .stdout(predicate::str::contains("4").or(predicate::str::contains("dim")));
}

#[test]
fn test_repl_schema_graph() {
    let (db_path, _temp) = setup_graph("kg");
    repl_run(&db_path, &[".schema kg"]).stdout(predicate::str::contains("Graph"));
}

#[test]
fn test_repl_schema_metadata() {
    let (db_path, _temp) = setup_metadata("meta");
    repl_run(&db_path, &[".schema meta"]).stdout(predicate::str::contains("Metadata"));
}

// ============================================================================
// Multi-command session
// ============================================================================

#[test]
fn test_repl_multi_command_session() {
    let (db_path, _temp) = setup_vector("vecs", 4);

    // Send several commands in one session
    repl_run(
        &db_path,
        &[
            ".collections",
            ".count vecs",
            ".sample vecs 2",
            ".stats vecs",
        ],
    )
    .stdout(predicate::str::contains("vecs"))
    .stdout(predicate::str::contains("5"))
    .stdout(predicate::str::contains("Vector"));
}

// ============================================================================
// Cross-collection MATCH enrichment (@collection) via the REPL
// ============================================================================

/// Create a graph collection `catalog` whose `Warehouse` node cross-references a
/// metadata collection `pricing`, so a `@pricing`-annotated MATCH must enrich
/// results with `pricing` fields.
fn setup_cross_collection_enrichment() -> (std::path::PathBuf, TempDir) {
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("db");
    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_graph_collection("catalog", GraphSchema::schemaless())
        .unwrap();
    let gc = db.get_graph_collection("catalog").unwrap();
    gc.upsert_node_payload(
        1,
        &serde_json::json!({"_labels": ["Product"], "name": "Headphones"}),
    )
    .unwrap();
    gc.upsert_node_payload(
        2,
        &serde_json::json!({"_labels": ["Warehouse"], "name": "Paris HQ"}),
    )
    .unwrap();
    gc.add_edge(GraphEdge::new(1, 1, 2, "STORED_IN").unwrap())
        .unwrap();
    gc.flush().unwrap();
    db.create_metadata_collection("pricing").unwrap();
    let mc = db.get_metadata_collection("pricing").unwrap();
    mc.upsert(vec![Point::metadata_only(
        2,
        serde_json::json!({"price": 99.99, "stock": 50}),
    )])
    .unwrap();
    drop(db);
    (db_path, temp)
}

/// Regression test for the CLI `@collection` cross-collection MATCH.
///
/// Before the fix, the REPL routed every MATCH query to
/// `Collection::execute_query`, which cannot see other collections, so the
/// `@pricing` annotation was parsed but silently dropped. The query is now
/// routed through `Database::execute_query`, which resolves the annotation:
/// the `w` binding carries the `pricing` fields, and the `w.price` /
/// `w.stock` columns must render.
#[test]
fn test_repl_match_at_collection_enrichment() {
    let (db_path, _temp) = setup_cross_collection_enrichment();
    repl_run(
        &db_path,
        &[
            ".use catalog",
            "MATCH (p:Product)-[:STORED_IN]->(w:Warehouse@pricing) RETURN p, w LIMIT 10",
        ],
    )
    .stdout(predicate::str::contains("w.price"));
}

// ============================================================================
// Daily-driver meta commands (#2727): \history, \save, \load, \watch,
// \edit, \copy, CLI-subcommand aliases — all proven piped.
// ============================================================================

#[test]
fn test_repl_history_lists_typed_lines() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &[".collections", "\\history"])
        .stdout(predicate::str::contains("history").or(predicate::str::contains(".collections")));
}

#[test]
fn test_repl_save_and_load_script_roundtrip() {
    let (db_path, temp) = setup_vector("vecs", 4);
    let script = temp.path().join("query.sql");
    repl_run(
        &db_path,
        &[
            "SELECT * FROM vecs LIMIT 2",
            &format!("\\save {}", script.display()),
        ],
    )
    .stdout(predicate::str::contains("Saved"));
    let content = std::fs::read_to_string(&script).unwrap();
    assert!(content.contains("SELECT * FROM vecs LIMIT 2"));

    // \load runs the saved script — the query's rows come back.
    repl_run(&db_path, &[&format!("\\load {}", script.display())])
        .stdout(predicate::str::contains("2 rows"))
        .stdout(predicate::str::contains("Loaded 1 line(s)"));
}

#[test]
fn test_repl_save_result_writes_json() {
    let (db_path, temp) = setup_vector("vecs", 4);
    let out = temp.path().join("result.json");
    repl_run(
        &db_path,
        &[
            "SELECT * FROM vecs LIMIT 3",
            &format!("\\save --result {}", out.display()),
        ],
    )
    .stdout(predicate::str::contains("Saved"));
    let parsed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 3);
}

#[test]
fn test_repl_watch_reruns_last_query() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &["SELECT * FROM vecs LIMIT 2", "\\watch 0 2"])
        .stdout(predicate::str::contains("2 rows").count(3)); // 1 initial + 2 watches
}

#[test]
fn test_repl_edit_roundtrip_via_editor_env() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    let mut input = String::from("SELECT * FROM vecs LIMIT 2\n\\edit\n.quit\n");
    // EDITOR rewrites the scratch file to a different query — proves the
    // write -> edit -> read -> execute roundtrip without a real editor.
    velesdb_cmd()
        .arg("repl")
        .arg(&db_path)
        .env("EDITOR", "printf 'SELECT * FROM vecs LIMIT 4' >")
        .write_stdin(std::mem::take(&mut input))
        .assert()
        .success()
        .stdout(predicate::str::contains("4 rows"));
}

#[test]
fn test_repl_edit_errors_without_editor_or_query() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    velesdb_cmd()
        .arg("repl")
        .arg(&db_path)
        .env_remove("VISUAL")
        .env_remove("EDITOR")
        .write_stdin("\\edit\n.quit\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("No query to edit"));
}

#[test]
fn test_repl_copy_reports_clipboard_or_prints() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &["SELECT * FROM vecs LIMIT 2", "\\copy"])
        .stdout(predicate::str::contains("Copied").or(predicate::str::contains("vec_1")));
}

// ============================================================================
// CLI-subcommand aliases typed inside the REPL
// ============================================================================

#[test]
fn test_repl_cli_alias_collection_list() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &["collection list"]).stdout(predicate::str::contains("vecs"));
}

#[test]
fn test_repl_cli_alias_query_execute() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &["query execute \"SELECT * FROM vecs LIMIT 2\""])
        .stdout(predicate::str::contains("2 rows"));
}

#[test]
fn test_repl_cli_alias_unmappable_gives_hint() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &["data import ./x.jsonl", "license show"])
        .stdout(predicate::str::contains("CLI subcommand"))
        .stdout(predicate::str::contains("shell"));
}

#[test]
fn test_repl_cli_alias_velesql_unaffected() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    // A collection literally named like a CLI word still parses as VelesQL
    // when reached through SELECT — only a bare first word aliases.
    repl_run(&db_path, &["SELECT * FROM vecs LIMIT 1"]).stdout(predicate::str::contains("1 rows"));
}

// ============================================================================
// Multi-database attach (#2727 PR2): \attach, \databases, \connect, \detach
// ============================================================================

#[test]
fn test_repl_attach_connect_switches_database() {
    let (db_path1, _t1) = setup_vector("main_col", 4);
    let (db_path2, _t2) = setup_vector("aux_col", 4);

    repl_run(
        &db_path1,
        &[
            &format!("\\attach {} aux", db_path2.display()),
            "\\databases",
            "\\connect aux",
            ".collections",
            "\\connect main",
            ".collections",
        ],
    )
    .stdout(predicate::str::contains("Attached"))
    .stdout(predicate::str::contains("(active)"))
    .stdout(predicate::str::contains("aux_col"))
    .stdout(predicate::str::contains("main_col"));
}

#[test]
fn test_repl_detach_active_is_refused() {
    let (db_path, _temp) = setup_vector("vecs", 4);
    repl_run(&db_path, &["\\detach main"]).stdout(predicate::str::contains(
        "Cannot detach the active database",
    ));
}

// ============================================================================
// Collections another process has open
// ============================================================================

/// A REPL that is written to and read from as it runs.
struct LiveRepl {
    process: std::process::Child,
    said: std::io::BufReader<std::process::ChildStdout>,
}

impl LiveRepl {
    fn on(db_path: &std::path::Path) -> Self {
        let mut process = common::velesdb_process()
            .arg("repl")
            .arg(db_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let said = std::io::BufReader::new(process.stdout.take().unwrap());
        Self { process, said }
    }

    /// Runs `commands`, and returns what is said up to the line holding `last`.
    fn run(&mut self, commands: &str, last: &str) -> String {
        use std::io::{BufRead, Write};
        let input = self.process.stdin.as_mut().unwrap();
        input.write_all(commands.as_bytes()).unwrap();
        let mut said = String::new();
        while !said.contains(last) {
            let read = self.said.read_line(&mut said).unwrap();
            assert!(read > 0, "ended before '{last}': {said}");
        }
        said
    }

    /// Ends the REPL, and returns what it wrote on stderr.
    fn quit(mut self) -> String {
        self.run(".quit\n", "");
        let ended = self.process.wait_with_output().unwrap();
        String::from_utf8_lossy(&ended.stderr).into_owned()
    }
}

/// `.collections` and `.info` name on stderr what they leave out: a collection
/// another process has, shown once it is asked for after it is let go.
#[test]
fn the_lists_of_the_repl_leave_no_collection_out_in_silence() {
    for (command, last, open) in [
        (".collections\n.use\n", "No active collection", "- docs"),
        (".info\n.use\n", "No active collection", "Collections: 1"),
    ] {
        let (db_path, _temp) = setup_vector("docs", 4);
        let lock = std::fs::File::create(db_path.join("docs/collection.lock")).unwrap();
        lock.lock().unwrap();
        let mut repl = LiveRepl::on(&db_path);

        let held = repl.run(command, last);
        drop(lock);
        let free = repl.run(&format!(".count docs\n{command}"), last);
        let named = repl.quit();

        assert!(!held.contains(open), "{held}");
        assert!(free.contains(open), "{free}");
        let note = "Not open, not shown: docs";
        assert_eq!(named.matches(note).count(), 1, "{named}");
    }
}
