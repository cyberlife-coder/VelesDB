//! Unit tests for the CLI entry point (`main.rs`).
//!
//! Extracted from `main.rs` into a sibling `*_tests.rs` file per the project
//! test convention (tests live beside their module). `super` resolves to the
//! crate root, so the original imports are unchanged.

use super::*;
use cli_types::{MetricArg, StorageModeArg};
use velesdb_core::{DistanceMetric, StorageMode};

#[test]
fn test_commands_enum_size_below_threshold() {
    let size = std::mem::size_of::<Commands>();
    eprintln!("Commands enum size: {} bytes", size);
    // Sub-enum grouping should keep the enum well under 1 KB.
    assert!(
        size < 1024,
        "Commands enum is {} bytes, expected < 1024",
        size
    );
}

// =========================================================================
// Tests for MetricArg conversions
// =========================================================================

#[test]
fn test_metric_arg_cosine() {
    let metric: DistanceMetric = MetricArg::Cosine.into();
    assert_eq!(metric, DistanceMetric::Cosine);
}

#[test]
fn test_metric_arg_euclidean() {
    let metric: DistanceMetric = MetricArg::Euclidean.into();
    assert_eq!(metric, DistanceMetric::Euclidean);
}

#[test]
fn test_metric_arg_dot() {
    let metric: DistanceMetric = MetricArg::Dot.into();
    assert_eq!(metric, DistanceMetric::DotProduct);
}

#[test]
fn test_metric_arg_hamming() {
    let metric: DistanceMetric = MetricArg::Hamming.into();
    assert_eq!(metric, DistanceMetric::Hamming);
}

#[test]
fn test_metric_arg_jaccard() {
    let metric: DistanceMetric = MetricArg::Jaccard.into();
    assert_eq!(metric, DistanceMetric::Jaccard);
}

// =========================================================================
// Tests for StorageModeArg conversions (Phase 1.2)
// =========================================================================

#[test]
fn test_storage_mode_arg_full() {
    let mode: StorageMode = StorageModeArg::Full.into();
    assert_eq!(mode, StorageMode::Full);
}

#[test]
fn test_storage_mode_arg_sq8() {
    let mode: StorageMode = StorageModeArg::Sq8.into();
    assert_eq!(mode, StorageMode::SQ8);
}

#[test]
fn test_storage_mode_arg_binary() {
    let mode: StorageMode = StorageModeArg::Binary.into();
    assert_eq!(mode, StorageMode::Binary);
}

#[test]
fn test_storage_mode_arg_pq() {
    let mode: StorageMode = StorageModeArg::Pq.into();
    assert_eq!(mode, StorageMode::ProductQuantization);
}

#[test]
fn test_storage_mode_arg_rabitq() {
    let mode: StorageMode = StorageModeArg::Rabitq.into();
    assert_eq!(mode, StorageMode::RaBitQ);
}

#[test]
fn test_storage_mode_arg_default_is_full() {
    let mode = StorageModeArg::default();
    assert!(matches!(mode, StorageModeArg::Full));
}

// =========================================================================
// Optional-value boolean flags: --include-vectors / --progress must default
// to true, accept an explicit value, AND still work bare (regression guard
// against the SetTrue definition that made them un-disableable no-ops).
// =========================================================================

fn parse_export_include_vectors(args: &[&str]) -> bool {
    match Cli::try_parse_from(args)
        .expect("export args should parse")
        .command
    {
        Commands::Data {
            action: DataCommands::Export {
                include_vectors, ..
            },
        } => include_vectors,
        _ => panic!("expected `data export`"),
    }
}

fn parse_import_progress(args: &[&str]) -> bool {
    match Cli::try_parse_from(args)
        .expect("import args should parse")
        .command
    {
        Commands::Data {
            action: DataCommands::Import(args),
        } => args.progress,
        _ => panic!("expected `data import`"),
    }
}

#[test]
fn test_include_vectors_defaults_true() {
    assert!(parse_export_include_vectors(&[
        "velesdb", "data", "export", "db", "coll"
    ]));
}

#[test]
fn test_include_vectors_explicit_false_disables() {
    assert!(!parse_export_include_vectors(&[
        "velesdb",
        "data",
        "export",
        "db",
        "coll",
        "--include-vectors",
        "false",
    ]));
}

#[test]
fn test_include_vectors_bare_flag_stays_true() {
    assert!(parse_export_include_vectors(&[
        "velesdb",
        "data",
        "export",
        "db",
        "coll",
        "--include-vectors",
    ]));
}

#[test]
fn test_progress_defaults_true() {
    assert!(parse_import_progress(&[
        "velesdb", "data", "import", "f.jsonl", "-c", "coll"
    ]));
}

#[test]
fn test_progress_explicit_false_disables() {
    assert!(!parse_import_progress(&[
        "velesdb",
        "data",
        "import",
        "f.jsonl",
        "-c",
        "coll",
        "--progress",
        "false",
    ]));
}

// =========================================================================
// query execute --collection (parity backlog #18b): a bare MATCH in
// `query execute` must be able to pick a target collection, mirroring the
// REST /query collection body field.
// =========================================================================

fn parse_query_execute_collection(args: &[&str]) -> Option<String> {
    match Cli::try_parse_from(args)
        .expect("query execute args should parse")
        .command
    {
        Commands::QueryCmd {
            action: QueryCommands::Execute { collection, .. },
        } => collection,
        _ => panic!("expected `query execute`"),
    }
}

