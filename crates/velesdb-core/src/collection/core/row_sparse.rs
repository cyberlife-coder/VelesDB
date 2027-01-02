//! The sparse vectors a row write leaves its rows with: written to the WAL of
//! each index, then put in the indexes.
//!
//! What a write stores is grouped by index ([`ByIndex`]) before anything is
//! written, so it costs one append, and one sync, per index it touches,
//! however many rows it has.

use std::borrow::Cow;
use std::collections::BTreeMap;

use super::rows::AbsentFields;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::index::sparse::{SparseInvertedIndex, SparseVector};
use crate::point::Point;

/// The sparse vectors to store, by index then by row, each in its normal form:
/// the WAL and the index hold the same one.
type ByIndex<'p> = BTreeMap<&'p str, BTreeMap<u64, Cow<'p, SparseVector>>>;

/// The rows to take out of each index, with its name.
type Leaving = Vec<(String, Vec<u64>)>;

impl Collection {
    /// The sparse vectors of written rows, as `absent` says: each row left
    /// with exactly the ones its last occurrence carries, or those added, by
    /// name, to the ones it stores. Every row write calls it last in the hold
    /// of its stores ([`RowStores`](super::size::RowStores)), whichever its
    /// vector or its payload went to: the kinds of collection cannot disagree
    /// on what a write does to a row's sparse vectors, and no read finds a row
    /// between its payload and its sparse vectors.
    ///
    /// # Errors
    ///
    /// The refusal of one of the sparse WALs, with no sparse index changed.
    ///
    /// LOCK ORDER: payload_storage(3, held by the caller) →
    /// sparse_indexes(9) → sparse_wal(9a).
    pub(super) fn write_row_sparse<'p>(
        &self,
        rows: impl Iterator<Item = &'p Point>,
        absent: AbsentFields,
    ) -> Result<()> {
        if absent.keeps_sparse() {
            let stored = by_index(rows)?;
            if stored.is_empty() {
                return Ok(());
            }
            return self.change_sparse(&stored, |_| Leaving::new());
        }
        let latest: BTreeMap<u64, &Point> = rows.map(|row| (row.id, row)).collect();
        let stored = by_index(latest.values().copied())?;
        self.change_sparse(&stored, |indexes| leaving(indexes, &latest))
    }

    /// Stores `stored`, and takes out of each index the rows `leaving` finds
    /// in them: all of it in the WALs, then in the indexes.
    // The indexes stay locked from the append to the change they record: a
    // compaction takes this lock through its reset, and would otherwise save
    // the index without the change and then drop its record.
    #[expect(clippy::significant_drop_tightening)]
    fn change_sparse(
        &self,
        stored: &ByIndex<'_>,
        leaving: impl FnOnce(&BTreeMap<String, SparseInvertedIndex>) -> Leaving,
    ) -> Result<()> {
        let mut indexes = self.query.sparse_indexes.write();
        let leaving = leaving(&indexes);
        self.sparse_wal_batch().all_or_none(|batch| {
            for (name, ids) in &leaving {
                batch.deletes(&self.sparse_wal_path(name), ids)?;
            }
            for (name, rows) in stored {
                let entries: Vec<_> = rows.iter().map(|(&id, vector)| (id, &**vector)).collect();
                batch.upserts(&self.sparse_wal_path(name), &entries)?;
            }
            Ok(())
        })?;
        for (name, ids) in leaving {
            indexes.entry(name).or_default().delete_all(&ids);
        }
        for (&name, rows) in stored {
            indexes.entry(name.to_owned()).or_default().upsert(rows);
        }
        Ok(())
    }
}

/// The sparse vectors of `rows`, by index. Of two for one row in one index,
/// the last.
fn by_index<'p>(rows: impl Iterator<Item = &'p Point>) -> Result<ByIndex<'p>> {
    let mut stored = ByIndex::new();
    for row in rows {
        for (name, vector) in row.sparse_vectors.iter().flatten() {
            let of_index = stored.entry(name).or_default();
            of_index.insert(row.id, vector.normal_form()?);
        }
    }
    Ok(stored)
}

/// Per index, the rows of `latest` it holds although their new version
/// carries no vector for it.
fn leaving(
    indexes: &BTreeMap<String, SparseInvertedIndex>,
    latest: &BTreeMap<u64, &Point>,
) -> Leaving {
    let names = |row: &Point, name: &String| {
        let vectors = row.sparse_vectors.as_ref();
        vectors.is_some_and(|vectors| vectors.contains_key(name))
    };
    indexes
        .iter()
        .filter_map(|(name, index)| {
            let left = latest.values().filter(|row| !names(row, name));
            let ids: Vec<u64> = left
                .map(|row| row.id)
                .filter(|&id| index.contains(id))
                .collect();
            (!ids.is_empty()).then(|| (name.clone(), ids))
        })
        .collect()
}
