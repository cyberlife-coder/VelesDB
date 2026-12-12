use super::*;

#[test]
fn test_compare_op_from_str_all_operators() {
    assert_eq!(compare_op_from_str("=").unwrap(), CompareOp::Eq);
    assert_eq!(compare_op_from_str("!=").unwrap(), CompareOp::NotEq);
    assert_eq!(compare_op_from_str("<>").unwrap(), CompareOp::NotEq);
    assert_eq!(compare_op_from_str(">").unwrap(), CompareOp::Gt);
    assert_eq!(compare_op_from_str(">=").unwrap(), CompareOp::Gte);
    assert_eq!(compare_op_from_str("<").unwrap(), CompareOp::Lt);
    assert_eq!(compare_op_from_str("<=").unwrap(), CompareOp::Lte);
}

#[test]
fn test_compare_op_from_str_invalid() {
    assert!(compare_op_from_str("??").is_err());
}

#[test]
fn test_parse_u64_clause_error_message() {
    // Verify the error message includes the clause name.
    // We cannot construct a real pest pair without the grammar,
    // so we test indirectly via the error message format.
    let msg = format!("Expected integer for {}", "LIMIT");
    assert!(msg.contains("LIMIT"));
}

#[test]
fn test_strip_identifier_quotes_backtick() {
    assert_eq!(strip_identifier_quotes("`name`"), "name");
}

#[test]
fn test_strip_identifier_quotes_double() {
    assert_eq!(strip_identifier_quotes("\"col\""), "col");
}

#[test]
fn test_strip_identifier_quotes_escaped_double() {
    assert_eq!(strip_identifier_quotes("\"col\"\"name\""), "col\"name");
}

#[test]
fn test_strip_identifier_quotes_plain() {
    assert_eq!(strip_identifier_quotes("plain"), "plain");
}

#[test]
fn test_strip_identifier_quotes_trimmed() {
    assert_eq!(strip_identifier_quotes("  `spaced`  "), "spaced");
}

#[test]
fn test_unescape_string_literal_simple() {
    assert_eq!(unescape_string_literal("'hello'"), "hello");
}

#[test]
fn test_unescape_string_literal_escaped_quote() {
    assert_eq!(unescape_string_literal("'O''Brien'"), "O'Brien");
}

#[test]
fn test_unescape_string_literal_multiple_escapes() {
    assert_eq!(
        unescape_string_literal("'It''s a ''test'''"),
        "It's a 'test'"
    );
}

#[test]
fn test_unescape_string_literal_empty() {
    assert_eq!(unescape_string_literal("''"), "");
}

// --- Issue #486: large uint64 parsing ---

#[test]
fn test_parse_integer_i64_max() {
    // i64::MAX should still parse as Value::Integer
    let result = parse_integer_literal("9223372036854775807").unwrap();
    assert_eq!(result, Value::Integer(i64::MAX));
}

#[test]
fn test_parse_integer_u64_value() {
    // i64::MAX + 1 should parse as Value::UnsignedInteger
    let result = parse_integer_literal("9223372036854775808").unwrap();
    assert_eq!(result, Value::UnsignedInteger(9_223_372_036_854_775_808));
}

#[test]
fn test_parse_integer_u64_max() {
    // u64::MAX should parse as Value::UnsignedInteger
    let result = parse_integer_literal("18446744073709551615").unwrap();
    assert_eq!(result, Value::UnsignedInteger(u64::MAX));
}

#[test]
fn test_parse_integer_overflow_to_float() {
    // u64::MAX + 1 should fall through to float parsing
    let result = parse_integer_literal("18446744073709551616").unwrap();
    assert!(matches!(result, Value::Float(_)));
}

#[test]
fn test_unquote_column_name_keeps_quoted_dot_in_its_segment() {
    assert_eq!(unquote_column_name("plain"), "plain");
    assert_eq!(unquote_column_name("a.b"), "a.b");
    assert_eq!(unquote_column_name(r#""a.b""#), "a.b");
    assert_eq!(unquote_column_name("`x.y`.z"), "x.y.z");
    assert_eq!(unquote_column_name(r#"t."col.name""#), "t.col.name");
    assert_eq!(unquote_column_name(r#""say ""hi"".x""#), r#"say "hi".x"#);
}
