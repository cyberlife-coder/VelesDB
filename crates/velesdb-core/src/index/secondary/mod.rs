//! Secondary index types for metadata payload fields.

#[cfg(test)]
mod bitmap_tests;
#[cfg(test)]
mod ordered_ids_tests;

use parking_lot::RwLock;
use serde_json::Number;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Bound;

/// Orderable JSON primitive value used as a key in secondary indexes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum JsonValue {
    /// String JSON value.
    String(String),
    /// Numeric JSON value (normalized to f64 bits).
    Number(F64Key),
    /// Boolean JSON value.
    Bool(bool),
}

/// Wrapper type that provides total ordering for f64 values.
///
/// `-0.0` is `0` in the engine's numeric order, so the key normalises it to
/// `0.0`'s bits: an equality lookup for either zero finds the other's
/// bucket (the bitmap is a pre-filter — it must cover the filter's matches,
/// and `x = -0.0` matches a stored `0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct F64Key(u64);

impl From<f64> for F64Key {
    fn from(value: f64) -> Self {
        if value == 0.0 {
            return Self(0.0f64.to_bits());
        }
        Self(value.to_bits())
    }
}

impl PartialOrd for F64Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for F64Key {
    fn cmp(&self, other: &Self) -> Ordering {
        f64::from_bits(self.0).total_cmp(&f64::from_bits(other.0))
    }
}

impl PartialOrd for JsonValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for JsonValue {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Number(a), Self::Number(b)) => a.cmp(b),
            (Self::String(a), Self::String(b)) => a.cmp(b),
            (Self::Bool(_), _) | (Self::Number(_), Self::String(_)) => Ordering::Less,
            (Self::Number(_), Self::Bool(_)) | (Self::String(_), _) => Ordering::Greater,
        }
    }
}

impl JsonValue {
    /// Converts JSON payload primitive to an orderable key.
    #[must_use]
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        match value {
            serde_json::Value::String(s) => Some(Self::String(s.clone())),
            serde_json::Value::Number(n) => Self::number_from_json(n),
            serde_json::Value::Bool(b) => Some(Self::Bool(*b)),
            _ => None,
        }
    }

    /// Converts `VelesQL` AST value into an index key.
    #[must_use]
    pub fn from_ast_value(value: &crate::velesql::Value) -> Option<Self> {
        match value {
            crate::velesql::Value::String(s) => Some(Self::String(s.clone())),
            #[allow(clippy::cast_precision_loss)]
            // Reason: index keys normalize all numerics to f64 for ordering.
            crate::velesql::Value::Integer(i) => Some(Self::Number(F64Key::from(*i as f64))),
            #[allow(clippy::cast_precision_loss)]
            // Reason: index keys normalize all numerics to f64 for ordering.
            crate::velesql::Value::UnsignedInteger(u) => {
                Some(Self::Number(F64Key::from(*u as f64)))
            }
            crate::velesql::Value::Float(f) => Some(Self::Number(F64Key::from(*f))),
            crate::velesql::Value::Boolean(b) => Some(Self::Bool(*b)),
            _ => None,
        }
    }

    fn number_from_json(number: &Number) -> Option<Self> {
        number.as_f64().map(|v| Self::Number(F64Key::from(v)))
    }
}

/// One equal-key bucket of a secondary index.
///
/// The common case lives in a prebuilt [`roaring::RoaringBitmap`], so
/// pre-filter reads are bitmap clones and unions instead of one roaring
/// insert per id per query (the pre-fix shape rebuilt a 500k-row range
/// bitmap on every execution). Ids above `u32::MAX` — unrepresentable in
/// roaring — live in the sorted `overflow` side list; its non-emptiness is
/// exactly the "incomplete bitmap" condition that [`SecondaryIndex::to_bitmap`]
/// reports as `None`. Insert/remove are set operations, so buckets need no
/// dedup or sort passes and iteration is ascending by construction
/// (every overflow id exceeds every bitmap id).
#[derive(Debug, Default, Clone)]
pub(crate) struct IdSet {
    bitmap: roaring::RoaringBitmap,
    overflow: Vec<u64>,
}

