//! Which errors carry a hint, by kind.

use super::{search_hint, statement_hint, DIMENSION_HINT};
use velesdb_core::{Error, GuardRailKind};

/// Among them the errors whose text can hold a word a hint was once chosen by,
/// and those a statement of any kind can answer with.
#[test]
fn an_error_with_no_one_remedy_carries_no_hint() {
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
        Error::Query(text()),
        Error::NodeNotFound(7),
    ] {
        assert_eq!(search_hint(&error), None, "{error}");
        assert_eq!(statement_hint(&error), "", "{error}");
    }
}

#[test]
fn a_vector_of_the_wrong_dimension_carries_one_hint_everywhere() {
    let mismatch = Error::DimensionMismatch {
        expected: 4,
        actual: 2,
    };
    assert_eq!(search_hint(&mismatch), Some(DIMENSION_HINT));
    assert_eq!(statement_hint(&mismatch), DIMENSION_HINT);
}

#[test]
fn a_parameter_to_bind_carries_its_remedy() {
    let unbound = Error::QueryParameter {
        name: "v".to_string(),
        reason: "not bound".to_string(),
    };
    assert!(statement_hint(&unbound).starts_with("Bind every `$name`"));
}
