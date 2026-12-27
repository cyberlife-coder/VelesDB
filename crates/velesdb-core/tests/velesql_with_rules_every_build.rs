//! The `WITH` rules hold on every build of the crate, with or without its
//! `persistence` feature.
//!
//! The value rules of `mode` (`V013`) and `ef_search` (`V014`) were compiled
//! only with `persistence`, so a build without it — the browser's — accepted
//! `WITH (mode = 'warp')`. This suite uses the parser and the validator
//! alone, so it also runs on that build:
//!
//! ```text
//! cargo test -p velesdb-core --no-default-features --test velesql_with_rules_every_build
//! ```

use velesdb_core::velesql::{Parser, QueryValidator};

const NEAR: &str = "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5";

fn validate(statement: &str) -> Result<(), String> {
    let query = Parser::parse(statement).unwrap_or_else(|e| panic!("{statement}: {e}"));
    QueryValidator::validate(&query).map_err(|e| e.to_string())
}

#[test]
fn test_mode_and_ef_search_values_are_checked() {
    for (option, code) in [
        ("mode = 'warp'", "[V013]"),
        ("quality = 5", "[V013]"),
        ("mode = 'custom:99999'", "[V013]"),
        ("ef_search = -1", "[V014]"),
        ("ef_search = 'many'", "[V014]"),
        ("ef_search = 5000", "[V014]"),
    ] {
        let statement = format!("{NEAR} WITH ({option})");
        let refusal = validate(&statement).expect_err(&statement);
        assert!(refusal.contains(code), "{statement}: {refusal}");
    }
}

#[test]
fn test_an_option_is_read_or_refused() {
    for option in [
        "mode = 'fast'",
        "quality = 'adaptive:32:256'",
        "ef_search = 64",
        "rerank = false",
        "timeout_ms = 500",
    ] {
        let statement = format!("{NEAR} WITH ({option})");
        validate(&statement).unwrap_or_else(|e| panic!("{statement}: {e}"));
    }
    for option in [
        "quantization = 'dual'",
        "max_groups = 10",
        "not_an_option = 64",
        "mode = 'perfect', rerank = true",
    ] {
        let statement = format!("{NEAR} WITH ({option})");
        let refusal = validate(&statement).expect_err(&statement);
        assert!(refusal.contains("[V022]"), "{statement}: {refusal}");
    }
}
