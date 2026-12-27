//! Guard: a traversal's default depth and result limit have one owner,
//! core's `collection::graph::{DEFAULT_MAX_DEPTH, DEFAULT_TRAVERSAL_LIMIT}`
//! (`TraversalConfig::default`, `StreamingConfig::default`).
//!
//! Each surface that fills a missing `max_depth` or `limit` used to write
//! `3` and `100` itself — the Python `GraphCollection` traversals,
//! `StreamingConfig` and `GraphStore.traverse_bfs`, the CLI's
//! `.graph traverse` and its clap flags, core's cost model, the Python
//! facade's `bfs` / `dfs`, the TypeScript SDK's traverse requests — so a
//! change of core's default reached some of them and not others. This test
//! fails when a source under `crates/` or `sdks/` — Rust, Python or
//! TypeScript — falls back to a literal next to a `max_depth` again,
//! outside core's definition.

use std::fs;
use std::path::{Path, PathBuf};

/// The forms a traversal default was copied in, each followed by the number:
/// a Rust fallback, a clap flag default, a TypeScript fallback, a Python
/// parameter default (annotated, `Optional[int]` included, or not).
const COPIED_FORMS: [&str; 7] = [
    "unwrap_or(",
    "default_value = \"",
    "?? ",
    "int = ",
    "int] = ",
    "max_depth=",
    "limit=",
];

/// The numbers the traversal defaults were copied as.
const COPIED_NUMBERS: [&str; 2] = ["3", "100"];

/// The source files the guard reads, by extension.
const SOURCE_EXTENSIONS: [&str; 4] = ["rs", "py", "pyi", "ts"];

/// Whether `line` copies a traversal default: a [`COPIED_FORMS`] form
/// followed by one of [`COPIED_NUMBERS`] and no further digit.
fn copies_a_default(line: &str) -> bool {
    COPIED_FORMS.iter().any(|form| {
        line.split(form).skip(1).any(|rest| {
            COPIED_NUMBERS.iter().any(|n| {
                rest.strip_prefix(n)
                    .is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_digit()))
            })
        })
    })
}

/// How many lines around a fallback still belong to the same statement or
/// struct literal: `let max_depth = ...` then `let limit = ...`, or a
/// `StreamingConfig` built a line before its `max_depth` is read.
const WINDOW: usize = 6;

/// The directories whose sources are read: every crate, every SDK.
fn source_roots() -> [PathBuf; 2] {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    [repo.join("crates"), repo.join("sdks")]
}

/// Whether `name` is a test's file: a test may spell a default out to pin
/// it.
fn is_a_test(name: &str) -> bool {
    name.ends_with("_tests.rs") || name.starts_with("test_") || name.contains(".test.")
}

/// Every non-test Rust, Python or TypeScript source under `dir`.
fn sources(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("test: directory entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let is_source = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| SOURCE_EXTENSIONS.contains(&ext));
        if path.is_dir() {
            let skipped = matches!(
                name,
                "tests" | "target" | "benches" | "examples" | "node_modules" | "dist"
            );
            if !skipped && !name.starts_with('.') {
                out.extend(sources(&path));
            }
        } else if is_source && !is_a_test(name) {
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

/// Whether `line` is a pyo3 signature defaulting `max_depth` to a number.
fn signature_defaults_the_depth(line: &str) -> bool {
    line.contains("signature")
        && line.split("max_depth").skip(1).any(|rest| {
            rest.trim_start()
                .strip_prefix('=')
                .is_some_and(|v| v.trim_start().starts_with(|c: char| c.is_ascii_digit()))
        })
}

/// Whether `line` is a comment or a doc example — `max_depth=3` passed in a
/// call shown to a reader is no default. A Rust attribute (`#[arg(...)]`) is
/// code.
fn is_commentary(line: &str) -> bool {
    let line = line.trim_start();
    ["//", "* ", "*/", ">>>", "..."]
        .iter()
        .any(|lead| line.starts_with(lead))
        || (line.starts_with('#') && !line.starts_with("#["))
}

/// The lines of `text` that fall back to a copied default for a traversal:
/// a literal `3` / `100` in a [`COPIED_FORMS`] form, or a `StreamingConfig`
/// built from a literal depth, within [`WINDOW`] lines of a `max_depth`
/// (`maxDepth` in TypeScript); or a pyo3 signature defaulting `max_depth` to
/// a number.
fn copied_defaults(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if is_commentary(line) {
            continue;
        }
        let near_a_depth = || {
            lines[i.saturating_sub(WINDOW)..(i + WINDOW + 1).min(lines.len())]
                .iter()
                .any(|l| l.contains("max_depth") || l.contains("maxDepth"))
        };
        let literal = copies_a_default(line) || builds_from_a_literal_depth(line);
        let fallback = literal && near_a_depth();
        if fallback || signature_defaults_the_depth(line) {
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
        "        #[arg(short = 'd', long, default_value = \"3\")]\n        max_depth: u32,",
        "        #[arg(short = 'l', long, default_value = \"100\")]\n        limit: usize,\n        max_depth: u32,",
        "    def bfs(self, start_id: int, max_depth: int = 3, limit: int = 100) -> list:",
        "        max_depth: int = 3,\n        limit: int = 100,",
        "        max_depth: Optional[int] = 3,\n        limit: Optional[int] = 100,",
        "      max_depth: request.maxDepth ?? 3,\n      limit: request.limit ?? 100,",
    ] {
        assert!(!copied_defaults(copied).is_empty(), "{copied}");
    }
    for read in [
        "        max_depth: max_depth.unwrap_or(defaults.max_depth),",
        "    #[pyo3(signature = (max_depth=None, max_visited=10000))]",
        "    let depth_reached = results.iter().map(|r| r.depth).max().unwrap_or(0);",
        "    ///     >>> results = graph.traverse_bfs(source_id=1, max_depth=3)",
        "    # max_depth=3 is core's default",
        "        let config = config.unwrap_or_else(|| StreamingConfig::new(None, 10_000, None));\n            max_depth: config.max_depth,",
        "    velesdb_core::StreamingConfig::new(\n        request.buffer_size.unwrap_or(base.buffer_size),",
        "        #[arg(short = 'd', long, default_value_t = DEFAULT_MAX_DEPTH)]\n        max_depth: u32,",
        "        max_depth: Optional[int] = None,\n        limit: int = 30,",
        "      max_depth: request.maxDepth ?? 30,\n      ...traversalBounds(request),",
    ] {
        assert!(copied_defaults(read).is_empty(), "{read}");
    }
}

#[test]
fn no_crate_copies_the_traversal_defaults() {
    let mut offenders = Vec::new();
    for path in source_roots().iter().flat_map(|root| sources(root)) {
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for (line, code) in copied_defaults(&text) {
            offenders.push(format!("{}:{line}: {code}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "a traversal default copied as a literal; read core's \
         collection::graph::DEFAULT_MAX_DEPTH / DEFAULT_TRAVERSAL_LIMIT \
         (or TraversalConfig::default()), or leave the bound unset so the \
         engine applies it:\n{}",
        offenders.join("\n")
    );
}