#[test]
fn test_query_execute_collection_defaults_none() {
    assert_eq!(
        parse_query_execute_collection(&["velesdb", "query", "execute", "db", "SELECT * FROM t"]),
        None
    );
}

#[test]
fn test_query_execute_collection_flag() {
    assert_eq!(
        parse_query_execute_collection(&[
            "velesdb",
            "query",
            "execute",
            "db",
            "MATCH (a)-[:KNOWS]->(b) RETURN a, b LIMIT 10",
            "--collection",
            "g",
        ]),
        Some("g".to_string())
    );
}

#[cfg(feature = "update-check")]
#[test]
fn test_update_check_plan_reads_the_config_file_and_names_the_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("velesdb.toml");
    std::fs::write(&path, "[update_check]\nenabled = false\n").expect("write config");

    let (config, context) = update_check_plan(Some(&path));

    assert!(
        !config.enabled,
        "the file's enabled = false must reach the check"
    );
    assert_eq!(context.entry(), "cli");
    assert_eq!(context.edition(), "core");
    assert_eq!(
        context.data_dir(),
        None,
        "no data directory is known at start-up"
    );
}

// =========================================================================
// `velesdb agent --max-iterations / --save`
// =========================================================================

fn parse_agent(args: &[&str]) -> Result<(agent::MaxIterations, Option<PathBuf>), clap::Error> {
    match Cli::try_parse_from(args)?.command {
        Commands::Agent {
            max_iterations,
            save,
            ..
        } => Ok((max_iterations, save)),
        _ => panic!("expected `agent`"),
    }
}

#[test]
fn test_agent_max_iterations_defaults_and_parses_within_range() {
    let (max, save) = parse_agent(&["velesdb", "agent", "./db", "hi"]).expect("parse");
    assert_eq!(max, agent::MaxIterations::default());
    assert!(save.is_none());
    let (max, save) = parse_agent(&[
        "velesdb",
        "agent",
        "./db",
        "--max-iterations",
        "3",
        "--save",
        "t.json",
        "hi",
    ])
    .expect("parse");
    assert_eq!(max.get(), 3);
    assert_eq!(save, Some(PathBuf::from("t.json")));
}

#[test]
fn test_agent_max_iterations_out_of_range_is_a_usage_error() {
    for bad in ["0", "33", "x"] {
        let err = parse_agent(&["velesdb", "agent", "./db", "--max-iterations", bad, "hi"])
            .expect_err("out-of-range cap accepted");
        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation, "{bad}");
    }
}

#[test]
fn test_agent_max_iterations_help_names_the_real_limit() {
    use clap::CommandFactory;
    let cmd = Cli::command();
    let help = cmd
        .find_subcommand("agent")
        .and_then(|a| a.get_arguments().find(|x| x.get_id() == "max_iterations"))
        .and_then(|x| x.get_help())
        .map(ToString::to_string)
        .expect("--max-iterations help");
    assert!(
        help.contains(&format!("1..={}", agent::MaxIterations::LIMIT)),
        "help {help:?} drifted from MaxIterations::LIMIT"
    );
}

// =============================================================================
// Help texts name flags and values that exist
// =============================================================================

/// Every argument of the CLI, with the path of the command that takes it.
fn every_argument(command: &clap::Command, path: &str, out: &mut Vec<(String, clap::Arg)>) {
    let path = format!("{path} {}", command.get_name());
    for arg in command.get_arguments() {
        out.push((path.clone(), arg.clone()));
    }
    for sub in command.get_subcommands() {
        every_argument(sub, &path, out);
    }
}

fn help_of(arg: &clap::Arg) -> String {
    arg.get_help().map(ToString::to_string).unwrap_or_default()
}

/// `data export --format` said the format was inferred from `--output`,
/// which is the global output-format flag: the file flag is `--output-file`.
#[test]
fn test_data_export_format_help_names_the_output_file_flag() {
    use clap::CommandFactory;
    let mut args = Vec::new();
    every_argument(&Cli::command(), "", &mut args);
    let (_, format) = args
        .iter()
        .find(|(path, arg)| path.ends_with("data export") && arg.get_id() == "format")
        .expect("data export takes --format");
    let help = help_of(format);
    assert!(help.contains("`--output-file`"), "{help}");
    assert!(!help.contains("`--output`"), "{help}");
}

/// A storage-mode help text never restates a subset of the modes: the list a
/// reader sees is the one clap derives from `StorageModeArg`.
#[test]
fn test_storage_mode_help_never_restates_a_partial_mode_list() {
    use clap::{CommandFactory, ValueEnum};
    let modes: Vec<String> = StorageModeArg::value_variants()
        .iter()
        .filter_map(clap::ValueEnum::to_possible_value)
        .map(|v| v.get_name().to_string())
        .collect();
    let mut args = Vec::new();
    every_argument(&Cli::command(), "", &mut args);
    let storage: Vec<_> = args
        .iter()
        .filter(|(_, arg)| arg.get_id() == "storage_mode" || arg.get_id() == "storage")
        .collect();
    assert!(storage.len() >= 2, "the commands that take a storage mode");
    for (path, arg) in storage {
        let help = help_of(arg).to_lowercase();
        for mode in modes.iter().filter(|mode| mode.as_str() != "full") {
            assert!(!help.contains(mode.as_str()), "{path}: {help}");
        }
    }
}
