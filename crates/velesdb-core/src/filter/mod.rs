//! Metadata filtering for vector search.
//!
//! This module provides a flexible filtering system for narrowing down
//! vector search results based on metadata conditions.
//!
//! ## Usage
//!
//! ```rust,ignore
//! use velesdb_core::filter::{Filter, Condition};
//!
//! // Simple equality filter
//! let filter = Filter::new(Condition::eq("category", "tech"));
//!
//! // Combined filters
//! let filter = Filter::new(Condition::and(vec![
//!     Condition::eq("category", "tech"),
//!     Condition::gt("price", 100),
//! ]));
//! ```

mod builders;
mod conversion;
#[cfg(test)]
mod conversion_tests;
mod matching;
mod point_ids;

// Only `database::query_engine` consults this helper, and the whole `database`
// module is `#[cfg(feature = "persistence")]` — gate the re-export the same
// way or the no-persistence (wasm) build warns dead code.
#[cfg(feature = "persistence")]
pub(crate) use conversion::inexpressible_scope_construct;

use serde::{Deserialize, Serialize};
use serde_json::Value;

// Re-exported for the bitmap prefilter in `collection::core`, a
// `persistence`-gated module — outside it only `point_ids.rs` itself reads
// these, so an ungated import is an unused one without the feature.
#[cfg(feature = "persistence")]
pub(crate) use point_ids::{exact_as_f64, value_as_point_id};

// The WHERE `=` truth, for the inline pattern properties every MATCH engine
// tests (`velesql::inline_properties_hold`).
pub(crate) use matching::equality_truth;

// The WHERE ordering, for the two other paths that order a payload value
// against a literal: the payload mirror's bool column and a MATCH WHERE.
// Both live in `persistence`-gated modules (`collection::payload_mirror`,
// `collection::search`), so the re-export is gated with them.
#[cfg(feature = "persistence")]
pub(crate) use matching::compare_values;

/// A filter for metadata-based search refinement.
///
/// A filter is evaluated against a point — [`Filter::matches_point`] — so a
/// condition converted from a `VelesQL` `id` column reads the point id. A
/// JSON filter names payload fields only: deserializing one that names the
/// internal point-id field fails.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "FilterRepr")]
pub struct Filter {
    /// The root condition of the filter.
    pub condition: Condition,
}

/// The wire shape of a [`Filter`], checked before it becomes one.
#[derive(Deserialize)]
struct FilterRepr {
    condition: Condition,
}

impl TryFrom<FilterRepr> for Filter {
    type Error = String;

    fn try_from(repr: FilterRepr) -> Result<Self, Self::Error> {
        if repr.condition.names_field(POINT_ID_FIELD) {
            return Err(format!(
                "field `{POINT_ID_FIELD}` is reserved for VelesQL's point id; \
                 a JSON filter's fields are payload paths"
            ));
        }
        Ok(Self::new(repr.condition))
    }
}

impl Filter {
    /// Creates a new filter with the given condition.
    #[must_use]
    pub fn new(condition: Condition) -> Self {
        Self { condition }
    }

    /// Deserializes a `Filter` from a JSON value.
    ///
    /// # Errors
    ///
    /// Returns an error string if the JSON structure does not match
    /// the expected filter format.
    pub fn from_json_value(value: serde_json::Value) -> Result<Self, String> {
        serde_json::from_value(value).map_err(|e| format!("Invalid filter: {e}"))
    }

    /// Whether the filter admits a point: its condition is known TRUE in
    /// SQL's three-valued logic, so a comparison on a `null` or absent field
    /// admits nothing, negated or not. The point's payload (`None` reads as
    /// `null`, the same on every path) and its id, which a `VelesQL` `id`
    /// column reads, are what it tests. There is no payload-only evaluation
    /// outside the crate: a scope or WHERE built from `VelesQL` and tested
    /// without the id could let `id != x` match every row.
    #[must_use]
    pub fn matches_point(&self, id: u64, payload: Option<&Value>) -> bool {
        self.condition.matches_point(id, payload)
    }

    /// The filter's three-valued truth for a point: `None` is UNKNOWN. For a
    /// caller that combines the filter with predicates of its own — the
    /// graph-predicate WHERE, a `similarity()` WHERE, a browser MATCH — and
    /// must apply their negations before folding UNKNOWN into "not admitted":
    /// `NOT` over a [`Self::matches_point`] answer would admit the rows whose
    /// condition is UNKNOWN. [`Self::matches_point`] is `== Some(true)`.
    #[must_use]
    pub fn evaluate_point(&self, id: u64, payload: Option<&Value>) -> Option<bool> {
        self.condition.evaluate_point(id, payload)
    }

    /// Evaluates the filter against a payload alone; a `VelesQL` `id`
    /// column reads nothing. Crate tests only.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn matches(&self, payload: &Value) -> bool {
        self.condition.matches(payload)
    }
}

/// The field a `VelesQL` `id` column becomes in a filter: the point id, as
/// `id` reads in every clause of a query, never a payload field named `id`.
/// A JSON filter's `"id"` field stays a payload field, and a JSON filter
/// cannot name this one. The name is dotted, so a payload path never reaches
/// it and the payload mirror, which mirrors no dotted path, never answers it.
pub(crate) const POINT_ID_FIELD: &str = "@velesql.point_id";

