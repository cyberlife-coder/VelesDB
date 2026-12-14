//! Tests for the `ValidationErrorKind` code and message of each kind. The
//! build checks every kind has both (the `match` `kind_texts!` writes from
//! its rows is exhaustive); these check the codes run `V001..` in
//! declaration order.

use super::validation_types::ALL_KINDS;

#[test]
fn test_every_kind_is_listed_in_declaration_order() {
    for (index, kind) in ALL_KINDS.iter().copied().enumerate() {
        assert_eq!(
            kind as usize, index,
            "{kind:?} must sit at the index of its discriminant"
        );
    }
}

#[test]
fn test_codes_are_consecutive_and_messages_are_not_empty() {
    for (index, kind) in ALL_KINDS.iter().copied().enumerate() {
        assert_eq!(kind.code(), format!("V{:03}", index + 1), "{kind:?}");
        assert!(!kind.message().is_empty(), "{kind:?} has no message");
    }
}
