//! Index management methods for Collection (EPIC-009 propagation).

#[path = "index_range_bitmap.rs"]
mod range;

use super::row_reads::payload_to_index;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::index::secondary::IdSet;
use crate::index::{JsonValue, SecondaryIndex};
use crate::lock_audit::RwLock;
use crate::storage::{LogPayloadStorage, PayloadStorage};
use crate::velesql::json_path::payload_path;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::ops::Bound;
use std::sync::Arc;

/// What the index of each of `fields` holds: the ids under each value.
fn index_trees(
    payloads: &LogPayloadStorage,
    fields: &[&str],
) -> Result<Vec<BTreeMap<JsonValue, IdSet>>> {
    let mut trees: Vec<BTreeMap<JsonValue, IdSet>> = vec![BTreeMap::new(); fields.len()];
    for id in payloads.ids() {
        let Some(payload) = payload_to_index(payloads, id)? else {
            continue;
        };
        for (field, tree) in fields.iter().zip(&mut trees) {
            let value = payload_path(&payload, field);
            if let Some(key) = value.and_then(JsonValue::from_json) {
                tree.entry(key).or_default().insert(id);
            }
        }
    }
    Ok(trees)
}

/// Shared secondary-index map, matching [`QueryState::secondary_indexes`](crate::collection::types::QueryState::secondary_indexes).
type SecondaryIndexMap = Arc<RwLock<HashMap<String, SecondaryIndex>>>;

/// Index information response for API.
#[derive(Debug, Clone)]
pub struct IndexInfo {
    /// Node label.
    pub label: String,
    /// Property name.
    pub property: String,
    /// Index kind: `hash` (graph property index), `range` (graph range
    /// index) or `btree` (secondary payload index, whose `label` is
    /// `secondary`).
    pub index_type: String,
    /// Number of distinct values indexed.
    pub cardinality: usize,
    /// Estimated heap bytes of this index; the entries of one collection sum
    /// to its `indexes_memory_usage()` minus the two graph index containers'
    /// fixed size.
    pub memory_bytes: usize,
}

