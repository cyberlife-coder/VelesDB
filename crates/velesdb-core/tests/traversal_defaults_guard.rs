//! Guard: a traversal's default depth and result limit have one owner,
//! core's `collection::graph::{DEFAULT_MAX_DEPTH, DEFAULT_TRAVERSAL_LIMIT}`
//! (`TraversalConfig::default`, `StreamingConfig::default`).
//!
//! Each surface that fills a missing `max_depth` or `limit` used to write
//! `3` and `100` itself — the Python `GraphCollection` traversals,
//! `StreamingConfig` and `GraphStore.traverse_bfs`, the CLI's
//! `.graph traverse`, core's cost model — so a
//! change of core's default reached some of them and not others. This test
//! fails when a crate's source falls back to a literal next to a
//! `max_depth` again, outside core's definition.

use std::fs;
use std::path::{Path, PathBuf};

/// The literals the traversal defaults were copied as.
const COPIED_DEFAULTS: [&str; 2] = ["unwrap_or(3)", "unwrap_or(100)"];

/// How many lines around a fallback still belong to the same statement or
/// struct literal: `let max_depth = ...` then `let limit = ...`, or a
/// `StreamingConfig` built a line before its `max_depth` is read.
const WINDOW: usize = 6;

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Every non-test `.rs` file under `dir`: a test may spell a default out
/// to pin it.
fn sources(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("test: directory entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !matches!(name, "tests" | "target" | "benches" | "examples") {
                out.extend(sources(&path));
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
    out
}

/// Whether `line` builds a traversal `StreamingConfig` from a literal depth
/// (its first argument): `StreamingConfig::new(3, 10_000, ...)`.
fn builds_from_a_literal_depth(line: &str) -> bool {
    line.split("StreamingConfig::new(")
        .skip(1)
        .any(|args| args.trim_start().starts_with(|c: char| c.is_ascii_digit()))
}

/// The lines of `text` that fall back to a copied default for a traversal:
/// a literal `unwrap_or(3)` / `unwrap_or(100)`, or a `StreamingConfig` built
/// from a literal depth, within [`WINDOW`] lines of a `max_depth`; or a pyo3
/// signature defaulting `max_depth` to a number.
fn copied_defaults(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let near_a_depth = || {
            lines[i.saturating_sub(WINDOW)..(i + WINDOW + 1).min(lines.len())]
                .iter()
                .any(|l| l.contains("max_depth"))
        };
        let literal =
            COPIED_DEFAULTS.iter().any(|d| line.contains(d)) || builds_from_a_literal_depth(line);
        let fallback = literal && near_a_depth();
        let signature = line.contains("signature")
            && line.split("max_depth").skip(1).any(|rest| {
                rest.trim_start()
                    .strip_prefix('=')
                    .is_some_and(|v| v.trim_start().starts_with(|c: char| c.is_ascii_digit()))
            });
        if fallback || signature {
            found.push((i + 1, line.trim().to_string()));
        }
    }
    found
}

#[test]
fn the_guard_sees_each_form_a_default_was_copied_in() {
    for copied in [
        "        max_depth: max_depth.unwrap_or(3),\n        limit: limit.unwrap_or(100),",
        "    let max_depth: u32 = parse_flag(parts, \"--depth\")\n        .and_then(|s| s.parse().ok())\n        .unwrap_or(3);",
        "    #[pyo3(signature = (max_depth=3, max_visited=10000))]",
        "    #[pyo3(signature = (max_depth = 3))]",
        "        let config = config.unwrap_or_else(|| StreamingConfig::new(3, 10_000, None));\n        let core = CoreTraversalConfig {\n            max_depth: config.max_depth,",
    ] {
        assert!(!copied_defaults(copied).is_empty(), "{copied}");
    }
    for read in [
        "        max_depth: max_depth.unwrap_or(defaults.max_depth),",
        "    #[pyo3(signature = (max_depth=None, max_visited=10000))]",
        "    let depth_reached = results.iter().map(|r| r.depth).max().unwrap_or(0);",
        "        let config = config.unwrap_or_else(|| StreamingConfig::new(None, 10_000, None));\n            max_depth: config.max_depth,",
        "    velesdb_core::StreamingConfig::new(\n        request.buffer_size.unwrap_or(base.buffer_size),",
    ] {
        assert!(copied_defaults(read).is_empty(), "{read}");
    }
}

#[test]
fn no_crate_copies_the_traversal_defaults() {
    let mut offenders = Vec::new();
    for path in sources(&crates_dir()) {
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for (line, code) in copied_defaults(&text) {
            offenders.push(format!("{}:{line}: {code}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "a traversal default copied as a literal; read core's \
         collection::graph::DEFAULT_MAX_DEPTH / DEFAULT_TRAVERSAL_LIMIT \
         (or TraversalConfig::default()) instead:\n{}",
        offenders.join("\n")
    );
}
