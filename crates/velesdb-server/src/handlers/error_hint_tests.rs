//! Which errors carry a hint, by kind.

use super::{search_hint, statement_hint, StatementKind, DIMENSION_HINT};
use velesdb_core::{Error, GuardRailKind};

const KINDS: [StatementKind; 3] = [
    StatementKind::Standard,
    StatementKind::Aggregation,
    StatementKind::Mutation,
];

fn dimension_mismatch() -> Error {
    Error::DimensionMismatch {
        expected: 4,
        actual: 2,
    }
}

/// Refusals and engine failures, their text holding the words a hint used to
/// be chosen by.
#[test]
fn a_refusal_or_an_engine_failure_carries_no_hint() {
    let text = || "the filter and the dimension of this query".to_string();
    for error in [
        Error::GuardRail {
            kind: GuardRailKind::Capacity,
            message: text(),
        },
        Error::AccessDenied(text()),
        Error::Config(text()),
        Error::CollectionDropped(text()),
        Error::Internal(text()),
    ] {
        assert_eq!(search_hint(&error), None, "{error}");
        for kind in KINDS {
            assert_eq!(statement_hint(&error, kind), "", "{kind:?}: {error}");
        }
    }
}

#[test]
fn a_fault_in_the_request_carries_the_hint_of_what_ran() {
    assert_eq!(search_hint(&dimension_mismatch()), Some(DIMENSION_HINT));

    let hint = |error: Error| KINDS.map(|kind| statement_hint(&error, kind).to_string());
    let standard = "Validate query semantics and parameter types against the target collection";
    let mutation = "Check statement syntax and target existence";
    assert_eq!(
        hint(Error::Query("unsupported".to_string())),
        [
            standard,
            "Verify GROUP BY/HAVING clauses and aggregate function arguments",
            mutation
        ]
    );
    assert_eq!(hint(dimension_mismatch()), [standard, "", ""]);
    assert_eq!(hint(Error::NodeNotFound(7)), ["", "", mutation]);
}

#[test]
fn a_parameter_and_a_validator_refusal_name_their_own_remedy() {
    let unbound = Error::QueryParameter {
        name: "v".to_string(),
        reason: "not bound".to_string(),
    };
    for kind in KINDS {
        assert!(statement_hint(&unbound, kind).starts_with("Bind every `$name`"));
    }
}