impl IdSet {
    pub(crate) fn insert(&mut self, id: u64) {
        match u32::try_from(id) {
            Ok(id32) => {
                self.bitmap.insert(id32);
            }
            Err(_) => {
                if let Err(pos) = self.overflow.binary_search(&id) {
                    self.overflow.insert(pos, id);
                }
            }
        }
    }

    pub(crate) fn remove(&mut self, id: u64) {
        match u32::try_from(id) {
            Ok(id32) => {
                self.bitmap.remove(id32);
            }
            Err(_) => {
                if let Ok(pos) = self.overflow.binary_search(&id) {
                    self.overflow.remove(pos);
                }
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bitmap.is_empty() && self.overflow.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        usize::try_from(self.bitmap.len()).unwrap_or(usize::MAX) + self.overflow.len()
    }

    /// Ascending-id iteration: every overflow id exceeds every bitmap id.
    fn iter_ascending(&self) -> impl Iterator<Item = u64> + '_ {
        self.bitmap
            .iter()
            .map(u64::from)
            .chain(self.overflow.iter().copied())
    }

    /// [`Self::iter_ascending`] from its end.
    fn iter_descending(&self) -> impl Iterator<Item = u64> + '_ {
        let over = self.overflow.iter().rev().copied();
        over.chain(self.bitmap.iter().rev().map(u64::from))
    }

    pub(crate) fn to_vec(&self) -> Vec<u64> {
        self.iter_ascending().collect()
    }

    /// Memory estimate in bytes, on the graph indexes' basis: the bitmap's
    /// serialized size plus the overflow ids.
    fn memory_usage(&self) -> usize {
        self.bitmap.serialized_size() + self.overflow.len() * std::mem::size_of::<u64>()
    }
}

impl From<Vec<u64>> for IdSet {
    fn from(ids: Vec<u64>) -> Self {
        let mut set = Self::default();
        for id in ids {
            set.insert(id);
        }
        set
    }
}

/// Whether `BTreeMap::range` accepts `(start, end)`, i.e. does not panic.
///
/// `BTreeMap::range` panics when the start bound is greater than the end
/// bound, or when both are `Excluded` at the same key. Range lookups built
/// from a query (`BETWEEN 30 AND 10`, or a mixed-type `BETWEEN 10 AND 'a'`
/// whose bounds order backwards) or from a caller's arguments hit exactly
/// those cases, and their answer is the empty set — which is what every
/// B-tree range lookup in the crate returns when this is `false`.
pub(crate) fn btree_range_is_valid<T: Ord>(start: &Bound<T>, end: &Bound<T>) -> bool {
    use Bound::{Excluded, Included, Unbounded};
    match (start, end) {
        (Unbounded, _) | (_, Unbounded) => true,
        (Excluded(s), Excluded(e)) => s < e,
        (Included(s) | Excluded(s), Included(e) | Excluded(e)) => s <= e,
    }
}

/// Unions complete buckets until either an ID cannot be represented or the
/// next bucket would cost more than the caller's remaining candidate count.
fn range_bitmap_from_buckets<'a>(
    buckets: impl Iterator<Item = &'a IdSet>,
    mut remaining: Option<u64>,
) -> Option<roaring::RoaringBitmap> {
    let mut bitmap = roaring::RoaringBitmap::new();
    for ids in buckets {
        if !ids.overflow.is_empty() {
            return None;
        }
        if let Some(left) = &mut remaining {
            *left = left.checked_sub(ids.bitmap.len())?;
        }
        bitmap |= &ids.bitmap;
    }
    Some(bitmap)
}

/// Secondary index implementation.
#[derive(Debug)]
pub(crate) enum SecondaryIndex {
    /// B-tree index mapping JSON primitive values to id sets.
    BTree(RwLock<BTreeMap<JsonValue, IdSet>>),
}

