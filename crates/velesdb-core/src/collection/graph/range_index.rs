//! Range index for ordered property lookups using BTreeMap.
//!
//! Provides O(log n) range queries (>, <, >=, <=, BETWEEN) instead of O(n) scans.

use super::helpers::{make_label_prop_key, safe_bitmap_id, PostcardPersistence};
use crate::index::secondary::btree_range_is_valid;
use roaring::RoaringBitmap;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;

/// Wrapper for comparable numeric values in BTreeMap.
///
/// JSON values are converted to this for ordered comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum OrderedValue {
    /// Null value (sorts first)
    Null,
    /// Integer value
    Integer(i64),
    /// Float value
    Float(OrderedFloat),
    /// String value (lexicographic order)
    String(String),
}

/// Wrapper for f64 that implements Ord (NaN sorts last).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OrderedFloat(pub f64);

impl PartialOrd for OrderedFloat {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Eq for OrderedFloat {}

impl Ord for OrderedFloat {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // total_cmp provides the same NaN-last semantics as the manual match
        // above but without the unreachable branch.
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for OrderedValue {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedValue {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Null, Self::Null) => std::cmp::Ordering::Equal,
            (Self::Null, _) | (Self::Integer(_) | Self::Float(_), Self::String(_)) => {
                std::cmp::Ordering::Less
            }
            (_, Self::Null) | (Self::String(_), Self::Integer(_) | Self::Float(_)) => {
                std::cmp::Ordering::Greater
            }
            (Self::Integer(a), Self::Integer(b)) => a.cmp(b),
            (Self::Float(a), Self::Float(b)) => float_order(a.0, b.0),
            (Self::Integer(a), Self::Float(b)) => int_float_order(*a, b.0),
            (Self::Float(a), Self::Integer(b)) => int_float_order(*b, a.0).reverse(),
            (Self::String(a), Self::String(b)) => a.cmp(b),
        }
    }
}

/// Two float keys in the engine's number order: `-0.0` is `0` (one key),
/// where `total_cmp` would split them, and no tolerance applies.
fn float_order(a: f64, b: f64) -> std::cmp::Ordering {
    match (
        serde_json::Number::from_f64(a),
        serde_json::Number::from_f64(b),
    ) {
        (Some(a), Some(b)) => crate::velesql::compare_numbers(&a, &b),
        // NaN / ±∞, unreachable from a JSON value; a total order regardless.
        _ => a.total_cmp(&b),
    }
}

/// The exact order of an integer key against a float key, as
/// [`crate::velesql::compare_numbers`] orders a JSON integer against a JSON
/// float: `2^53 + 1` is above `2^53.0`, where an `f64` cast would level
/// them — and a range bound would then drop it.
fn int_float_order(integer: i64, float: f64) -> std::cmp::Ordering {
    match serde_json::Number::from_f64(float) {
        Some(float) => crate::velesql::compare_numbers(&serde_json::Number::from(integer), &float),
        // A float key is only ever a JSON number (never NaN, never ±∞), so
        // this arm is defensive: an integer sits below +∞ and NaN, above -∞.
        None => {
            if float.is_nan() || float.is_sign_positive() {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        }
    }
}

impl OrderedValue {
    /// Convert a JSON value to an OrderedValue for comparison.
    #[must_use]
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        match value {
            serde_json::Value::Null => Some(Self::Null),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Some(Self::Integer(i))
                } else {
                    n.as_f64().map(|f| Self::Float(OrderedFloat(f)))
                }
            }
            serde_json::Value::String(s) => Some(Self::String(s.clone())),
            _ => None, // Arrays and objects are not comparable
        }
    }
}

/// Current schema version for RangeIndex serialization.
/// Increment this when making breaking changes to the index format —
/// including the key `Ord`, which is part of the persisted B-tree layout.
///
/// Version 2 orders `OrderedValue` numbers by exact value (an integer past
/// 2^53 is not the `f64` it rounds to; `-0.0` is `0`), where version 1
/// ordered them as `f64`. A v1 file's keys that v2 folds together would
/// lose one side's bitmap on load, so [`RangeIndex::from_bytes`] refuses a
/// mismatched version instead of adopting a stale tree.
pub const RANGE_INDEX_VERSION: u32 = 2;

