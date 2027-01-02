//! The rows of a vector collection, all replaced at once.

use rustc_hash::FxHashSet;

use super::rows::AbsentFields;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::Report;
use crate::error::Result;
use crate::point::Point;

impl Collection {
    /// What [`Self::replace_rows`] asks of its points before any write: what
    /// an upsert asks, and that they fit under the cap by themselves.
    ///
    /// # Errors
    ///
    /// As [`Self::upsert`].
    pub(crate) fn check_replacing_rows(&self, points: &[Point]) -> Result<()> {
        self.enforce_size(ids_of(points).len())?;
        self.validate_vector_rows(points)
    }

    /// Makes `points` the rows of this vector collection, and no other. They
    /// are written first, in one write, and the others removed then, so a
    /// failure in between has lost none of them. Meanwhile the collection may
    /// hold more vectors than its cap.
    ///
    /// # Errors
    ///
    /// Those of [`Self::check_replacing_rows`], with nothing written; those of
    /// a log.
    pub(crate) fn replace_rows(&self, points: &[Point]) -> Result<()> {
        self.check_replacing_rows(points)?;
        self.store_checked_rows(points)?;
        self.delete_all_but(&ids_of(points))
    }

    /// The write of `points`, as an upsert makes it once it checked them.
    fn store_checked_rows(&self, points: &[Point]) -> Result<()> {
        let storage_mode = self.storage.config.read().storage_mode;
        self.run_write(|| {
            self.write_vector_rows(points, &[], storage_mode, AbsentFields::Replace)?;
            Ok((Report::Upserted(points.len()), ()))
        })
    }

    /// Deletes every stored id but `kept`, a payload without a row included.
    fn delete_all_but(&self, kept: &FxHashSet<u64>) -> Result<()> {
        let mut others = self.stored_ids();
        others.retain(|id| !kept.contains(id));
        if others.is_empty() {
            return Ok(());
        }
        self.delete(&others)
    }
}

fn ids_of(points: &[Point]) -> FxHashSet<u64> {
    points.iter().map(|point| point.id).collect()
}
