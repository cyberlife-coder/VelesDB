//! CLI Integration Tests (EPIC-041 US-002)
//!
//! Tests for `VelesDB` CLI commands using `assert_cmd`.

use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;

mod common;

/// Get the CLI binary command
fn velesdb_cmd() -> Command {
    common::velesdb()
}

// =============================================================================
// Help & Version Tests
// =============================================================================

#[test]
fn test_help_displays_usage() {
    velesdb_cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("VelesDB CLI"))
        .stdout(predicate::str::contains("Usage:"));
}

#[test]
fn test_version_displays_version() {
    velesdb_cmd()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("velesdb"));
}

#[test]
fn test_invalid_command_shows_error() {
    velesdb_cmd()
        .arg("invalid_command_xyz")
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

// =============================================================================
// Info Command Tests
// =============================================================================

#[test]
fn test_info_on_new_database() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .arg("info")
        .arg(&db_path)
        .assert()
        .success()
        .stdout(predicate::str::contains("VelesDB Database"));
}

#[test]
fn test_info_help() {
    velesdb_cmd()
        .arg("info")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("database"));
}

// =============================================================================
// Collection List Command Tests
// =============================================================================

#[test]
fn test_list_empty_database() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["collection", "list"])
        .arg(&db_path)
        .assert()
        .success()
        .stdout(predicate::str::contains("Collections"));
}

#[test]
fn test_list_json_format() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["collection", "list"])
        .arg(&db_path)
        .arg("--format")
        .arg("json")
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"^\s*\[\s*\]\s*$").unwrap());
}

// =============================================================================
// Collection Show Command Tests
// =============================================================================

#[test]
fn test_show_nonexistent_collection() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["collection", "show"])
        .arg(&db_path)
        .arg("nonexistent_collection")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

// =============================================================================
// Create Metadata Collection Tests
// =============================================================================

#[test]
fn test_create_metadata_collection() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["collection", "create-metadata"])
        .arg(&db_path)
        .arg("test_metadata")
        .assert()
        .success()
        .stdout(predicate::str::contains("created"));
}

#[test]
fn test_create_metadata_collection_then_list() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["collection", "create-metadata"])
        .arg(&db_path)
        .arg("my_collection")
        .assert()
        .success()
        .stdout(predicate::str::contains("created"));

    velesdb_cmd()
        .args(["collection", "list"])
        .arg(&db_path)
        .assert()
        .success()
        .stdout(predicate::str::contains("my_collection"));
}

// =============================================================================
// Data Get Command Tests
// =============================================================================

#[test]
fn test_get_nonexistent_collection() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["data", "get"])
        .arg(&db_path)
        .arg("nonexistent_col")
        .arg("1")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn test_get_format_option() {
    velesdb_cmd()
        .args(["data", "get", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("format"));
}

// =============================================================================
// Shell Completions Tests
// =============================================================================

#[test]
fn test_completions_bash() {
    velesdb_cmd()
        .arg("completions")
        .arg("bash")
        .assert()
        .success()
        .stdout(predicate::str::contains("_velesdb"));
}

#[test]
fn test_completions_zsh() {
    velesdb_cmd()
        .arg("completions")
        .arg("zsh")
        .assert()
        .success()
        .stdout(predicate::str::contains("velesdb"));
}

#[test]
fn test_completions_powershell() {
    velesdb_cmd()
        .arg("completions")
        .arg("powershell")
        .assert()
        .success()
        .stdout(predicate::str::contains("velesdb"));
}

#[test]
fn test_completions_fish() {
    velesdb_cmd()
        .arg("completions")
        .arg("fish")
        .assert()
        .success()
        .stdout(predicate::str::contains("velesdb"));
}

// =============================================================================
// License Command Tests
// =============================================================================

#[test]
fn test_license_show_no_license() {
    velesdb_cmd()
        .arg("license")
        .arg("show")
        .assert()
        .failure()
        .stdout(predicate::str::contains("No license").or(predicate::str::contains("license")));
}

#[test]
fn test_license_verify_invalid_key() {
    velesdb_cmd()
        .arg("license")
        .arg("verify")
        .arg("invalid_key")
        .arg("--public-key")
        .arg("MCowBQYDK2VwAyEAtest")
        .assert()
        .failure();
}

// =============================================================================
// Data Import Command Tests
// =============================================================================

#[test]
fn test_import_nonexistent_file() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["data", "import"])
        .arg("/nonexistent/file.jsonl")
        .arg("--database")
        .arg(&db_path)
        .arg("--collection")
        .arg("test")
        .assert()
        .failure();
}

