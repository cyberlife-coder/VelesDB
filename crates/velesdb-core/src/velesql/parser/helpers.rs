//! Shared parsing helpers used across VelesQL parser modules.
//!
//! Centralizes common patterns to eliminate duplication:
//! - Comparison operator parsing
//! - Literal value conversion
//! - Integer clause extraction (LIMIT/OFFSET)
//! - Identifier normalization (quote stripping)

use super::Rule;
use crate::velesql::ast::{CompareOp, Value};
use crate::velesql::error::ParseError;

/// Parses a comparison operator string into a [`CompareOp`].
///
/// Accepts: `=`, `!=`, `<>`, `>`, `>=`, `<`, `<=`.
///
/// # Errors
///
/// Returns [`ParseError`] if the operator string is not recognized.
pub(crate) fn compare_op_from_str(op: &str) -> Result<CompareOp, ParseError> {
    match op {
        "=" => Ok(CompareOp::Eq),
        "!=" | "<>" => Ok(CompareOp::NotEq),
        ">" => Ok(CompareOp::Gt),
        ">=" => Ok(CompareOp::Gte),
        "<" => Ok(CompareOp::Lt),
        "<=" => Ok(CompareOp::Lte),
        _ => Err(ParseError::syntax(0, op, "Invalid comparison operator")),
    }
}

/// Tries to parse a string as `i64` then `u64` (issue #486).
fn try_parse_integer(s: &str) -> Option<Value> {
    s.parse::<i64>()
        .map(Value::Integer)
        .ok()
        .or_else(|| s.parse::<u64>().map(Value::UnsignedInteger).ok())
}

/// Parses a pest pair representing a scalar literal into a [`Value`].
///
/// Handles `Rule::integer`, `Rule::float`, `Rule::string`, `Rule::boolean`,
/// `Rule::null_value`, and `Rule::parameter`.
///
/// # Errors
///
/// Returns [`ParseError`] for unrecognized rules or malformed literals.
pub(crate) fn parse_scalar_from_rule(
    pair: &pest::iterators::Pair<'_, Rule>,
) -> Result<Value, ParseError> {
    match pair.as_rule() {
        Rule::integer => parse_integer_literal(pair.as_str()),
        Rule::float => parse_float_literal(pair.as_str()),
        Rule::string => Ok(Value::String(unescape_string_literal(pair.as_str()))),
        Rule::boolean => Ok(Value::Boolean(pair.as_str().eq_ignore_ascii_case("true"))),
        Rule::null_value => Ok(Value::Null),
        Rule::parameter => Ok(parse_parameter_value(pair.as_str())),
        _ => Err(ParseError::syntax(0, pair.as_str(), "Unknown value type")),
    }
}

/// Parses a `$name` parameter token into [`Value::Parameter`].
fn parse_parameter_value(raw: &str) -> Value {
    Value::Parameter(parameter_name(raw))
}

/// Parses an integer literal string into [`Value::Integer`] or [`Value::UnsignedInteger`].
///
/// Tries `i64` first (covers most integers). Falls back to `u64` for values
/// in the range `(i64::MAX, u64::MAX]` (issue #486), then to `f64` past
/// `u64::MAX`. Without this, a `WITH (ef_search = ...)` value
/// this large reached its caller as a generic "Invalid integer" parse error
/// instead of the V014 out-of-range message every other bad `ef_search`
/// gets, since the range check never runs on a value that fails to parse at
/// all (#2304).
fn parse_integer_literal(s: &str) -> Result<Value, ParseError> {
    if let Some(int_val) = try_parse_integer(s) {
        return Ok(int_val);
    }
    finite_float(s, "Invalid integer")
}

/// Parses a float literal string into a [`Value::Float`].
fn parse_float_literal(s: &str) -> Result<Value, ParseError> {
    finite_float(s, "Invalid float")
}

/// Parses `s` as an `f64`, refusing a value too large to be finite.
///
/// Past ~309 digits `f64` parsing yields infinity, which JSON cannot hold:
/// it became `null` downstream, so `WHERE x = 1000…0` matched `{"x": null}`.
fn finite_float(s: &str, invalid: &str) -> Result<Value, ParseError> {
    let value = s
        .parse::<f64>()
        .map_err(|_| ParseError::syntax(0, s, invalid))?;
    if value.is_finite() {
        Ok(Value::Float(value))
    } else {
        Err(ParseError::syntax(
            0,
            s,
            "Numeric literal out of range: too large for a 64-bit float",
        ))
    }
}

