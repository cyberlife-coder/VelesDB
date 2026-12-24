//! Which points of a joined collection a JOIN reads — those its rows' keys
//! name, or all of them, cached — for `velesql::hash_join`, which joins them.

use std::cell::LazyCell;
use std::collections::HashSet;
use std::sync::Arc;

use crate::collection::Collection;
use crate::index::JsonValue;
use crate::velesql::{JoinClause, JoinKeys, JoinSide};
use crate::{Error, Result, SearchResult};

use super::query_engine_join::JoinStep;
use super::Database;

/// One cached joined collection's points, with the counters they were read
/// under.
///
/// See `Database::join_store_cache` (CACHE-03) for the validity contract.
pub(super) struct JoinStoreEntry {
    /// `(schema_version, write_generation)` read *before* the points were
    /// read, so a mutation racing the read can only make the entry look stale.
    stamp: (u64, u64),
    /// The shared points, with the null columns they give an unmatched row,
    /// cloned out cheaply per query.
    side: Arc<JoinSide>,
}

impl Database {
    /// `results` joined with `join`'s collection, on any column and for every
    /// join type, by [`hash_join`](crate::velesql::hash_join), at most
    /// `step.row_budget` rows. The joined points are the whole side, or, where
    /// the rows' keys alone name them ([`Self::matching_ids`]), those: the
    /// rows are the same, as the whole side is then read only for the null
    /// columns of a LEFT row without a match.
    pub(super) fn execute_single_join(
        &self,
        results: Vec<SearchResult>,
        join: &JoinClause,
        step: &JoinStep<'_>,
    ) -> Result<Vec<SearchResult>> {
        let collection = self.resolve_collection(&join.table)?;
        let keys = JoinKeys::of(join).ok_or_else(|| Error::join_without_key(&join.table))?;
        let whole = LazyCell::new(|| self.join_side_points(&join.table, &collection, step.pushed));
        let matching = Self::matching_ids(&results, join, &keys, step, &collection)
            .map(|ids| JoinSide::new(collection.get(&ids).into_iter().flatten().collect()));
        Ok(crate::velesql::hash_join(
            results,
            matching.as_ref().unwrap_or_else(|| &whole),
            &|| whole.null_columns(),
            join,
            &keys,
            step.prior_aliases,
            step.row_budget,
        ))
    }

    /// The ids of the joined points that can match a row of `rows`, ascending,
    /// when the rows' keys tell them without reading the side: the keys
    /// themselves for the FROM row's `id` joined on `id`, else a lookup per
    /// distinct key in the joined column's secondary index. `None` reads the
    /// whole side: for a RIGHT or FULL join, which keeps the points without a
    /// match, for a join after one, which has a row for each point of that
    /// side, and for a side a pushed predicate filters.
    fn matching_ids(
        rows: &[SearchResult],
        join: &JoinClause,
        keys: &JoinKeys,
        step: &JoinStep<'_>,
        collection: &Collection,
    ) -> Option<Vec<u64>> {
        if !step.pushed.is_empty() || step.after_outer_join || join.keeps_unmatched_side_rows() {
            return None;
        }
        let mut ids = if keys.side == "id" {
            Self::ids_named(rows, keys, step.prior_aliases)?
        } else {
            Self::ids_indexed(rows, keys, collection)?
        };
        ids.sort_unstable();
        ids.dedup();
        Some(ids)
    }

    /// The ids `rows`' keys are, when the base key is the FROM row's `id`.
    fn ids_named(
        rows: &[SearchResult],
        keys: &JoinKeys,
        prior_aliases: &[&str],
    ) -> Option<Vec<u64>> {
        let side = keys.base.table.as_deref();
        let of_from = side.is_none_or(|side| prior_aliases.first() == Some(&side));
        (of_from && keys.base.column == "id").then(|| {
            rows.iter()
                .filter_map(|row| keys.base_value(row)?.as_u64())
                .collect()
        })
    }

    /// The ids the joined column's secondary index holds for `rows`' keys: at
    /// least those that match, as the index keys a number by its `f64`, which
    /// two integers past 2^53 may share, and still names an expired point.
    /// `None` when no index answers for the column — it keys a field by its
    /// literal name, never a dotted path — or for a key, as it keys no array
    /// or object.
    fn ids_indexed(
        rows: &[SearchResult],
        keys: &JoinKeys,
        collection: &Collection,
    ) -> Option<Vec<u64>> {
        if keys.side.contains('.') || !collection.indexed_field_names().contains(&keys.side) {
            return None;
        }
        let distinct = rows
            .iter()
            .filter_map(|row| keys.base_value(row).filter(|value| !value.is_null()))
            .map(|value| JsonValue::from_json(&value))
            .collect::<Option<HashSet<_>>>()?;
        let held = |key: &JsonValue| collection.secondary_index_lookup(&keys.side, key);
        Some(distinct.iter().filter_map(held).flatten().collect())
    }

    /// Every live point of `collection`, read again only when the collection
    /// changed since the cached copy was read.
    ///
    /// The `(schema_version, write_generation)` stamp is read *before* the
    /// points: a mutation racing the read can only make the cached entry look
    /// older than it is, forcing a new read on the next query — never a stale
    /// hit. Collections carrying TTL points are never cached, because expiry
    /// is evaluated lazily at read time and does not bump `write_generation`.
    pub(super) fn cached_join_points(&self, name: &str, collection: &Collection) -> Arc<JoinSide> {
        let stamp = (
            self.schema_version
                .load(std::sync::atomic::Ordering::Acquire),
            collection.write_generation(),
        );
        if let Some(entry) = self.join_store_cache.read().get(name) {
            if entry.stamp == stamp {
                return Arc::clone(&entry.side);
            }
        }

        let side = Arc::new(JoinSide::new(Self::fetch_join_points(collection)));
        if !Self::points_carry_ttl(side.points()) {
            self.join_store_cache.write().insert(
                name.to_string(),
                JoinStoreEntry {
                    stamp,
                    side: Arc::clone(&side),
                },
            );
        }
        side
    }

    /// The joined collection's points a join reads: every live point,
    /// cached while the collection is unchanged, or those the predicates
    /// pushed to that side keep.
    fn join_side_points(
        &self,
        name: &str,
        collection: &Collection,
        pushed: &[crate::velesql::Condition],
    ) -> Arc<JoinSide> {
        if pushed.is_empty() {
            self.cached_join_points(name, collection)
        } else {
            Arc::new(JoinSide::new(Self::filtered_join_points(
                collection, pushed,
            )))
        }
    }

    /// Returns `true` if any point carries the reserved durable-TTL payload key.
    fn points_carry_ttl(points: &[crate::Point]) -> bool {
        points.iter().any(|p| {
            p.payload
                .as_ref()
                .and_then(serde_json::Value::as_object)
                .is_some_and(|map| map.contains_key(crate::collection::expiry::EXPIRES_AT_KEY))
        })
    }
}