#[test]
fn test_import_unsupported_format() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    let data_file = temp_dir.path().join("data.xyz");
    fs::create_dir_all(&db_path).unwrap();
    fs::write(&data_file, "test data").unwrap();

    velesdb_cmd()
        .args(["data", "import"])
        .arg(&data_file)
        .arg("--database")
        .arg(&db_path)
        .arg("--collection")
        .arg("test")
        .assert()
        .failure()
        .stderr(predicate::str::contains("Unsupported file format"));
}

#[test]
fn test_import_help() {
    velesdb_cmd()
        .args(["data", "import", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("collection"))
        .stdout(predicate::str::contains("dimension"));
}

// =============================================================================
// Data Export Command Tests
// =============================================================================

#[test]
fn test_export_nonexistent_collection() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["data", "export"])
        .arg(&db_path)
        .arg("nonexistent_collection")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

// =============================================================================
// Query Command Tests
// =============================================================================

#[test]
fn test_query_nonexistent_database() {
    velesdb_cmd()
        .args(["query", "execute"])
        .arg("/nonexistent/path")
        .arg("SELECT * FROM test LIMIT 1")
        .assert()
        .failure();
}

/// A query core refuses (an unbound `$name`, VELES-038) exits 5, as the
/// exit-code table documents, through the real `query execute` path.
#[test]
fn test_query_execute_exits_5_on_a_query_refusal() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();
    velesdb_cmd()
        .args(["collection", "create-metadata"])
        .arg(&db_path)
        .arg("tags")
        .assert()
        .success();

    velesdb_cmd()
        .args(["query", "execute"])
        .arg(&db_path)
        .arg("DELETE FROM tags WHERE name = $nope")
        .assert()
        .code(5)
        .stderr(predicate::str::contains("VELES-038"));
}

// =============================================================================
// Query Search (MultiSearch) Command Tests
// =============================================================================

#[test]
fn test_multisearch_help() {
    velesdb_cmd()
        .args(["query", "search", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("vectors"))
        .stdout(predicate::str::contains("strategy"));
}

#[test]
fn test_multisearch_nonexistent_collection() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .args(["query", "search"])
        .arg(&db_path)
        .arg("nonexistent")
        .arg("[[0.1, 0.2]]")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

// =============================================================================
// Graph Command Tests
// =============================================================================

#[test]
fn test_graph_help() {
    velesdb_cmd()
        .arg("graph")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Graph operations"));
}

// =============================================================================
// Phase 2: Typed Collection Display Tests
// =============================================================================

#[test]
fn test_info_shows_vector_type_label() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    // Create a vector collection via the core API
    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_vector_collection("docs", 128, velesdb_core::DistanceMetric::Cosine)
        .unwrap();
    drop(db);

    velesdb_cmd()
        .arg("info")
        .arg(&db_path)
        .assert()
        .success()
        .stdout(predicate::str::contains("[Vector]"));
}

#[test]
fn test_info_shows_graph_type_label() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_graph_collection("knowledge", velesdb_core::GraphSchema::schemaless())
        .unwrap();
    drop(db);

    velesdb_cmd()
        .arg("info")
        .arg(&db_path)
        .assert()
        .success()
        .stdout(predicate::str::contains("[Graph]"));
}

#[test]
fn test_info_shows_metadata_type_label() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_metadata_collection("catalog").unwrap();
    drop(db);

    velesdb_cmd()
        .arg("info")
        .arg(&db_path)
        .assert()
        .success()
        .stdout(predicate::str::contains("[Metadata]"));
}

#[test]
fn test_list_json_shows_type_field() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_vector_collection("vectors", 64, velesdb_core::DistanceMetric::Euclidean)
        .unwrap();
    drop(db);

    velesdb_cmd()
        .args(["collection", "list"])
        .arg(&db_path)
        .arg("--format")
        .arg("json")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"type\": \"Vector\""));
}

#[test]
fn test_show_vector_collection_shows_type() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_vector_collection("docs", 128, velesdb_core::DistanceMetric::Cosine)
        .unwrap();
    drop(db);

    velesdb_cmd()
        .args(["collection", "show"])
        .arg(&db_path)
        .arg("docs")
        .assert()
        .success()
        .stdout(predicate::str::contains("Vector"));
}

#[test]
fn test_show_graph_collection_shows_type() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_graph_collection("kg", velesdb_core::GraphSchema::schemaless())
        .unwrap();
    drop(db);

    velesdb_cmd()
        .args(["collection", "show"])
        .arg(&db_path)
        .arg("kg")
        .assert()
        .success()
        .stdout(predicate::str::contains("Graph"));
}