/// Range index for ordered property lookups.
///
/// Uses BTreeMap for O(log n) range queries on numeric/string properties.
///
/// # Example
///
/// ```rust,ignore
/// let mut index = RangeIndex::new();
/// index.create_index("Event", "timestamp");
/// index.insert("Event", "timestamp", &json!(1704067200), 1);
/// index.insert("Event", "timestamp", &json!(1704153600), 2);
///
/// // Range query: timestamp > 1704067200
/// let nodes = index.range_greater_than("Event", "timestamp", &json!(1704067200));
/// ```
#[derive(Debug, Serialize, Deserialize)]
pub struct RangeIndex {
    /// Schema version for forward compatibility.
    #[serde(default = "default_range_version")]
    version: u32,
    /// (label, property_name) -> (ordered_value -> node_ids)
    indexes: HashMap<(String, String), BTreeMap<OrderedValue, RoaringBitmap>>,
}

/// A derived `Default` would leave `version` at 0 — a version the same
/// build's [`RangeIndex::from_bytes`] then refuses.
impl Default for RangeIndex {
    fn default() -> Self {
        Self {
            version: RANGE_INDEX_VERSION,
            indexes: HashMap::default(),
        }
    }
}

fn default_range_version() -> u32 {
    RANGE_INDEX_VERSION
}

impl RangeIndex {
    /// Create a new empty range index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a range index for a (label, property) pair.
    pub fn create_index(&mut self, label: &str, property: &str) {
        self.indexes
            .entry(make_label_prop_key(label, property))
            .or_default();
    }

    /// Check if a range index exists for this (label, property) pair.
    #[must_use]
    pub fn has_index(&self, label: &str, property: &str) -> bool {
        self.indexes
            .contains_key(&make_label_prop_key(label, property))
    }

    /// Insert a node into the range index.
    ///
    /// Returns `true` if the index exists and the value is comparable.
    /// Returns `false` if `node_id > u32::MAX` to prevent data corruption.
    pub fn insert(
        &mut self,
        label: &str,
        property: &str,
        value: &serde_json::Value,
        node_id: u64,
    ) -> bool {
        let Some(safe_id) = safe_bitmap_id(node_id) else {
            return false;
        };

        let key = make_label_prop_key(label, property);
        if let Some(btree) = self.indexes.get_mut(&key) {
            if let Some(ordered) = OrderedValue::from_json(value) {
                btree.entry(ordered).or_default().insert(safe_id);
                return true;
            }
        }
        false
    }

    /// Remove a node from the range index.
    ///
    /// Returns `false` if `node_id > u32::MAX` (cannot exist in index).
    pub fn remove(
        &mut self,
        label: &str,
        property: &str,
        value: &serde_json::Value,
        node_id: u64,
    ) -> bool {
        let Some(safe_id) = safe_bitmap_id(node_id) else {
            return false;
        };

        let key = make_label_prop_key(label, property);
        if let Some(btree) = self.indexes.get_mut(&key) {
            if let Some(ordered) = OrderedValue::from_json(value) {
                if let Some(bitmap) = btree.get_mut(&ordered) {
                    let removed = bitmap.remove(safe_id);
                    if bitmap.is_empty() {
                        btree.remove(&ordered);
                    }
                    return removed;
                }
            }
        }
        false
    }

    /// Range query: value > threshold
    #[must_use]
    pub fn range_greater_than(
        &self,
        label: &str,
        property: &str,
        threshold: &serde_json::Value,
    ) -> RoaringBitmap {
        self.range_query(
            label,
            property,
            Bound::Excluded(threshold),
            Bound::Unbounded,
        )
    }

    /// Range query: value >= threshold
    #[must_use]
    pub fn range_greater_or_equal(
        &self,
        label: &str,
        property: &str,
        threshold: &serde_json::Value,
    ) -> RoaringBitmap {
        self.range_query(
            label,
            property,
            Bound::Included(threshold),
            Bound::Unbounded,
        )
    }

    /// Range query: value < threshold
    #[must_use]
    pub fn range_less_than(
        &self,
        label: &str,
        property: &str,
        threshold: &serde_json::Value,
    ) -> RoaringBitmap {
        self.range_query(
            label,
            property,
            Bound::Unbounded,
            Bound::Excluded(threshold),
        )
    }

    /// Range query: value <= threshold
    #[must_use]
    pub fn range_less_or_equal(
        &self,
        label: &str,
        property: &str,
        threshold: &serde_json::Value,
    ) -> RoaringBitmap {
        self.range_query(
            label,
            property,
            Bound::Unbounded,
            Bound::Included(threshold),
        )
    }

    /// Range query: start <= value <= end (BETWEEN)
    #[must_use]
    pub fn range_between(
        &self,
        label: &str,
        property: &str,
        start: &serde_json::Value,
        end: &serde_json::Value,
    ) -> RoaringBitmap {
        self.range_query(
            label,
            property,
            Bound::Included(start),
            Bound::Included(end),
        )
    }