impl Collection {
    /// Returns the current index generation counter: how many times the
    /// collection's index set has changed since it was opened.
    #[must_use]
    pub(crate) fn index_generation(&self) -> u64 {
        self.generations
            .index_generation
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Bumps the index generation counter: the index set a plan reads has
    /// changed. `Relaxed`, as `bump_analyze_generation`.
    pub(crate) fn bump_index_generation(&self) {
        self.generations
            .index_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Creates a secondary metadata index for a payload field.
    ///
    /// When the index already exists, triggers a backfill to ensure all
    /// existing payloads are indexed (handles the case where bulk insert
    /// skipped per-point index updates).
    ///
    /// The field is recorded in [`CollectionConfig::indexed_fields`] (the
    /// persisted authority) and `config.json` is saved, so the index is rebuilt
    /// on the next [`Collection::open`] instead of silently vanishing across a
    /// restart (EPIC-081 phase 3d). The `config.json` write is skipped when the
    /// field is already tracked (a redundant re-CREATE or the restore path), so
    /// an idempotent CREATE does not rewrite + fsync the file.
    ///
    /// [`CollectionConfig::indexed_fields`]: crate::collection::types::CollectionConfig::indexed_fields
    ///
    /// # Errors
    ///
    /// The I/O error of a payload that cannot be read, or of the write of
    /// `config.json`: no index is created then, and one that exists keeps
    /// what it held. [`Error::Config`] for the field name
    /// `@velesql.point_id`, reserved for `VelesQL`'s point id: an index under
    /// it would answer `id` predicates from payloads.
    ///
    /// [`Error::Config`]: crate::error::Error::Config
    pub fn create_index(&self, field_name: &str) -> Result<()> {
        let _alive = self.alive()?;
        if field_name == crate::filter::POINT_ID_FIELD {
            return Err(crate::error::Error::Config(format!(
                "index field `{field_name}` is reserved for VelesQL's point id"
            )));
        }
        let is_new = self.build_secondary_indexes(&[field_name])? > 0;
        // Record the field in the persisted authority. `BTreeSet::insert`
        // returns `false` when the field is already tracked, so a no-op CREATE
        // does not rewrite + fsync config.json. The write guard is released at
        // the end of this statement, before `save_config` takes a read guard
        // (parking_lot RwLock is non-reentrant).
        let newly_tracked = self
            .storage
            .config
            .write()
            .indexed_fields
            .insert(field_name.to_string());
        if newly_tracked {
            self.save_config().inspect_err(|_| {
                self.storage
                    .config
                    .write()
                    .indexed_fields
                    .remove(field_name);
                if is_new {
                    self.query.secondary_indexes.write().remove(field_name);
                    self.bump_index_generation();
                }
            })?;
        }
        Ok(())
    }

    /// Builds the secondary index of each of `fields` from the payloads, each
    /// payload read once, and puts them in place, whether one was there or
    /// not — a path that skipped per-point index updates once left points out
    /// — **without** touching the persisted authority:
    /// [`create_index`](Self::create_index) then records the field in
    /// `config.indexed_fields`, for `restore_secondary_indexes_from_config`
    /// it is there, and [`Self::index_in_memory`] wants none. Returns how
    /// many of the fields had no index.
    ///
    /// The index is whole before any reader can see it, and no write lands
    /// while it is built: a filtered search builds its prefilter bitmap from
    /// the secondary indexes (`Collection::ranked_within_prefilter`), and one
    /// built from an index still empty set every candidate aside.
    ///
    /// # Errors
    ///
    /// The I/O error of a payload that cannot be read (`row_reads.rs`): the
    /// indexes are as they were.
    ///
    /// LOCK ORDER: payload_storage(3), read, held throughout →
    /// secondary_indexes(6), write.
    pub(crate) fn build_secondary_indexes(&self, fields: &[&str]) -> Result<usize> {
        if fields.is_empty() {
            return Ok(0);
        }
        let payload_storage = self.storage.payload_storage.read();
        let trees = index_trees(&payload_storage, fields)?;
        let mut indexes = self.query.secondary_indexes.write();
        let before = indexes.len();
        for (field, tree) in fields.iter().zip(trees) {
            let index = SecondaryIndex::BTree(parking_lot::RwLock::new(tree));
            indexes.insert((*field).to_string(), index);
        }
        let new = indexes.len() - before;
        drop(indexes);
        drop(payload_storage);
        if new > 0 {
            self.bump_index_generation();
        }
        #[cfg(test)]
        super::write_hooks::after_index_visible();
        Ok(new)
    }

    /// Builds the indexes of those of `fields` that have none, for a reader
    /// that walks them ([`Self::ids_in_order`]). Nothing is saved: a reader
    /// writes nothing, and the next one to open the collection builds them
    /// again.
    ///
    /// # Errors
    ///
    /// As [`Self::build_secondary_indexes`].
    pub(crate) fn index_in_memory(&self, fields: &[&str]) -> Result<()> {
        let without = |field: &&str| !self.has_secondary_index(field);
        let missing: Vec<&str> = fields.iter().copied().filter(without).collect();
        self.build_secondary_indexes(&missing).map(drop)
    }

    /// The ids of the rows whose `field` is a number of `range`, in the order
    /// of that number, or the reverse of it when `descending`; rows of one
    /// number in the order of their ids, or the reverse. At least the first
    /// `wanted` of them, or all: two numbers the index cannot tell apart are
    /// both in or both out ([`SecondaryIndex::ids_in_order`]), and the caller
    /// judges the rows.
    ///
    /// The index is built first when there is none, one dropped since
    /// included.
    ///
    /// # Errors
    ///
    /// As [`Self::build_secondary_indexes`].
    pub(crate) fn ids_in_order(
        &self,
        field: &str,
        range: (Bound<f64>, Bound<f64>),
        descending: bool,
        wanted: usize,
    ) -> Result<Vec<u64>> {
        loop {
            let ids = self.read_indexes(|indexes| {
                let index = indexes.get(field)?;
                Some(index.ids_in_order(range, descending, wanted))
            });
            if let Some(ids) = ids {
                return Ok(ids);
            }
            self.index_in_memory(&[field])?;
        }
    }

    /// Drops a secondary metadata index for a payload field.
    ///
    /// Returns `true` if the index existed (in the live map or the persisted
    /// authority) and was removed, `false` otherwise.
    ///
    /// Also removes the field from [`CollectionConfig::indexed_fields`] so the
    /// index does not resurrect on the next [`Collection::open`] (EPIC-081
    /// phase 3d). Persisting that removal is **best-effort**: a `save_config`
    /// I/O error is logged, not propagated, so the public signature stays
    /// infallible. The in-memory removal is re-persisted by the next successful
    /// `save_config`/flush, and the worst case of a failed-save-then-immediate-crash
    /// is a correct-but-unwanted index reappearing — never incorrect results.
    ///
    /// [`CollectionConfig::indexed_fields`]: crate::collection::types::CollectionConfig::indexed_fields
    #[must_use]
    pub fn drop_secondary_index(&self, field_name: &str) -> bool {
        // Through a handle whose collection was dropped, nothing is dropped.
        let Ok(_alive) = self.alive() else {
            return false;
        };
        let removed_from_map = self
            .query
            .secondary_indexes
            .write()
            .remove(field_name)
            .is_some();
        if removed_from_map {
            self.bump_index_generation();
        }
        let untracked = self
            .storage
            .config
            .write()
            .indexed_fields
            .remove(field_name);
        if untracked {
            if let Err(e) = self.save_config() {
                tracing::warn!(
                    field = field_name,
                    error = %e,
                    "drop_secondary_index: failed to persist index removal to config.json; \
                     the next flush will re-persist it"
                );
            }
        }
        removed_from_map || untracked
    }

    /// Checks whether a secondary metadata index exists for a field.
    #[must_use]
    pub fn has_secondary_index(&self, field_name: &str) -> bool {
        self.query.secondary_indexes.read().contains_key(field_name)
    }

    /// Recommends secondary indexes for scalar `ORDER BY <field>` queries
    /// (EPIC-081 phase 3a, recommendation-only).
    ///
    /// Returns one [`OrderByIndexSuggestion`] per field that drove at least
    /// `min_observations` eligible `ORDER BY <field>` queries down the
    /// exhaustive path (sorted by descending observation count, then field
    /// name). The state is derived from the **live** index, so a field whose
    /// index now fully covers the collection is *resolved* (the fast path fires)
    /// and is dropped from the advice. Remaining fields carry [`OrderByIndexState`]:
    /// `Missing` (no secondary index — `CREATE INDEX (<field>)` would enable the
    /// `O(log n + k)` fast path) or `BuiltButUncovered` (an index exists but does
    /// not fully cover the collection, so the gap is the data, not a missing
    /// index). Observation counts are cumulative since the collection was opened
    /// and do not decay.
    ///
    /// Observation-only: this never creates, drops, or mutates an index.
    ///
    /// [`OrderByIndexSuggestion`]: crate::collection::order_by_advisor::OrderByIndexSuggestion
    /// [`OrderByIndexState`]: crate::collection::order_by_advisor::OrderByIndexState
    #[must_use]
    pub(crate) fn order_by_index_advice(
        &self,
        min_observations: u64,
    ) -> Vec<crate::collection::order_by_advisor::OrderByIndexSuggestion> {
        use crate::collection::order_by_advisor::OrderByIndexSuggestion;
        // Snapshot under the advisor lock, release it before touching the
        // secondary-index lock so only one lock is ever held at a time.
        let observed = self
            .query
            .order_by_advisor
            .read()
            .observed(min_observations);
        observed
            .into_iter()
            .filter_map(|(field, observed_count)| {
                self.order_by_index_state(&field)
                    .map(|state| OrderByIndexSuggestion {
                        field,
                        observed_count,
                        state,
                    })
            })
            .collect()
    }

    /// Live advice state for `field`, derived under one read of the
    /// indexes: `Missing` when no index exists, `BuiltButUncovered` when an index
    /// exists but does not fully cover the collection, or `None` when an index
    /// exists *and* fully covers it — in which case the ordered-index fast path
    /// already serves the field, so there is nothing to advise.
    fn order_by_index_state(
        &self,
        field: &str,
    ) -> Option<crate::collection::order_by_advisor::OrderByIndexState> {
        use crate::collection::order_by_advisor::OrderByIndexState;
        self.read_indexes(|indexes| {
            let Some(index) = indexes.get(field) else {
                return Some(OrderByIndexState::Missing);
            };
            let covers = index
                .ordered_ids_if_covered(false, 0, self.size())
                .is_some();
            (!covers).then_some(OrderByIndexState::BuiltButUncovered)
        })
    }

    /// Returns the set of payload field names covered by a secondary index
    /// (issue #607).
    ///
    /// Threaded into `QueryPlan::from_query_with_stats` via
    /// `Database::build_plan_with_stats` so `IndexLookup` plan nodes are
    /// generated when an `EXPLAIN` target references an indexed column.
    /// Returns an empty set for collections with no indexes registered.
    #[must_use]
    pub fn indexed_field_names(&self) -> std::collections::HashSet<String> {
        self.query
            .secondary_indexes
            .read()
            .keys()
            .cloned()
            .collect()
    }

    /// Runs `read` on the secondary indexes as the stored payloads stand: a
    /// write moves its rows in them, and takes them back when it is refused,
    /// under the payload write guard. Every read of the ids an index holds
    /// goes through here, or holds the payload guard itself.
    ///
    /// LOCK ORDER: payload_storage(3), read → secondary_indexes(6).
    fn read_indexes<T>(&self, read: impl FnOnce(&HashMap<String, SecondaryIndex>) -> T) -> T {
        let _one_version = self.storage.payload_storage.read();
        read(&self.query.secondary_indexes.read())
    }

    /// Looks up matching point IDs for an indexed field value.
    #[must_use]
    pub fn secondary_index_lookup(&self, field_name: &str, value: &JsonValue) -> Option<Vec<u64>> {
        self.read_indexes(|indexes| {
            let SecondaryIndex::BTree(tree) = indexes.get(field_name)?;
            tree.read().get(value).map(IdSet::to_vec)
        })
    }

    /// The ids the secondary index on `field_name` holds for any of `keys`:
    /// none for a key it does not hold, and `None` when no index answers for
    /// the field, one dropped meanwhile included.
    pub(crate) fn indexed_ids<'k>(
        &self,
        field_name: &str,
        keys: impl IntoIterator<Item = &'k JsonValue>,
    ) -> Option<Vec<u64>> {
        self.read_indexes(|indexes| {
            let SecondaryIndex::BTree(tree) = indexes.get(field_name)?;
            let tree = tree.read();
            let held = keys.into_iter().filter_map(|key| tree.get(key));
            Some(held.flat_map(IdSet::to_vec).collect())
        })
    }

    /// Builds a pre-filter bitmap from a [`Filter`](crate::filter::Filter) using secondary indexes.
    ///
    /// Supports `Eq`, `Neq` (universe subtraction), `Gt`/`Gte`/`Lt`/`Lte`
    /// (range scan), `And` (intersection), and `Or` (union, only when all
    /// children resolve). Returns `None` when the condition cannot be resolved
    /// via indexes (e.g., `Not`, non-indexed fields), signalling the caller to
    /// fall back to post-filter.
    ///
    /// The values are read one after another, all under the payload read
    /// guard: every write moves its row in the indexes under the write guard,
    /// so a row that goes from one accepted value to another is in the bitmap.
    ///
    /// LOCK ORDER: payload_storage(3), read → secondary_indexes(6).
    #[must_use]
    pub(crate) fn build_prefilter_bitmap(
        &self,
        filter: &crate::filter::Filter,
    ) -> Option<roaring::RoaringBitmap> {
        let _one_version = self.storage.payload_storage.read();
        Self::bitmap_from_condition(&self.query.secondary_indexes, &filter.condition, None)
    }

    /// An ordered scan verifies the full WHERE on every candidate. A necessary
    /// equality or ID list limits how many IDs are worth reading from a range.
    /// Read under one guard, as [`Self::build_prefilter_bitmap`] is.
    pub(crate) fn ordered_range_bitmap(
        &self,
        filter: &crate::filter::Filter,
    ) -> Option<roaring::RoaringBitmap> {
        let _one_version = self.storage.payload_storage.read();
        let indexes = &self.query.secondary_indexes;
        let max_range_ids = range::required_candidate_count(indexes, &filter.condition);
        Self::bitmap_from_condition(indexes, &filter.condition, max_range_ids)
    }

    /// Recursively extracts bitmaps from conditions backed by secondary indexes.
    ///
    /// Supported conditions:
    /// - `Eq`: exact-match lookup
    /// - `Neq`: universe bitmap minus exact-match (all indexed IDs except matches)
    /// - `Gt`, `Gte`, `Lt`, `Lte`: range scan via `BTreeMap::range()`
    /// - `In`: union of per-value B-tree lookups
    /// - `Not { In }`: universe bitmap minus IN bitmap (set complement)
    /// - `And`: intersection of child bitmaps
    /// - `Or`: union of child bitmaps (all children must resolve)
    ///
    /// Returns `None` for `Not` wrapping non-`In` conditions and unsupported conditions.
    fn bitmap_from_condition(
        indexes: &SecondaryIndexMap,
        cond: &crate::filter::Condition,
        max_range_ids: Option<u64>,
    ) -> Option<roaring::RoaringBitmap> {
        match cond {
            crate::filter::Condition::Eq { field, value } => {
                Self::bitmap_for_eq_field(indexes, field, value)
            }
            crate::filter::Condition::Neq { .. } => {
                // NEQ cannot be safely pre-filtered from this index. A `universe
                // - eq` complement would be built from `all_ids_bitmap`, which
                // only contains points holding a primitive value for the field
                // — but NEQ is also TRUE where the field holds an array or an
                // object, a value of another type than any literal (a `null` or
                // absent field is UNKNOWN, rightly outside the universe). Those
                // points are not in the universe, so the complement is a strict
                // subset and a bitmap-only caller (e.g. the JOIN pre-filter)
                // would drop them. Return `None` to force a correct full-scan +
                // post-filter.
                None
            }
            crate::filter::Condition::Gt { field, value }
            | crate::filter::Condition::Gte { field, value }
            | crate::filter::Condition::Lt { field, value }
            | crate::filter::Condition::Lte { field, value } => {
                range::one_sided_bitmap(indexes, field, value, cond, max_range_ids)
            }
            crate::filter::Condition::In { field, values } => {
                Self::bitmap_for_in_field(indexes, field, values)
            }
            crate::filter::Condition::Not { condition } => {
                Self::bitmap_for_not_in(indexes, condition)
            }
            crate::filter::Condition::And { conditions } => {
                Self::bitmap_from_and(indexes, conditions, max_range_ids)
            }
            crate::filter::Condition::Or { conditions } => {
                Self::bitmap_from_or(indexes, conditions, max_range_ids)
            }
            _ => None,
        }
    }

    /// The exact bitmap of `id = n` / `id IN (...)`: the points `values`
    /// name, none of which needs an index. `None` (full scan) for an id a
    /// bitmap cannot hold, above `u32::MAX`, or a value that names no point
    /// id exactly (a fraction, a negative, an integer-valued float past
    /// 2^53 — see `value_as_point_id`).
    fn bitmap_for_point_ids(values: &[serde_json::Value]) -> Option<roaring::RoaringBitmap> {
        values
            .iter()
            .map(|value| u32::try_from(crate::filter::value_as_point_id(value)?).ok())
            .collect()
    }

    /// Looks up a single equality field in the secondary indexes.
    fn bitmap_for_eq_field(
        indexes: &SecondaryIndexMap,
        field: &str,
        value: &serde_json::Value,
    ) -> Option<roaring::RoaringBitmap> {
        if field == crate::filter::POINT_ID_FIELD {
            return Self::bitmap_for_point_ids(std::slice::from_ref(value));
        }
        let key = JsonValue::from_json(value)?;
        let guard = indexes.read();
        let index = guard.get(field)?;
        // `None` here means an indexed ID exceeded u32::MAX (incomplete bitmap);
        // propagate it so the caller falls back to a full scan. An empty bitmap
        // is a valid "no matches" pre-filter and is returned as-is.
        let bitmap = index.to_bitmap(&key);
        drop(guard);
        bitmap
    }

    /// Builds a bitmap for `IN(field, values)` by unioning per-value B-tree lookups.
    ///
    /// Acquires the secondary index read-lock once and iterates all values under
    /// the same guard. Values that don't convert to [`JsonValue`] or don't exist
    /// in the index are silently skipped (contribute empty bitmap).
    ///
    /// Time complexity: O(N × log K) where N = `values.len()`, K = index keys.
    /// Space: O(|result|) — single accumulator bitmap, no intermediate allocations.
    fn bitmap_for_in_field(
        indexes: &SecondaryIndexMap,
        field: &str,
        values: &[serde_json::Value],
    ) -> Option<roaring::RoaringBitmap> {
        if field == crate::filter::POINT_ID_FIELD {
            return Self::bitmap_for_point_ids(values);
        }
        if values.is_empty() {
            return Some(roaring::RoaringBitmap::new());
        }
        let guard = indexes.read();
        let index = guard.get(field)?;
        let mut acc = roaring::RoaringBitmap::new();
        for v in values {
            if let Some(key) = JsonValue::from_json(v) {
                // Propagate `None` (id > u32::MAX) so the whole IN falls back to scan.
                acc |= index.to_bitmap(&key)?;
            }
        }
        drop(guard);
        Some(acc)
    }

    /// `Not` conditions cannot be safely pre-filtered from this index.
    ///
    /// Like NEQ, a `universe - in` complement is built from `all_ids_bitmap`,
    /// which omits points whose field holds an array or an object — yet
    /// `NOT IN` is TRUE for those (a `null` or absent field is UNKNOWN, and
    /// rightly omitted). The complement would be a strict subset, so a
    /// bitmap-only caller (e.g. the JOIN pre-filter) would drop real matches.
    /// Always return `None` to force a correct full-scan + post-filter.
    #[allow(clippy::unnecessary_wraps)] // Reason: uniform Option return for bitmap_from_condition dispatch
    fn bitmap_for_not_in(
        _indexes: &SecondaryIndexMap,
        _inner: &crate::filter::Condition,
    ) -> Option<roaring::RoaringBitmap> {
        None
    }

    fn bitmap_from_and(
        indexes: &SecondaryIndexMap,
        conditions: &[crate::filter::Condition],
        max_range_ids: Option<u64>,
    ) -> Option<roaring::RoaringBitmap> {
        if let Some((field, low, high)) = range::inclusive_index_bounds(conditions) {
            use std::ops::Bound::Included;
            return range::indexed_range(
                indexes,
                field,
                Included(&low),
                Included(&high),
                max_range_ids,
            );
        }
        // Children that cannot be pre-filtered are skipped: for AND that
        // yields a superset bitmap, which the post-filter narrows — same
        // contract as before. Intersect smallest-first and in place: the
        // AST-order fold allocated a fresh bitmap per child and could grind
        // a 10-row Eq child against a million-row range child first.
        let mut bitmaps: Vec<roaring::RoaringBitmap> = conditions
            .iter()
            .filter_map(|cond| Self::bitmap_from_condition(indexes, cond, max_range_ids))
            .collect();
        bitmaps.sort_unstable_by_key(roaring::RoaringBitmap::len);
        let mut iter = bitmaps.into_iter();
        let mut result = iter.next()?;
        for bm in iter {
            result &= &bm;
            if result.is_empty() {
                break;
            }
        }
        Some(result)
    }

    /// Unions bitmaps from OR-ed conditions.
    ///
    /// If ANY child returns `None` (cannot be pre-filtered), the entire OR
    /// must return `None` because the union would be incomplete -- the
    /// post-filter must evaluate the full OR instead.
    fn bitmap_from_or(
        indexes: &SecondaryIndexMap,
        conditions: &[crate::filter::Condition],
        max_range_ids: Option<u64>,
    ) -> Option<roaring::RoaringBitmap> {
        let mut result = roaring::RoaringBitmap::new();
        for cond in conditions {
            let bm = Self::bitmap_from_condition(indexes, cond, max_range_ids)?;
            result |= bm;
        }
        Some(result)
    }

    /// Create a property index for O(1) equality lookups.
    ///
    /// # Arguments
    ///
    /// * `label` - Node label to index (e.g., "Person")
    /// * `property` - Property name to index (e.g., "email")
    ///
    /// # Errors
    ///
    /// Returns Ok(()) on success. Index creation is idempotent.
    #[allow(clippy::unnecessary_wraps)] // Reason: Public API contract — callers expect Result
    pub fn create_property_index(&self, label: &str, property: &str) -> Result<()> {
        let _alive = self.alive()?;
        let mut index = self.graph.property_index.write();
        index.create_index(label, property);
        drop(index);
        self.graph
            .property_index_dirty
            .store(true, std::sync::atomic::Ordering::Release);
        self.bump_index_generation();
        Ok(())
    }

    /// Create a range index for O(log n) range queries.
    ///
    /// # Arguments
    ///
    /// * `label` - Node label to index (e.g., "Event")
    /// * `property` - Property name to index (e.g., "timestamp")
    ///
    /// # Errors
    ///
    /// Returns Ok(()) on success. Index creation is idempotent.
    #[allow(clippy::unnecessary_wraps)] // Reason: Public API contract — callers expect Result
    pub fn create_range_index(&self, label: &str, property: &str) -> Result<()> {
        let _alive = self.alive()?;
        let mut index = self.graph.range_index.write();
        index.create_index(label, property);
        drop(index);
        self.graph
            .range_index_dirty
            .store(true, std::sync::atomic::Ordering::Release);
        self.bump_index_generation();
        Ok(())
    }

    /// Check if a property index exists.
    #[must_use]
    pub fn has_property_index(&self, label: &str, property: &str) -> bool {
        self.graph.property_index.read().has_index(label, property)
    }

    /// Check if a range index exists.
    #[must_use]
    pub fn has_range_index(&self, label: &str, property: &str) -> bool {
        self.graph.range_index.read().has_index(label, property)
    }

    /// List all indexes on this collection.
    #[must_use]
    pub fn list_indexes(&self) -> Vec<IndexInfo> {
        let mut indexes = Vec::new();

        // Secondary indexes (metadata field indexes created via create_index)
        let sec_indexes = self.query.secondary_indexes.read();
        for (field, index) in sec_indexes.iter() {
            indexes.push(IndexInfo {
                label: "secondary".to_string(),
                property: field.clone(),
                index_type: "btree".to_string(),
                cardinality: index.cardinality(),
                memory_bytes: index.memory_usage(),
            });
        }
        drop(sec_indexes);

        // LOCK ORDER: property_index(7) read — then range_index(7) read.
        // Same level, reads-only; canonical order prevents deadlock.
        let prop_index = self.graph.property_index.read();
        for (label, property) in prop_index.indexed_properties() {
            let cardinality = prop_index.cardinality(&label, &property).unwrap_or(0);
            let memory_bytes = prop_index
                .index_memory_usage(&label, &property)
                .unwrap_or(0);
            indexes.push(IndexInfo {
                label,
                property,
                index_type: "hash".to_string(),
                cardinality,
                memory_bytes,
            });
        }
        // Released before `range_index` is taken, so the two order-7 reads no
        // longer overlap at all.
        drop(prop_index);

        // List range indexes
        let range_idx = self.graph.range_index.read();
        for (label, property) in range_idx.indexed_properties() {
            let cardinality = range_idx.cardinality(&label, &property).unwrap_or(0);
            let memory_bytes = range_idx.index_memory_usage(&label, &property).unwrap_or(0);
            indexes.push(IndexInfo {
                label,
                property,
                index_type: "range".to_string(),
                cardinality,
                memory_bytes,
            });
        }
        drop(range_idx);

        indexes
    }

    /// Drop an index (either property or range).
    ///
    /// # Arguments
    ///
    /// * `label` - Node label
    /// * `property` - Property name
    ///
    /// # Returns
    ///
    /// Ok(true) if an index was dropped, Ok(false) if no index existed.
    ///
    /// # Errors
    ///
    /// Returns an error if underlying index stores fail while dropping.
    #[allow(clippy::unnecessary_wraps)] // Reason: Public API contract — callers expect Result
    pub fn drop_index(&self, label: &str, property: &str) -> Result<bool> {
        let _alive = self.alive()?;
        // Try property index first
        let dropped_prop = self
            .graph
            .property_index
            .write()
            .drop_index(label, property);
        if dropped_prop {
            self.graph
                .property_index_dirty
                .store(true, std::sync::atomic::Ordering::Release);
            self.bump_index_generation();
            return Ok(true);
        }

        // Try range index
        let dropped_range = self.graph.range_index.write().drop_index(label, property);
        if dropped_range {
            self.graph
                .range_index_dirty
                .store(true, std::sync::atomic::Ordering::Release);
            self.bump_index_generation();
        }
        Ok(dropped_range)
    }

    /// Estimated heap bytes of the secondary, graph property and graph range
    /// indexes — every index [`Self::list_indexes`] lists. The HNSW graph and
    /// the BM25 index are not counted (they carry no size accounting).
    #[must_use]
    pub fn indexes_memory_usage(&self) -> usize {
        // LOCK ORDER: secondary_indexes(6), then property_index(7) and
        // range_index(7) — each read released before the next is taken.
        let secondary_mem: usize = self
            .query
            .secondary_indexes
            .read()
            .values()
            .map(crate::index::SecondaryIndex::memory_usage)
            .sum();
        let prop_mem = self.graph.property_index.read().memory_usage();
        let range_mem = self.graph.range_index.read().memory_usage();
        secondary_mem + prop_mem + range_mem
    }

    /// Reorders HNSW graph nodes in BFS traversal order for improved cache locality.
    ///
    /// After bulk insertion, nodes are stored in insertion order. Calling this
    /// method reorders both the vector buffer and all adjacency lists so nodes
    /// that are close in the graph are also close in memory, reducing L2/L3
    /// cache misses during search traversal by 15–30% on indices ≥ 1 000 vectors.
    ///
    /// Also builds a PDX block-columnar layout for SIMD-parallel distance
    /// computation (see `reorder_for_locality` in `ARCHITECTURE.md`).
    ///
    /// # When to call
    ///
    /// Call once after bulk-loading vectors into a new collection, before the
    /// collection is opened for queries. Incremental inserts invalidate the
    /// locality benefit; re-call after the next compaction if latency regresses.
    /// No-op for collections with fewer than 1 000 vectors.
    ///
    /// # Durability
    ///
    /// The permutation is persisted before this returns, and that is not
    /// optional. Since `.vectors` became the graph's arena, the permutation
    /// lands in the **durable** store the moment it runs, while the adjacency
    /// it must stay consistent with lives in `.graph`. Leaving the save to a
    /// later `flush_full` opened a window in which a crash left every node id
    /// resolving to the wrong vector -- silently, since both files parse.
    /// Measured before the fix: `.vectors` modified, `.graph` untouched.
    ///
    /// Before the arena adoption the permutation touched a disposable
    /// `hnsw-{token}.arena`, so no such window existed and no save was needed
    /// here.
    ///
    /// A stop or a refused write between the permutation and the end of the
    /// save still leaves the files apart. The next open is asked beforehand to
    /// compare every row, and mends them (`storage::index_recheck`).
    ///
    /// LOCK ORDER: the queues' locks, released; then the index's
    /// maintenance(0b) → as [`Self::save_changed_hnsw`].
    ///
    /// # Errors
    ///
    /// Returns an error if vector storage reordering fails, or if the
    /// reordered index cannot be persisted.
    pub fn reorder_for_locality(&self) -> Result<()> {
        let _alive = self.alive()?;
        // The save below would otherwise persist mappings the async builder
        // registered for ids not yet in the graph (see
        // `compact_vector_storage`); draining first also lets the renumbering
        // cover them.
        self.drain_async_index_builder()?;
        // Before the save: a flush must not wait for a vacuum this waits for.
        let renumbering = self.storage.index.renumbering();
        self.save_changed_hnsw(|| renumbering.reorder())
    }
}