#[test]
fn test_show_metadata_collection_shows_type() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_metadata_collection("products").unwrap();
    drop(db);

    velesdb_cmd()
        .args(["collection", "show"])
        .arg(&db_path)
        .arg("products")
        .assert()
        .success()
        .stdout(predicate::str::contains("Metadata"));
}

#[test]
fn test_export_rejects_graph_collection() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");

    let db = velesdb_core::Database::open(&db_path).unwrap();
    db.create_graph_collection("kg", velesdb_core::GraphSchema::schemaless())
        .unwrap();
    drop(db);

    velesdb_cmd()
        .args(["data", "export"])
        .arg(&db_path)
        .arg("kg")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

// =============================================================================
// REPL Command Tests (limited - can't test interactive mode)
// =============================================================================

#[test]
fn test_repl_help() {
    velesdb_cmd()
        .arg("repl")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("REPL"));
}

// =============================================================================
// Global `--config` Flag Tests (issue #1549)
//
// `--config`/`VELESDB_CONFIG` loads the core `VelesConfig` (search/HNSW/
// storage/limits/WAL batching) and opens the database with
// `Database::open_with_config` instead of silently applying core defaults.
// Semantics: fail-fast on a missing/invalid explicit path (never a silent
// fallback), and the loaded values must be *enforced*, not just parsed.
// =============================================================================

#[test]
fn test_global_config_flag_documented_in_help() {
    velesdb_cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("--config"));
}

#[test]
fn test_config_missing_explicit_path_fails_fast() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .arg("--config")
        .arg("/nonexistent/velesdb-issue-1549.toml")
        .arg("info")
        .arg(&db_path)
        .assert()
        .failure()
        .stderr(predicate::str::contains("config file not found"));
}

#[test]
fn test_config_invalid_value_fails_fast_with_typed_error() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();
    let config_path = temp_dir.path().join("velesdb.toml");
    // max_collections = 0 is out of range — must surface the core
    // ConfigError, not silently fall back to the default.
    fs::write(&config_path, "[limits]\nmax_collections = 0\n").unwrap();

    velesdb_cmd()
        .arg("--config")
        .arg(&config_path)
        .arg("info")
        .arg(&db_path)
        .assert()
        .failure()
        .stderr(predicate::str::contains("limits.max_collections"));
}

#[test]
fn test_config_custom_toml_limit_is_enforced_end_to_end() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();
    let config_path = temp_dir.path().join("velesdb.toml");
    fs::write(&config_path, "[limits]\nmax_collections = 1\n").unwrap();

    // First collection is within the configured cap.
    velesdb_cmd()
        .arg("--config")
        .arg(&config_path)
        .args(["collection", "create"])
        .arg(&db_path)
        .arg("first")
        .args(["--dimension", "4"])
        .assert()
        .success();

    // Second collection proves the limit is actually enforced by the
    // running database, not just parsed from the TOML.
    velesdb_cmd()
        .arg("--config")
        .arg(&config_path)
        .args(["collection", "create"])
        .arg(&db_path)
        .arg("second")
        .args(["--dimension", "4"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("max_collections"));
}

#[test]
fn test_invalid_velesdb_toml_in_cwd_fails_and_config_flag_overrides_it() {
    // No `--config`: the CLI reads `./velesdb.toml` like velesdb-server does
    // (#2400), so a broken one must fail every command that opens a database
    // until it is fixed, or until `--config` points elsewhere.
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();
    fs::write(
        temp_dir.path().join("velesdb.toml"),
        "[limits]\nmax_collections = 0\n",
    )
    .unwrap();
    let ok_path = temp_dir.path().join("ok.toml");
    fs::write(&ok_path, "[limits]\nmax_collections = 4\n").unwrap();

    velesdb_cmd()
        .current_dir(temp_dir.path())
        .arg("info")
        .arg(&db_path)
        .assert()
        .failure()
        .stderr(predicate::str::contains("limits.max_collections"))
        .stderr(predicate::str::contains("working directory"))
        .stderr(predicate::str::contains("--config <file>"));

    velesdb_cmd()
        .current_dir(temp_dir.path())
        .arg("--config")
        .arg(&ok_path)
        .arg("info")
        .arg(&db_path)
        .assert()
        .success();
}