/// Extracts and parses a `u64` integer from a clause pair (e.g., LIMIT, OFFSET).
///
/// Expects the pair to contain exactly one integer child token.
///
/// # Errors
///
/// Returns [`ParseError`] if no integer child is found or parsing fails.
pub(crate) fn parse_u64_clause(
    pair: pest::iterators::Pair<'_, Rule>,
    clause_name: &str,
) -> Result<u64, ParseError> {
    let int_pair = pair
        .into_inner()
        .next()
        .ok_or_else(|| ParseError::syntax(0, "", format!("Expected integer for {clause_name}")))?;

    int_pair.as_str().parse::<u64>().map_err(|_| {
        ParseError::syntax(0, int_pair.as_str(), format!("Invalid {clause_name} value"))
    })
}

/// Strips surrounding single quotes and unescapes SQL-style doubled quotes.
///
/// `'O''Brien'` becomes `O'Brien`. The grammar guarantees the string starts
/// and ends with `'` and is at least 2 chars long (atomic rule).
pub(crate) fn unescape_string_literal(raw: &str) -> String {
    raw[1..raw.len() - 1].replace("''", "'")
}

/// Extracts key-value pairs from a list of pest pairs.
///
/// Iterates `list_pair.into_inner()`, filters by `item_rule`, and applies
/// `extractor` to each matching pair. Used by both DDL and DML parsers
/// to avoid structural duplication in option/field list parsing.
///
/// # Errors
///
/// Returns [`ParseError`] if any individual `extractor` call fails.
pub(crate) fn extract_key_value_list<T>(
    list_pair: pest::iterators::Pair<'_, super::Rule>,
    item_rule: super::Rule,
    extractor: impl Fn(pest::iterators::Pair<'_, super::Rule>) -> Result<T, ParseError>,
) -> Result<Vec<T>, ParseError> {
    list_pair
        .into_inner()
        .filter(|p| p.as_rule() == item_rule)
        .map(extractor)
        .collect()
}

/// Strips surrounding backticks or double-quotes from an identifier segment.
///
/// - `` `name` `` becomes `name`
/// - `"col""name"` becomes `col"name` (escaped double-quote)
/// - Unquoted identifiers are returned as-is.
pub(crate) fn strip_identifier_quotes(s: &str) -> String {
    let s = s.trim();
    if s.starts_with('`') && s.ends_with('`') && s.len() >= 2 {
        s[1..s.len() - 1].to_string()
    } else if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        s[1..s.len() - 1].replace("\"\"", "\"")
    } else {
        s.to_string()
    }
}

/// Splits a raw dotted reference at each `.` outside backticks and double
/// quotes, leaving the segments as written. `None` when a quote is left
/// open.
///
/// `column_name`, `column_ref` and `property_access` are atomic grammar
/// rules, so their consumers receive the raw text rather than `identifier`
/// children; this is the one scan that tells a separator from a `.` inside
/// a quoted segment. Toggling on each quote character also handles the `""`
/// escape: it closes and reopens the quoted region with no character
/// between.
fn split_unquoted_dots(raw: &str) -> Option<Vec<&str>> {
    let mut segments = Vec::new();
    let mut open_quote = None;
    let mut start = 0;
    for (index, ch) in raw.char_indices() {
        match (open_quote, ch) {
            (None, '`' | '"') => open_quote = Some(ch),
            (Some(quote), _) if ch == quote => open_quote = None,
            (None, '.') => {
                segments.push(&raw[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    segments.push(&raw[start..]);
    open_quote.is_none().then_some(segments)
}

/// Unquotes a raw dotted column reference, segment by segment.
///
/// A `.` inside backticks or double quotes belongs to the segment, so
/// `"a.b".c` becomes `a.b.c` with two segments — the same result the WHERE
/// clause reaches from its parse tree. The grammar closes every quote it
/// opens; text that does not is returned as written.
pub(crate) fn unquote_column_name(raw: &str) -> String {
    split_unquoted_dots(raw).map_or_else(
        || raw.to_string(),
        |segments| {
            let names: Vec<String> = segments.into_iter().map(strip_identifier_quotes).collect();
            names.join(".")
        },
    )
}

/// Splits a raw `table.column` reference into its two unquoted names.
///
/// `None` unless the text holds exactly one separator — a `.` outside
/// quotes — with a name on each side.
pub(crate) fn split_column_ref(raw: &str) -> Option<(String, String)> {
    let [table, column] = <[&str; 2]>::try_from(split_unquoted_dots(raw)?).ok()?;
    if table.is_empty() || column.is_empty() {
        return None;
    }
    Some((
        strip_identifier_quotes(table),
        strip_identifier_quotes(column),
    ))
}

/// The name of a raw `$name` parameter: `parameter` is an atomic rule over
/// an identifier, so a quoted name arrives with its quotes.
pub(crate) fn parameter_name(raw: &str) -> String {
    strip_identifier_quotes(raw.strip_prefix('$').unwrap_or(raw))
}

#[cfg(test)]
#[path = "helpers_tests.rs"]
mod tests;