impl SecondaryIndex {
    /// Memory estimate in bytes: per distinct value, its key (the string
    /// bytes for a string key) and its id set — the basis of the graph
    /// property and range indexes' `memory_usage`, so the three add up.
    pub(crate) fn memory_usage(&self) -> usize {
        match self {
            Self::BTree(tree) => tree
                .read()
                .iter()
                .map(|(value, ids)| {
                    let key_heap = match value {
                        JsonValue::String(s) => s.len(),
                        JsonValue::Number(_) | JsonValue::Bool(_) => 0,
                    };
                    std::mem::size_of::<JsonValue>() + key_heap + ids.memory_usage()
                })
                .sum(),
        }
    }

    /// Number of distinct values indexed.
    pub(crate) fn cardinality(&self) -> usize {
        match self {
            Self::BTree(tree) => tree.read().len(),
        }
    }

    /// Returns a [`RoaringBitmap`] of all point IDs matching the given value.
    ///
    /// The bitmap is built on-the-fly from the B-tree leaf. Returns
    /// `Some(empty)` when the value has no entries (a valid "no matches"
    /// pre-filter). Returns `None` when any matching ID exceeds [`u32::MAX`] and
    /// therefore cannot be represented in the bitmap — signalling an
    /// **incomplete** result so callers fall back to a full scan rather than
    /// silently dropping the high ID (correctness over the optimization).
    ///
    /// [`RoaringBitmap`]: roaring::RoaringBitmap
    #[must_use]
    pub fn to_bitmap(&self, value: &JsonValue) -> Option<roaring::RoaringBitmap> {
        match self {
            Self::BTree(tree) => {
                let guard = tree.read();
                match guard.get(value) {
                    Some(ids) if ids.overflow.is_empty() => Some(ids.bitmap.clone()),
                    Some(_) => None,
                    None => Some(roaring::RoaringBitmap::new()),
                }
            }
        }
    }

    /// Returns a [`RoaringBitmap`](roaring::RoaringBitmap) of all point IDs whose key falls within
    /// the given range bounds.
    ///
    /// Uses `BTreeMap::range()` for efficient ordered iteration. This powers
    /// Gt, Gte, Lt, Lte, and BETWEEN pre-filters. Returns `Some(empty)` when no
    /// keys fall within the range, and `None` when any in-range ID exceeds
    /// [`u32::MAX`].
    #[must_use]
    pub fn range_bitmap(
        &self,
        from: Bound<&JsonValue>,
        to: Bound<&JsonValue>,
    ) -> Option<roaring::RoaringBitmap> {
        self.range_bitmap_with_limit(from, to, None)
    }

    /// Also abandons the union when the next bucket would exceed the candidate
    /// limit. An unlimited read skips bucket cardinality checks. Bounds that
    /// order backwards hold no key: `Some(empty)`.
    #[must_use]
    pub(crate) fn range_bitmap_with_limit(
        &self,
        from: Bound<&JsonValue>,
        to: Bound<&JsonValue>,
        max_ids: Option<u64>,
    ) -> Option<roaring::RoaringBitmap> {
        if !btree_range_is_valid(&from, &to) {
            return Some(roaring::RoaringBitmap::new());
        }
        match self {
            Self::BTree(tree) => {
                let guard = tree.read();
                let bitmap =
                    range_bitmap_from_buckets(guard.range((from, to)).map(|(_, ids)| ids), max_ids);
                drop(guard);
                bitmap
            }
        }
    }

    /// Returns up to `limit` point IDs in this index's key order — ascending,
    /// or descending when `descending` is true — with IDs inside an equal-key
    /// bucket emitted in ascending ID order for determinism.
    ///
    /// This is the ordered-iteration primitive for index-backed
    /// `ORDER BY <field> LIMIT k` top-k (the B001 perf follow-up): a
    /// `BTreeMap` walk costs `O(log n + k)` instead of the `O(n log n)`
    /// full-scan sort. It only sees rows that carry the field — rows missing
    /// the field (which a full `ORDER BY` sorts first for ASC / last for DESC)
    /// are absent, so callers MUST restrict use to fully-covered fields and
    /// fall back to the full scan otherwise.
    // Consumed by the `ORDER BY <field> LIMIT k` pushdown (routing at
    // `Collection::try_ordered_index_scan`, ahead of the ordered scan
    // `Collection::select_fetch_window` gives such an `ORDER BY`) — phase 2
    // of the ordered-index EPIC, see docs/planning/CORE_PARITY_REMEDIATION.md.
    #[cfg(test)]
    #[must_use]
    pub fn ordered_ids(&self, descending: bool, limit: usize) -> Vec<u64> {
        let Self::BTree(tree) = self;
        walk_ordered(&tree.read(), descending, limit)
    }

