//! What an upsert leaves behind, and soft delete — shared by `HnswIndex` and
//! `NativeHnswIndex`.
//!
//! Neither index allocates a slot here: the graph's arena hands out every
//! slot, and the mappings follow it through `ShardedMappings::assign` (#2246).

use super::native::admitted::Admitted;
use super::native_inner::NativeHnswInner;
use super::sharded_mappings::ShardedMappings;

/// Where an upsert placed an id: the slot now holding its vector, and the
/// slot it held before, if it was already mapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpsertResult {
    /// The slot now holding the id's vector.
    pub idx: usize,
    /// The slot the id held before this upsert, now a tombstone.
    pub old_idx: Option<usize>,
}

/// Soft-deletes a single ID: removes it from the mappings.
///
/// Returns `true` if the ID existed and was removed, `false` if it was
/// already absent. The HNSW graph node itself is left in place — it becomes
/// a tombstone that is filtered out during search via the reverse mapping.
/// Its vector stays in `ContiguousVectors` until [`vacuum`] reclaims it.
///
/// Shared by `HnswIndex::remove` and `NativeHnswIndex::remove` (identical
/// bodies, #448 Group F consolidation).
///
/// `_graph` borrows the index's graph from the guard its caller holds, so the
/// guard outlives both map writes. A renumber (`reorder_for_locality`, or
/// `vacuum` while it re-maps) re-maps under the write guard; one that runs
/// during this delete could map `id` again, or erase the reverse entry of the
/// id that took its slot. As with `Placed`, the
/// borrow proves a borrow of some graph (through its guard, for an index's
/// own), not that it is this index's graph: each caller keeps an index's guard
/// and its mappings together.
///
/// [`vacuum`]: crate::index::HnswIndex::vacuum
#[inline]
pub(crate) fn soft_delete(mappings: &ShardedMappings, id: u64, _graph: &NativeHnswInner) -> bool {
    mappings.remove(id).is_some()
}

/// The widest `ef` a walk widened past nodes no id maps is given: the cap
/// the bitmap search's retry uses too.
const WIDEST_EF: usize = 10_000;

/// How wide to walk again when nodes no id maps left a walk `ef` wide with too few.
///
/// A delete or an upsert leaves the point's old node in the graph, mapped to no id,
/// until `vacuum`. A search refuses those nodes, so a neighbourhood dense with them
/// can leave fewer than it needs. Past [`WIDEST_EF`], `vacuum` is the remedy.
pub(crate) fn width_past_unmapped(ef: usize) -> usize {
    ef.saturating_mul(2).min(WIDEST_EF).max(ef)
}

/// What a search that needs `needed` nodes finds, `first` being what a walk `ef`
/// wide found: walked again, once, when it lacks some
/// ([`width_past_unmapped`]).
pub(crate) fn walked_past_unmapped(
    first: Admitted,
    needed: usize,
    ef: usize,
    walk: impl FnOnce(usize) -> Admitted,
) -> Admitted {
    let wide = width_past_unmapped(ef);
    if first.lacks(needed) && wide > ef {
        return walk(wide);
    }
    first
}

#[cfg(test)]
#[path = "upsert_tests.rs"]
mod tests;
