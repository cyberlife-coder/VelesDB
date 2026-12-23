//! The per-user locations of a child process, pointed at a home of its own.
//!
//! Shared by the CLI's launcher (`crates/velesdb-cli/tests/common/mod.rs`) and
//! the update-check wiring tests (`isolate`), which include this file by path.

use std::path::Path;
use std::process::Command;

/// Points every per-user location a `velesdb` binary reads or writes (its
/// configuration and instance id, the REPL history, its caches) at `home`,
/// and drops `VELESDB_CONFIG`, so the child cannot read or write the
/// developer's own files. On Windows the binary asks the shell for its
/// known folders, which no variable redirects; CI runs these tests on Linux.
pub fn isolate_home(command: &mut Command, home: &Path) {
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local").join("share"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("APPDATA", home)
        .env("LOCALAPPDATA", home)
        .env_remove("VELESDB_CONFIG");
}
