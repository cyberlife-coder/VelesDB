//! The command line as a contract: what the tool prints is what it parses, and
//! a flag is read by the command it is given to or refused.

use super::*;

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(args)
}

fn parsed(args: &[&str]) -> Cli {
    match parse(args) {
        Ok(cli) => cli,
        Err(err) => panic!("{args:?} must parse: {err}"),
    }
}

#[test]
fn test_the_commands_detect_prints_are_commands_the_parser_accepts() {
    let [dry_run, real_run] = next_step_commands(Path::new("migration.yaml"));

    let cli = match Cli::try_parse_from(&dry_run) {
        Ok(cli) => cli,
        Err(err) => panic!("the printed dry-run command is refused: {err}"),
    };
    assert!(cli.dry_run, "the printed dry-run command must ask for one");
    assert!(matches!(cli.command, Some(Commands::Run { .. })));
    assert_eq!(cli.refuse_unread_flags(), Ok(()));

    let cli = match Cli::try_parse_from(&real_run) {
        Ok(cli) => cli,
        Err(err) => panic!("the printed run command is refused: {err}"),
    };
    assert!(!cli.dry_run);
}

#[test]
fn test_the_printed_command_quotes_only_the_path() {
    let [dry_run, real_run] = next_step_commands(Path::new("my config.yaml"));
    assert_eq!(
        printable(&dry_run),
        "velesdb-migrate run --config \"my config.yaml\" --dry-run"
    );
    assert_eq!(
        printable(&real_run),
        "velesdb-migrate run --config \"my config.yaml\""
    );
}

#[test]
fn test_run_flags_are_read_on_either_side_of_the_subcommand() {
    for args in [
        [
            "velesdb-migrate",
            "--dry-run",
            "--batch-size",
            "50",
            "run",
            "--config",
            "m.yaml",
        ],
        [
            "velesdb-migrate",
            "run",
            "--config",
            "m.yaml",
            "--dry-run",
            "--batch-size",
            "50",
        ],
        [
            "velesdb-migrate",
            "run",
            "--dry-run",
            "--batch-size",
            "50",
            "--config",
            "m.yaml",
        ],
    ] {
        let cli = parsed(&args);
        assert_eq!(
            cli.overrides(),
            RunOverrides {
                dry_run: true,
                batch_size: Some(50),
            },
            "{args:?}"
        );
        assert_eq!(cli.refuse_unread_flags(), Ok(()), "{args:?}");
    }
}

#[test]
fn test_verbose_is_read_on_either_side_of_the_subcommand() {
    assert!(parsed(&["velesdb-migrate", "-v", "validate", "--config", "m.yaml"]).verbose);
    assert!(
        parsed(&[
            "velesdb-migrate",
            "validate",
            "--config",
            "m.yaml",
            "--verbose"
        ])
        .verbose
    );
}

#[test]
fn test_the_bare_config_form_still_runs_with_its_flags() {
    let cli = parsed(&["velesdb-migrate", "--config", "m.yaml", "--dry-run"]);
    assert!(cli.command.is_none());
    assert_eq!(cli.config.as_deref(), Some(Path::new("m.yaml")));
    assert!(cli.overrides().dry_run);
    assert_eq!(cli.refuse_unread_flags(), Ok(()));
}

#[test]
fn test_the_wizard_reads_both_run_flags() {
    for args in [
        [
            "velesdb-migrate",
            "wizard",
            "--dry-run",
            "--batch-size",
            "7",
        ],
        [
            "velesdb-migrate",
            "--dry-run",
            "--batch-size",
            "7",
            "wizard",
        ],
    ] {
        let cli = parsed(&args);
        assert_eq!(cli.refuse_unread_flags(), Ok(()), "{args:?}");
        assert_eq!(cli.overrides().batch_size, Some(7), "{args:?}");
    }
}

#[test]
fn test_a_command_that_runs_no_migration_refuses_the_run_flags() {
    let commands: [(&str, &[&str]); 4] = [
        ("validate", &["validate", "--config", "m.yaml"]),
        ("schema", &["schema", "--config", "m.yaml"]),
        ("init", &["init", "--source", "qdrant"]),
        (
            "detect",
            &[
                "detect", "--source", "qdrant", "--url", "http://h", "-n", "c",
            ],
        ),
    ];
    for (name, command) in commands {
        for flag in [&["--dry-run"][..], &["--batch-size", "10"][..]] {
            let before = [&["velesdb-migrate"][..], flag, command].concat();
            let after = [&["velesdb-migrate"][..], command, flag].concat();
            for args in [before, after] {
                let refusal = parsed(&args).refuse_unread_flags();
                let message = match refusal {
                    Err(message) => message,
                    Ok(()) => panic!("{args:?} accepts a flag `{name}` never reads"),
                };
                assert!(message.contains(flag[0]), "{message}");
                assert!(message.contains(&format!("`{name}`")), "{message}");
            }
        }
        let plain = [&["velesdb-migrate"][..], command].concat();
        assert_eq!(parsed(&plain).refuse_unread_flags(), Ok(()), "{name}");
    }
}

/// A batch of 0 rows is no batch: `--batch-size 0` is refused when the
/// command line is parsed, on every form that reads it, instead of reaching
/// a pipeline (`run` refused it only once its file loaded; the wizard never).
#[test]
fn test_a_batch_size_of_zero_is_refused_at_parse_time() {
    for args in [
        &[
            "velesdb-migrate",
            "run",
            "--config",
            "m.yaml",
            "--batch-size",
            "0",
        ][..],
        &["velesdb-migrate", "--batch-size", "0", "wizard"][..],
        &["velesdb-migrate", "wizard", "--batch-size", "0"][..],
        &["velesdb-migrate", "--config", "m.yaml", "--batch-size", "0"][..],
    ] {
        let Err(err) = parse(args) else {
            panic!("{args:?} must be refused");
        };
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ValueValidation,
            "{args:?}"
        );
        assert!(err.to_string().contains("--batch-size"), "{err}");
    }
}

/// The root `--config` is the bare form's: given with a subcommand, which
/// reads its own `--config` or none, it is refused rather than ignored.
#[test]
fn test_a_root_config_beside_a_subcommand_is_refused() {
    for (name, command) in [
        ("run", &["run", "--config", "b.yaml"][..]),
        ("validate", &["validate", "--config", "b.yaml"][..]),
        ("wizard", &["wizard"][..]),
        ("init", &["init", "--source", "qdrant"][..]),
    ] {
        let args = [&["velesdb-migrate", "--config", "a.yaml"][..], command].concat();
        let message = match parsed(&args).refuse_unread_flags() {
            Err(message) => message,
            Ok(()) => panic!("{args:?} accepts a root --config `{name}` never reads"),
        };
        assert!(message.contains("--config"), "{message}");
        assert!(message.contains(&format!("`{name}`")), "{message}");
    }
}
