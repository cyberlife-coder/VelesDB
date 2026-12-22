//! Every read of `NativeHnsw::layers` goes through `with_layers_read`, which
//! records `LockRank::Layers` for the lock-order checker: a bare
//! `layers.read()` anywhere else in the HNSW sources takes the lock unseen.

use std::path::{Path, PathBuf};

/// The one place a bare read of the layers is allowed: the accessor itself.
const ACCESSOR: &str = "native/graph/mod.rs";

/// Bare `layers.read()` calls in `source`, comments aside. Whitespace is
/// dropped first, so a call split across lines is still one call.
fn bare_layer_reads(source: &str) -> usize {
    let code: String = source
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    code.matches("layers.read()").count()
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("test: read the hnsw sources") {
        let path = entry.expect("test: dir entry").path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// `(path under index/hnsw, bare reads)` of each non-test source that has any.
fn bare_reads_in_the_hnsw_sources() -> Vec<(String, usize)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/index/hnsw");
    let mut files = Vec::new();
    rust_sources(&root, &mut files);
    let mut found: Vec<(String, usize)> = files
        .into_iter()
        .filter(|path| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            !(name.ends_with("_tests.rs") || name == "tests.rs")
        })
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).expect("test: read a source");
            let count = bare_layer_reads(&text);
            let rel = path.strip_prefix(&root).expect("test: under the root");
            let rel = rel.to_string_lossy().replace('\\', "/");
            (count > 0).then_some((rel, count))
        })
        .collect();
    found.sort();
    found
}

#[test]
fn only_the_accessor_reads_the_layers_bare() {
    assert_eq!(
        bare_reads_in_the_hnsw_sources(),
        vec![(ACCESSOR.to_owned(), 1)],
        "a read of `layers` bypasses `with_layers_read` and its lock rank"
    );
}

#[test]
fn the_scan_sees_a_split_call_and_skips_comments() {
    let split = "fn f(&self) { let n = self\n    .layers\n    .read()\n    .len(); }";
    assert_eq!(bare_layer_reads(split), 1);
    let quantized = "let layers = self.inner.layers.read();";
    assert_eq!(bare_layer_reads(quantized), 1);
    let commented = "// takes `layers.read()` afterwards\n/// see layers.read()";
    assert_eq!(bare_layer_reads(commented), 0);
    let accessor = "self.with_layers_read(|layers| layers.len())";
    assert_eq!(bare_layer_reads(accessor), 0);
}
