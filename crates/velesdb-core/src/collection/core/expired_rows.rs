//! The rows a TTL expired: no read returns them, and they stay stored until a
//! sweep removes them.
//!
//! They are found by the secondary index of their expiry
//! ([`Collection::ids_in_order`]), which every write of a payload keeps: to
//! ask whether there is one costs a descent of the index, whatever the number
//! of rows that expire later.

use rustc_hash::FxHashSet;
use std::ops::Bound;

use super::row_changes::RowSelection;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::expiry::{is_expired, now_unix_secs, EXPIRES_AT_KEY};

/// How many expired rows a sweep removes in one write: what another write
/// waits for.
const REMOVED_AT_ONCE: usize = 1_024;

impl Collection {
    /// Removes the rows a TTL expired, and returns how many. A row written
    /// again meanwhile, with no expiry or a later one, stays: each is judged
    /// as it is when it is removed (`row_changes.rs`).
    ///
    /// # Errors
    ///
    /// Those of [`Self::delete`]; the rows removed before it are gone. That
    /// of a payload that cannot be read, when the index must be built.
    pub(crate) fn delete_expired(&self) -> Result<usize> {
        let mut removed = 0;
        for ids in self.expired_ids(usize::MAX)?.chunks(REMOVED_AT_ONCE) {
            let expired = RowSelection::expired_among(ids.to_vec());
            removed += self.delete_selected(&expired)?.len();
        }
        Ok(removed)
    }

    /// How many live rows the collection holds: its size, without those a TTL
    /// expired.
    ///
    /// # Errors
    ///
    /// That of a payload that cannot be read, when the index must be built.
    pub(crate) fn live_size(&self) -> Result<usize> {
        let universe = self.row_universe();
        let is_row = |id: &&u64| {
            let has_vector = self.storage.held_vector_ids.contains(**id);
            universe.admits(has_vector, true)
        };
        let expired = self.expired_ids(usize::MAX)?;
        Ok(self
            .size()
            .saturating_sub(expired.iter().filter(is_row).count()))
    }

    /// Those of `ids` whose payload says that they expired. When no row of
    /// the collection did, no payload is read.
    ///
    /// # Errors
    ///
    /// That of a payload that cannot be read, when the index must be built.
    pub(crate) fn expired_among(&self, ids: &[u64]) -> Result<FxHashSet<u64>> {
        let mut expired = FxHashSet::default();
        if ids.is_empty() || self.expired_ids(1)?.is_empty() {
            return Ok(expired);
        }
        let now_secs = now_unix_secs();
        self.each_payload(
            ids,
            |_, has_payload| has_payload,
            |id, payload| {
                if is_expired(payload.as_ref(), now_secs) {
                    expired.insert(id);
                }
            },
        );
        Ok(expired)
    }

    /// The ids under the expiries reached: `wanted` of them, or all.
    fn expired_ids(&self, wanted: usize) -> Result<Vec<u64>> {
        // Reason: seconds since the epoch are far under 2^53.
        #[allow(clippy::cast_precision_loss)]
        let now = now_unix_secs() as f64;
        let reached = (Bound::Unbounded, Bound::Included(now));
        self.ids_in_order(EXPIRES_AT_KEY, reached, false, wanted)
    }
}

#[cfg(test)]
#[path = "expired_rows_tests.rs"]
mod tests;