    /// The ids under the number keys of `range`, in key order, or from the
    /// last key to the first when `descending`; those of one key in id order,
    /// or the reverse. The first `wanted`, or all of them.
    ///
    /// A key at or past 2^53 may stand for several numbers, which the engine
    /// orders apart: its ids are returned whole, past `wanted`, so that a
    /// caller who sorts them exactly has every row that may come first.
    pub(crate) fn ids_in_order(
        &self,
        range: (Bound<f64>, Bound<f64>),
        descending: bool,
        wanted: usize,
    ) -> Vec<u64> {
        let (from, to) = (number_bound(range.0, true), number_bound(range.1, false));
        if !btree_range_is_valid(&from, &to) {
            return Vec::new();
        }
        let Self::BTree(tree) = self;
        let tree = tree.read();
        let mut buckets = tree.range((from, to));
        let mut ids = Vec::new();
        while ids.len() < wanted {
            let bucket = if descending {
                buckets.next_back()
            } else {
                buckets.next()
            };
            let Some((key, bucket)) = bucket else { break };
            let room = if is_exact(key) {
                wanted - ids.len()
            } else {
                usize::MAX
            };
            if descending {
                ids.extend(bucket.iter_descending().take(room));
            } else {
                ids.extend(bucket.iter_ascending().take(room));
            }
        }
        drop(buckets);
        drop(tree);
        ids
    }

    /// Returns the top `limit` ordered IDs **only when the index fully covers**
    /// `point_count` rows — i.e. every point carries the indexed field
    /// (`Σ bucket lengths == point_count`). Returns `None` otherwise.
    ///
    /// The coverage check and the ordered walk share **one** read lock so a
    /// concurrent upsert cannot slip a row in between the two (TOCTOU). A
    /// partially-covered index omits rows missing the field (which a full
    /// `ORDER BY` places first for ASC / last for DESC), so the caller must fall
    /// back to the exhaustive scan — that's what `None` signals.
    #[must_use]
    pub fn ordered_ids_if_covered(
        &self,
        descending: bool,
        limit: usize,
        point_count: usize,
    ) -> Option<Vec<u64>> {
        let Self::BTree(tree) = self;
        let guard = tree.read();
        let covered: usize = guard.values().map(IdSet::len).sum();
        if covered != point_count || !numbers_exact(&guard) {
            return None;
        }
        let ordered = walk_ordered(&guard, descending, limit);
        drop(guard);
        Some(ordered)
    }

    /// Returns the point IDs of the leading lead-key buckets (in `descending`
    /// key order) whose cumulative size first reaches `min_rows`, **only when
    /// the index fully covers** `point_count`. Whole buckets are absorbed (never
    /// cut mid-bucket), IDs ascending within a bucket; all IDs are returned when
    /// the whole index holds fewer than `min_rows`. `None` when coverage is
    /// incomplete.
    ///
    /// Backs multi-column `ORDER BY <lead_field>, ...` (EPIC-081 phase 3c): the
    /// lead key dominates the total order, so after a full multi-key sort the top
    /// `min_rows` rows lie entirely within these leading buckets — the caller
    /// hydrates them, applies the exhaustive multi-key sort, then OFFSET/LIMIT.
    /// The coverage check and the walk share one read lock (TOCTOU-safe).
    #[must_use]
    pub fn ordered_prefix_if_covered(
        &self,
        descending: bool,
        min_rows: usize,
        point_count: usize,
    ) -> Option<Vec<u64>> {
        let Self::BTree(tree) = self;
        let guard = tree.read();
        let covered: usize = guard.values().map(IdSet::len).sum();
        if covered != point_count || !numbers_exact(&guard) {
            return None;
        }
        let buckets = walk_whole_buckets(&guard, descending, min_rows);
        drop(guard);
        Some(buckets)
    }
}

