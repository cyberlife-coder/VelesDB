//! V024: the rows a statement may ask for. No engine returns more than
//! [`MAX_SELECT_LIMIT`](super::MAX_SELECT_LIMIT) rows or reads past that
//! row, so a `LIMIT` above it, or a page whose `OFFSET` plus `LIMIT` reads
//! past it, is refused rather than cut. Split out of `validation.rs` to keep
//! it under the 500 NLOC limit.

use super::ast::SelectStatement;
use super::validation_types::{ValidationError, ValidationErrorKind};

/// Refuses a SELECT's `LIMIT` above the ceiling, then a page that reads past
/// it.
pub(super) fn validate_select_window(stmt: &SelectStatement) -> Result<(), ValidationError> {
    validate_limit(stmt.limit)?;
    validate_page_depth(stmt.offset, stmt.limit)
}

/// Refuses (`V024`) a `LIMIT` above [`MAX_SELECT_LIMIT`](super::MAX_SELECT_LIMIT):
/// no engine returns more rows, and a larger `LIMIT` used to be cut to it
/// without a word. Every engine validates, the WASM executor included.
pub(super) fn validate_limit(limit: Option<u64>) -> Result<(), ValidationError> {
    match limit {
        Some(limit) if limit > super::MAX_SELECT_LIMIT => Err(ValidationError::new(
            ValidationErrorKind::LimitAboveCeiling,
            None,
            format!("LIMIT {limit}"),
            format!(
                "LIMIT {limit} asks for more; ask for at most {} rows (MAX_SELECT_LIMIT)",
                super::MAX_SELECT_LIMIT
            ),
        )),
        _ => Ok(()),
    }
}

/// Refuses (`V024`) a page that reads past row
/// [`MAX_SELECT_LIMIT`](super::MAX_SELECT_LIMIT): an `OFFSET` plus its
/// `LIMIT` (the default `LIMIT 10` when none is written) above it. No engine
/// reads deeper, and the page used to come back short or empty without a
/// word.
fn validate_page_depth(offset: Option<u64>, limit: Option<u64>) -> Result<(), ValidationError> {
    let Some(offset) = offset else {
        return Ok(());
    };
    let limit = limit.unwrap_or(super::DEFAULT_SELECT_LIMIT);
    if offset.saturating_add(limit) <= super::MAX_SELECT_LIMIT {
        return Ok(());
    }
    Err(ValidationError::new(
        ValidationErrorKind::LimitAboveCeiling,
        None,
        format!("OFFSET {offset} LIMIT {limit}"),
        format!(
            "OFFSET {offset} with LIMIT {limit} reads past row {}, the deepest row any engine \
             reads (MAX_SELECT_LIMIT): page with a filter or an ordered key instead",
            super::MAX_SELECT_LIMIT
        ),
    ))
}
