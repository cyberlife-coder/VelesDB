# AGENTS.md — velesdb-rustdoc-guard

Test-only guard on rustdoc link syntax in published descriptions: a doc comment that becomes an MCP tool schema or an OpenAPI description reaches a client as raw text, so a rustdoc link left in it is noise there. Root [`AGENTS.md`](../../AGENTS.md) is the contract; this file holds what only applies inside this crate.

- **Two crates check what they publish with it, as a path-only dev-dependency:** `velesdb-memory` (its MCP tool schemas) and `velesdb-server` (its OpenAPI document). A third publisher of doc-comment text takes this crate rather than writing its own check.
- **Never published, never a normal dependency.** `publish = false`, and a `version =` on the dev-dependency would make the takers' own publish look for it on crates.io (see the comment in `Cargo.toml`). `velesdb-core` does not see it.
- **The whole API is two functions:** `rustdoc_links(text)` returns the links one text holds, `strings_with_rustdoc_links(value, keys)` the JSON pointer of every string under the given keys that holds one. What counts as a link, and what is passed (code spans, escaped brackets, prose brackets), is the module header of `src/lib.rs` — change the rule there and in `src/lib_tests.rs` together.
- **It is not the rustdoc build gate.** Broken intra-doc links in the crates' own docs are refused by the `cargo doc` steps of the CI `lint` job, with `rustdoc::broken_intra_doc_links` denied at the crate roots of `velesdb-core` and `velesdb-memory`.
- **Tests:** `cargo test -p velesdb-rustdoc-guard -- --test-threads=1` (CI leg `rest`).
- Docs: the module header of `src/lib.rs`; the crate has no README.
