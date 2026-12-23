//! Tests for the `ValidationErrorKind` code and message of each kind. The
//! build checks every kind has both (the `match` `kind_texts!` writes from
//! its rows is exhaustive); these check the codes run `V001..` in
//! declaration order. No kind carries `V020`: the refusal it was written for
//! went before a release named it, and the codes after it keep theirs.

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
fn test_codes_run_in_order_and_messages_are_not_empty() {
    let codes = (1..).filter(|code| *code != 20);
    for (kind, code) in ALL_KINDS.iter().copied().zip(codes) {
        assert_eq!(kind.code(), format!("V{code:03}"), "{kind:?}");
        assert!(!kind.message().is_empty(), "{kind:?} has no message");
    }
}
