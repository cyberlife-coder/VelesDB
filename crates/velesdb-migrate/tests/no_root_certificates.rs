//! The binary on a system without root certificates, as a minimal container
//! is: a source at an `http://` address needs none.

#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn an_http_source_is_asked_without_root_certificates() {
    let home = tempfile::tempdir().expect("tempdir");
    let ran = Command::new(env!("CARGO_BIN_EXE_velesdb-migrate"))
        .args(["detect", "--source", "qdrant", "--collection", "docs"])
        .args(["--url", "http://127.0.0.1:1"])
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("VELESDB_MIGRATE_ALLOW_PRIVATE_NETWORKS", "1")
        .env("SSL_CERT_FILE", "/dev/null")
        .env("SSL_CERT_DIR", "/dev/null")
        .output()
        .expect("run velesdb-migrate");

    let told = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(ran.status.code(), Some(1), "{told}");
    assert!(told.contains("http://127.0.0.1:1"), "{told}");
}
