//! Scroll cursor for paginated iteration over collection points.
//!
//! Provides `ScrollBatch` and `Collection::scroll_batch` for deterministic,
//! ascending-ID iteration with optional payload filtering.

use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::filter::Filter;
use crate::point::Point;

/// Result of a single scroll batch operation.
///
/// Contains the points in this batch (ascending ID order) and the cursor
/// position for resuming iteration.
#[derive(Debug, Clone)]
pub struct ScrollBatch {
    /// Points in this batch, ordered by ascending ID.
    pub points: Vec<Point>,
    /// Cursor for the next batch (`None` if no more points).
    /// This is the ID of the last point in this batch.
    pub next_cursor: Option<u64>,
}

impl Collection {
    /// Returns the next batch of points starting after `cursor`.
    ///
    /// - `cursor`: `None` to start from the beginning, `Some(id)` to resume
    ///   after the given point ID (exclusive).
    /// - `batch_size`: Maximum number of points to return. Must be > 0.
    /// - `filter`: Optional payload filter. Points not matching are skipped.
    ///
    /// Points are returned in ascending ID order for deterministic iteration.
    /// The points are the collection's rows ([`Collection::all_point_ids`]),
    /// read whole: each with its vector, its payload and its sparse vectors,
    /// as [`Collection::get`] returns it. A TTL-expired one is skipped.
    ///
    /// # Errors
    ///
    /// Returns `Error::Config` if `batch_size` is 0.
    pub fn scroll_batch(
        &self,
        cursor: Option<u64>,
        batch_size: usize,
        filter: Option<&Filter>,
    ) -> Result<ScrollBatch> {
        if batch_size == 0 {
            return Err(Error::Config(
                "batch_size must be greater than 0".to_string(),
            ));
        }

        // The collection's rows, ascending (`all_point_ids`): a vector
        // collection's payload without a vector is no row, and is not
        // listed. Binary search via partition_point is O(log N) per batch.
        let ids = self.all_point_ids();

        let start = match cursor {
            Some(c) => ids.partition_point(|&id| id <= c),
            None => 0,
        };

        let candidates = &ids[start..];
        let points = self
            .hold_rows()
            .first_whole(candidates, batch_size, filter)?;

        let next_cursor = points.last().map(|p| p.id);
        Ok(ScrollBatch {
            points,
            next_cursor,
        })
    }
}