/// A condition for filtering metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Condition {
    /// Equality comparison: field == value
    Eq {
        /// Field name (supports dot notation for nested fields)
        field: String,
        /// Value to compare against
        value: Value,
    },
    /// Not equal comparison: field != value
    Neq {
        /// Field name
        field: String,
        /// Value to compare against
        value: Value,
    },
    /// Greater than comparison: field > value
    Gt {
        /// Field name
        field: String,
        /// Value to compare against
        value: Value,
    },
    /// Greater than or equal comparison: field >= value
    Gte {
        /// Field name
        field: String,
        /// Value to compare against
        value: Value,
    },
    /// Less than comparison: field < value
    Lt {
        /// Field name
        field: String,
        /// Value to compare against
        value: Value,
    },
    /// Less than or equal comparison: field <= value
    Lte {
        /// Field name
        field: String,
        /// Value to compare against
        value: Value,
    },
    /// Check if field value is in a list
    In {
        /// Field name
        field: String,
        /// List of values to check against, sorted by `json_value_cmp` at
        /// construction — [`InValues`] makes the sortedness a property of
        /// the type, so the binary search in `matching.rs` needs no
        /// caller-side guarantee.
        values: InValues,
    },
    /// Check if field contains a substring (for strings)
    Contains {
        /// Field name
        field: String,
        /// Substring to search for
        value: String,
    },
    /// Check if field is null
    IsNull {
        /// Field name
        field: String,
    },
    /// Check if field is not null
    IsNotNull {
        /// Field name
        field: String,
    },
    /// Logical AND of multiple conditions
    And {
        /// Conditions to AND together
        conditions: Vec<Condition>,
    },
    /// Logical OR of multiple conditions
    Or {
        /// Conditions to OR together
        conditions: Vec<Condition>,
    },
    /// Logical NOT of a condition
    Not {
        /// Condition to negate
        condition: Box<Condition>,
    },
    /// SQL LIKE pattern matching (case-sensitive).
    ///
    /// Supports wildcards:
    /// - `%` matches zero or more characters
    /// - `_` matches exactly one character
    /// - `\%` matches a literal `%`
    /// - `\_` matches a literal `_`
    Like {
        /// Field name
        field: String,
        /// Pattern with SQL wildcards
        pattern: String,
    },
    /// SQL ILIKE pattern matching (case-insensitive).
    ///
    /// Same as LIKE but ignores case.
    #[serde(rename = "ilike")]
    ILike {
        /// Field name
        field: String,
        /// Pattern with SQL wildcards
        pattern: String,
    },
    /// Check if an array field contains a specific value.
    ArrayContains {
        /// Field name
        field: String,
        /// Value to search for in the array
        value: Value,
    },
    /// Check if an array field contains at least one of the values.
    ArrayContainsAny {
        /// Field name
        field: String,
        /// Values to search for (at least one must match)
        values: Vec<Value>,
    },
    /// Check if an array field contains all of the values.
    ArrayContainsAll {
        /// Field name
        field: String,
        /// Values that must all be present in the array
        values: Vec<Value>,
    },
    /// Geospatial distance filter: great-circle distance comparison.
    GeoDistance {
        /// Field name containing `GeoPoint` data
        field: String,
        /// Reference latitude in degrees
        lat: f64,
        /// Reference longitude in degrees
        lng: f64,
        /// Comparison operator
        operator: crate::velesql::CompareOp,
        /// Distance threshold in meters
        threshold: f64,
    },
    /// Geospatial bounding box filter: coordinate containment check.
    GeoBbox {
        /// Field name containing `GeoPoint` data
        field: String,
        /// Minimum latitude
        lat_min: f64,
        /// Minimum longitude
        lng_min: f64,
        /// Maximum latitude
        lat_max: f64,
        /// Maximum longitude
        lng_max: f64,
    },
}

/// The member list of [`Condition::In`].
///
/// Values are sorted by `json_value_cmp` and
/// de-duplicated at construction so `matching::in_list_matches` can
/// binary-search a long list. The invariant lives in the type rather than
/// in each caller's discipline: [`Condition::is_in`], the `VelesQL`
/// conversion, `Deserialize`, and a `Condition::In { .. }` literal all
/// funnel through `From<Vec<Value>>`, which sorts and de-duplicates.
#[derive(Debug, Clone, Default)]
pub struct InValues(Vec<Value>);

impl InValues {
    /// The members as a slice, in `json_value_cmp` order.
    #[must_use]
    pub fn as_slice(&self) -> &[Value] {
        &self.0
    }
}

impl From<Vec<Value>> for InValues {
    fn from(mut values: Vec<Value>) -> Self {
        values.sort_by(matching::json_value_cmp);
        values.dedup_by(|a, b| a == b);
        Self(values)
    }
}

impl std::ops::Deref for InValues {
    type Target = [Value];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for InValues {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for InValues {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<Value>::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
#[path = "condition_type_names_tests.rs"]
mod condition_type_names_tests;
