//! The one place the CLI's integration tests start the `velesdb` binary.
//!
//! Cargo runs every test with `VELESDB_NO_UPDATE_CHECK=1` (the `[env]` table
//! of `.cargo/config.toml`), so the binary makes no update check;
//! `scripts/tests/test_binary_tests_stay_offline.py` holds that. The launcher
//! gives the binary a home of its own under cargo's scratch directory for
//! integration tests and drops `VELESDB_CONFIG`, so the REPL history, the
//! configuration and the instance id never touch the developer's home (a test
//! that wants a configuration sets it again). The update-check wiring tests
//! start the binary themselves, against loopback endpoints.

#[path = "../../../velesdb-server/tests/update_check_support/home.rs"]
mod home;

use std::path::PathBuf;

/// The home the launched binary sees: one per crate, under the scratch
/// directory cargo gives integration tests. Its data directory exists, so
/// the REPL history is written there rather than dropped.
#[must_use]
pub fn scratch_home() -> PathBuf {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("velesdb-cli-home");
    std::fs::create_dir_all(home.join(".local").join("share")).expect("create the launcher's home");
    home
}

/// The `velesdb` binary as a test starts it, for a test that spawns it.
#[must_use]
pub fn velesdb_process() -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_velesdb"));
    home::isolate_home(&mut command, &scratch_home());
    command
}

/// The `velesdb` binary as a test starts it, under `assert_cmd`.
#[must_use]
pub fn velesdb() -> assert_cmd::Command {
    assert_cmd::Command::from_std(velesdb_process())
}