#[test]
fn test_velesdb_toml_in_cwd_limit_is_enforced_without_config_flag() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();
    // A velesdb-server style file: `[server]` is ignored, `[limits]` applies.
    fs::write(
        temp_dir.path().join("velesdb.toml"),
        "[server]\nport = 443\n\n[limits]\nmax_collections = 1\n",
    )
    .unwrap();

    for (name, expect_ok) in [("first", true), ("second", false)] {
        let assert = velesdb_cmd()
            .current_dir(temp_dir.path())
            .args(["collection", "create"])
            .arg(&db_path)
            .arg(name)
            .args(["--dimension", "4"])
            .assert();
        if expect_ok {
            assert.success();
        } else {
            assert
                .failure()
                .stderr(predicate::str::contains("max_collections"));
        }
    }
}

/// With no `--config` and no `./velesdb.toml`, the `VELESDB_*` engine
/// variables still apply, as CONFIGURATION.md says — the same single path
/// `velesdb-server` takes (`VelesConfig::load_engine_only_from_env`). The
/// CLI used to open the database on bare defaults there, so this cap did
/// nothing.
#[test]
fn test_engine_variables_apply_without_any_config_file() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();
    assert!(!temp_dir.path().join("velesdb.toml").exists());

    for (name, expect_ok) in [("first", true), ("second", false)] {
        let assert = velesdb_cmd()
            .current_dir(temp_dir.path())
            .env_remove("VELESDB_CONFIG")
            .env("VELESDB_LIMITS_MAX_COLLECTIONS", "1")
            .args(["collection", "create"])
            .arg(&db_path)
            .arg(name)
            .args(["--dimension", "4"])
            .assert();
        if expect_ok {
            assert.success();
        } else {
            assert
                .failure()
                .stderr(predicate::str::contains("max_collections"));
        }
    }
}

#[test]
fn test_config_flag_works_after_subcommand_too() {
    // `global = true` in clap means `--config` is accepted both before and
    // after the subcommand — verify the latter position also works.
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_db");
    fs::create_dir_all(&db_path).unwrap();

    velesdb_cmd()
        .arg("info")
        .arg(&db_path)
        .arg("--config")
        .arg("/nonexistent/velesdb-issue-1549.toml")
        .assert()
        .failure()
        .stderr(predicate::str::contains("config file not found"));
}

// =============================================================================
// What a launched binary inherits
// =============================================================================

/// Cargo starts every test with the update check off: the `[env]` table of
/// `.cargo/config.toml` forces `VELESDB_NO_UPDATE_CHECK=1`, and every binary a
/// test starts inherits it, whatever the shape of the launch.
#[test]
fn test_cargo_runs_every_test_with_the_update_check_off() {
    assert_eq!(
        std::env::var("VELESDB_NO_UPDATE_CHECK").as_deref(),
        Ok("1"),
        "run the tests through cargo: .cargo/config.toml [env] turns the update check off"
    );
}

/// The per-user data directory a REPL started with `env` writes its history to.
#[cfg(target_os = "linux")]
fn history_under(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    let data = env("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| env("HOME").map(|home| std::path::PathBuf::from(home).join(".local/share")))?;
    Some(data.join(".velesdb_history"))
}

/// The launcher gives the binary a home of its own (r8 L5): the REPL history
/// lands there, and nothing is written to the home the tests run with.
#[cfg(target_os = "linux")]
#[test]
fn test_the_launcher_keeps_the_repl_history_out_of_the_real_home() {
    let scratch = common::scratch_home();
    let real = history_under(&|name| std::env::var_os(name)).expect("the tests run with a HOME");
    let before = fs::metadata(&real)
        .ok()
        .map(|m| (m.len(), m.modified().ok()));
    let temp_dir = TempDir::new().unwrap();
    velesdb_cmd()
        .arg("repl")
        .arg(temp_dir.path().join("db"))
        .write_stdin(".help\n.quit\n")
        .assert()
        .success();
    assert_eq!(
        fs::metadata(&real)
            .ok()
            .map(|m| (m.len(), m.modified().ok())),
        before,
        "the REPL wrote {}",
        real.display()
    );
    assert!(
        scratch.join(".local/share/.velesdb_history").is_file(),
        "no history under the launcher's home {}",
        scratch.display()
    );
}

/// A local model at an `http://` address is asked on a system without root
/// certificates, as a minimal container is.
#[test]
#[cfg(target_os = "linux")]
fn test_agent_asks_an_http_model_without_root_certificates() {
    let dir = TempDir::new().expect("tempdir");
    velesdb_cmd()
        .arg("agent")
        .arg(dir.path())
        .args(["what", "collections", "exist"])
        .env("VELESDB_AGENT_URL", "http://127.0.0.1:1")
        .env("SSL_CERT_FILE", "/dev/null")
        .env("SSL_CERT_DIR", "/dev/null")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "no LLM reachable at http://127.0.0.1:1",
        ));
}