/// Whether the index orders every number it holds as the engine does. Keys
/// are `f64`: an integer at or past 2^53 shares its key with a neighbour the
/// engine orders apart, so a walk would tie them — the caller then sorts
/// exactly instead. Number keys are contiguous in key order, so the smallest
/// and the largest tell.
fn numbers_exact(tree: &BTreeMap<JsonValue, IdSet>) -> bool {
    let all = (Bound::Unbounded, Bound::Unbounded);
    let (from, to) = (number_bound(all.0, true), number_bound(all.1, false));
    let mut numbers = tree.range((from, to)).map(|(key, _)| key);
    numbers.next().is_none_or(is_exact) && numbers.next_back().is_none_or(is_exact)
}

/// Whether `key` stands for one value: every number key strictly within
/// ±2^53 is one integer or a float.
fn is_exact(key: &JsonValue) -> bool {
    /// 2^53.
    const LIMIT: f64 = 9_007_199_254_740_992.0;
    match key {
        JsonValue::Number(F64Key(bits)) => f64::from_bits(*bits).abs() < LIMIT,
        _ => true,
    }
}

/// `bound` as a bound of the keys. An open end, the `lower` one or the upper
/// one, is that of the numbers, which are contiguous among the keys.
fn number_bound(bound: Bound<f64>, lower: bool) -> Bound<JsonValue> {
    // The extremes of `f64::total_cmp`: negative and positive NaN.
    const LOWEST: F64Key = F64Key(u64::MAX);
    const HIGHEST: F64Key = F64Key(0x7FFF_FFFF_FFFF_FFFF);
    let key = |number: f64| JsonValue::Number(F64Key::from(number));
    match bound {
        Bound::Included(number) => Bound::Included(key(number)),
        Bound::Excluded(number) => Bound::Excluded(key(number)),
        Bound::Unbounded if lower => Bound::Included(JsonValue::Number(LOWEST)),
        Bound::Unbounded => Bound::Included(JsonValue::Number(HIGHEST)),
    }
}

/// Walks the B-tree in key order (ascending, or descending when `descending`)
/// collecting up to `limit` point IDs, ascending by ID within each equal-key
/// bucket. The caller holds the read guard so the coverage check and the walk
/// stay atomic.
fn walk_ordered(tree: &BTreeMap<JsonValue, IdSet>, descending: bool, limit: usize) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    let mut collect = |buckets: &mut dyn Iterator<Item = &IdSet>| {
        for ids in buckets {
            if out.len() >= limit {
                break;
            }
            push_bucket_capped(ids, limit, &mut out);
        }
    };
    if descending {
        collect(&mut tree.values().rev());
    } else {
        collect(&mut tree.values());
    }
    out
}

/// Walks the B-tree in key order (ascending, or descending when `descending`)
/// absorbing WHOLE buckets (IDs ascending within) until the accumulated count
/// first reaches `min_rows`. Check-then-absorb, so `min_rows == 0` touches no
/// bucket and the result holds complete leading buckets — never a partial one,
/// which a multi-key secondary sort requires.
fn walk_whole_buckets(
    tree: &BTreeMap<JsonValue, IdSet>,
    descending: bool,
    min_rows: usize,
) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    let mut absorb = |buckets: &mut dyn Iterator<Item = &IdSet>| {
        for ids in buckets {
            if out.len() >= min_rows {
                break;
            }
            out.extend(ids.iter_ascending());
        }
    };
    if descending {
        absorb(&mut tree.values().rev());
    } else {
        absorb(&mut tree.values());
    }
    out
}

/// Appends `ids` (ascending by construction) to `out`, stopping once `out`
/// reaches `limit`.
fn push_bucket_capped(ids: &IdSet, limit: usize, out: &mut Vec<u64>) {
    for id in ids.iter_ascending() {
        if out.len() >= limit {
            return;
        }
        out.push(id);
    }
}