    /// Converts a `Bound<&serde_json::Value>` to `Bound<OrderedValue>`.
    ///
    /// Returns `None` when the JSON value is not convertible to an ordered type.
    fn convert_bound(bound: Bound<&serde_json::Value>) -> Option<Bound<OrderedValue>> {
        match bound {
            Bound::Included(v) => OrderedValue::from_json(v).map(Bound::Included),
            Bound::Excluded(v) => OrderedValue::from_json(v).map(Bound::Excluded),
            Bound::Unbounded => Some(Bound::Unbounded),
        }
    }

    /// Internal range query using `BTreeMap::range()`.
    fn range_query(
        &self,
        label: &str,
        property: &str,
        start: Bound<&serde_json::Value>,
        end: Bound<&serde_json::Value>,
    ) -> RoaringBitmap {
        let mut result = RoaringBitmap::new();

        let key = make_label_prop_key(label, property);
        let Some(btree) = self.indexes.get(&key) else {
            return result;
        };

        let (Some(start_ord), Some(end_ord)) =
            (Self::convert_bound(start), Self::convert_bound(end))
        else {
            return result;
        };
        if !btree_range_is_valid(&start_ord, &end_ord) {
            return result;
        }

        // Use BTreeMap::range() for O(log n) access
        for bitmap in btree.range((start_ord, end_ord)).map(|(_k, v)| v) {
            result |= bitmap;
        }

        result
    }

    /// Drop a range index.
    pub fn drop_index(&mut self, label: &str, property: &str) -> bool {
        self.indexes
            .remove(&make_label_prop_key(label, property))
            .is_some()
    }

    /// Clear all range indexes.
    pub fn clear(&mut self) {
        self.indexes.clear();
    }

    /// Get memory usage estimate.
    #[must_use]
    pub fn memory_usage(&self) -> usize {
        std::mem::size_of::<Self>()
            + self
                .indexes
                .iter()
                .map(|((label, prop), btree)| Self::entry_memory(label, prop, btree))
                .sum::<usize>()
    }

    /// Memory estimate in bytes of the range index on `(label, property)`, by
    /// the formula [`Self::memory_usage`] sums; `None` when there is no such
    /// index.
    #[must_use]
    pub fn index_memory_usage(&self, label: &str, property: &str) -> Option<usize> {
        let key = make_label_prop_key(label, property);
        self.indexes
            .get(&key)
            .map(|btree| Self::entry_memory(label, property, btree))
    }

    /// Number of distinct values in the range index on `(label, property)`;
    /// `None` when there is no such index.
    #[must_use]
    pub fn cardinality(&self, label: &str, property: &str) -> Option<usize> {
        self.indexes
            .get(&make_label_prop_key(label, property))
            .map(BTreeMap::len)
    }

    fn entry_memory(
        label: &str,
        prop: &str,
        btree: &BTreeMap<OrderedValue, RoaringBitmap>,
    ) -> usize {
        label.len()
            + prop.len()
            + btree
                .values()
                .map(|bitmap| std::mem::size_of::<OrderedValue>() + bitmap.serialized_size())
                .sum::<usize>()
    }

    /// Get all indexed (label, property) pairs.
    #[must_use]
    pub fn indexed_properties(&self) -> Vec<(String, String)> {
        self.indexes.keys().cloned().collect()
    }
}

impl PostcardPersistence for RangeIndex {}

// Inherent persistence methods that delegate to `PostcardPersistence`.
// Required so callers can use `RangeIndex::load_from_file` without
// importing the trait.
impl RangeIndex {
    /// Serialize the index to bytes using postcard.
    ///
    /// # Errors
    /// Returns an error if serialization fails.
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        <Self as PostcardPersistence>::to_bytes(self)
    }

    /// Deserialize an index from bytes.
    ///
    /// # Errors
    /// Returns an error if deserialization fails (corrupted data), or when
    /// the stored `version` predates `RANGE_INDEX_VERSION`: a stale
    /// file's key order is not today's, so it is discarded — callers fall
    /// back to an empty index — never adopted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, postcard::Error> {
        let index: Self = <Self as PostcardPersistence>::from_bytes(bytes)?;
        if index.version != RANGE_INDEX_VERSION {
            return Err(postcard::Error::SerdeDeCustom);
        }
        Ok(index)
    }

    /// Save the index to a file.
    ///
    /// # Errors
    /// Returns an error if serialization or file I/O fails.
    pub fn save_to_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        <Self as PostcardPersistence>::save_to_file(self, path)
    }

    /// Load an index from a file.
    ///
    /// # Errors
    /// Returns an error if file I/O or deserialization fails.
    pub fn load_from_file(path: &std::path::Path) -> std::io::Result<Self> {
        <Self as PostcardPersistence>::load_from_file(path)
    }
}
