//! The one place the CLI's integration tests start the `velesdb` binary.
//!
//! Outside CI the binary sends an update check to `velesdb.com` when it
//! starts; a test never reaches the network, so the launcher sets
//! `VELESDB_NO_UPDATE_CHECK=1`. It also drops `VELESDB_CONFIG`, so the
//! developer's own configuration is never read (a test that wants one sets
//! it again). The update-check wiring tests start the binary themselves,
//! against loopback endpoints. `scripts/tests/test_binary_tests_stay_offline.py`
//! refuses any other test file that starts it.

/// The `velesdb` binary as a test starts it, for a test that spawns it.
#[must_use]
pub fn velesdb_process() -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_velesdb"));
    command
        .env_remove("VELESDB_CONFIG")
        .env("VELESDB_NO_UPDATE_CHECK", "1");
    command
}

/// The `velesdb` binary as a test starts it, under `assert_cmd`.
#[must_use]
pub fn velesdb() -> assert_cmd::Command {
    assert_cmd::Command::from_std(velesdb_process())
}
