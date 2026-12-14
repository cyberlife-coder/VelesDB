//! Tests for the `ValidationErrorKind` text table.

use super::validation_types::kind_texts_for_tests;

#[test]
fn test_every_kind_reads_its_own_row() {
    for (index, (kind, code, message)) in kind_texts_for_tests().enumerate() {
        assert_eq!(
            kind as usize, index,
            "{kind:?} must sit at the index of its discriminant"
        );
        assert_eq!(kind.code(), code);
        assert_eq!(kind.message(), message);
    }
}

#[test]
fn test_codes_are_consecutive_and_messages_are_not_empty() {
    let mut count = 0;
    for (index, (kind, code, message)) in kind_texts_for_tests().enumerate() {
        assert_eq!(code, format!("V{:03}", index + 1), "{kind:?}");
        assert!(!message.is_empty(), "{kind:?} has no message");
        count += 1;
    }
    assert!(count >= 20, "the table lost rows: {count}");
}
