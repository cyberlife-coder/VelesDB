//! When a row expires: the one reading of the reserved payload key.
//!
//! A row whose payload holds a number under [`EXPIRES_AT_KEY`] expires at that
//! instant, in epoch seconds. Every read leaves an expired row out from then
//! on, and nothing else in the database says when one expires: a sweep
//! (`Collection::delete_expired`) removes the rows this module says expired.

use serde_json::{Map, Value};

#[cfg(feature = "persistence")]
use crate::error::{Error, Result};

/// Reserved payload key carrying the expiry of a row, in epoch seconds.
///
/// Any number counts: `1700000000`, `1700000000.5` (what a clock read as a
/// float gives), or one below zero, reached already. The row is expired once
/// `expires_at <= now`. The `_veles_` prefix keeps it apart from the fields of
/// users. Code outside this crate reads the constant, or [`expiry_of`], rather
/// than spelling the key.
pub const EXPIRES_AT_KEY: &str = "_veles_expires_at";

/// Returns the current Unix time in seconds (0 if the clock predates epoch).
#[cfg(feature = "persistence")]
pub(crate) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The first whole second at which a row holding `payload` is expired, in
/// epoch seconds; `None` when it never is.
#[must_use]
pub fn expiry_of(payload: Option<&Value>) -> Option<u64> {
    expiry_in(payload?.as_object()?)
}

/// [`expiry_of`], of the fields of a payload.
#[must_use]
pub fn expiry_in(fields: &Map<String, Value>) -> Option<u64> {
    let expiry = fields.get(EXPIRES_AT_KEY)?;
    expiry
        .as_u64()
        .or_else(|| expiry.as_f64().map(first_second))
}

/// Whether a row holding `payload` is expired at `now_secs`, in epoch
/// seconds.
#[must_use]
pub fn is_expired(payload: Option<&Value>, now_secs: u64) -> bool {
    is_reached(expiry_of(payload), now_secs)
}

/// Whether `expiry` ([`expiry_of`]) is reached at `now_secs`.
pub(crate) fn is_reached(expiry: Option<u64>, now_secs: u64) -> bool {
    expiry.is_some_and(|at| at <= now_secs)
}

/// Refuses a payload whose expiry is no number: it would be stored, and never
/// expire. `null` is the absence of one.
///
/// # Errors
///
/// [`Error::SchemaValidation`], naming the row `id`.
#[cfg(feature = "persistence")]
pub(crate) fn check_expiry(id: u64, payload: &Value) -> Result<()> {
    if payload.get(EXPIRES_AT_KEY).is_none_or(is_expiry) {
        return Ok(());
    }
    Err(Error::SchemaValidation(format!(
        "the field `{EXPIRES_AT_KEY}` of point {id} must be a number of epoch seconds"
    )))
}

/// Whether a write that gives `payload` to the row that holds `stored` leaves
/// its expiry as it is. An earlier version stored one that is no number, and a
/// row keeps it while its other fields change.
#[cfg(feature = "persistence")]
pub(crate) fn keeps_expiry(stored: Option<&Value>, payload: &Value) -> bool {
    stored.and_then(|stored| stored.get(EXPIRES_AT_KEY)) == payload.get(EXPIRES_AT_KEY)
}

/// Removes from `payload` an expiry that is no number, which an earlier
/// version stored: a row without one never expires either.
#[cfg(feature = "persistence")]
pub(crate) fn drop_what_is_no_expiry(payload: &mut Value) {
    if let Some(fields) = payload.as_object_mut() {
        fields.retain(|field, value| field != EXPIRES_AT_KEY || is_expiry(value));
    }
}

/// Whether the field of an expiry may hold `value`.
#[cfg(feature = "persistence")]
fn is_expiry(value: &Value) -> bool {
    value.is_number() || value.is_null()
}

/// The first whole second at or after `instant`; 0 for one before the epoch.
fn first_second(instant: f64) -> u64 {
    // Reason: the cast of a float saturates, at 0 below the epoch and at the
    // largest second past it, and `ceil` left no fraction to drop.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let second = instant.ceil() as u64;
    second
}

#[cfg(all(test, feature = "persistence"))]
#[path = "expiry_tests.rs"]
mod tests;
