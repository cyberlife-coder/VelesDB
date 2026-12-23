//! The one order a read without an `ORDER BY` returns its rows in: ascending
//! id, whichever route finds them — a full scan, a secondary index, the
//! payload mirror. A page is then a window of that order whatever its
//! `OFFSET` and `LIMIT`, although both help choose the route.

/// How many ids the first run sorts: enough for an ordinary page.
const FIRST_RUN: usize = 1024;

/// How many times as long each later run is as all those before it.
const RUN_GROWTH: usize = 7;

/// `ids`, read in ascending order. The ids are sorted a run at a time as
/// they are read, so a scan that stops after its page has partitioned them
/// once and sorted that page's run alone, not the whole collection.
pub(in crate::collection::search::query) struct AscendingIds {
    ids: Vec<u64>,
    /// How many leading ids are the smallest, in order.
    sorted: usize,
    next: usize,
}

impl AscendingIds {
    pub(in crate::collection::search::query) fn new(ids: Vec<u64>) -> Self {
        Self {
            ids,
            sorted: 0,
            next: 0,
        }
    }

    /// Puts the smallest ids left behind those already sorted.
    fn sort_next_run(&mut self) {
        let left = &mut self.ids[self.sorted..];
        let run = FIRST_RUN.max(self.sorted.saturating_mul(RUN_GROWTH));
        let run = run.min(left.len());
        if run < left.len() {
            left.select_nth_unstable(run);
        }
        left[..run].sort_unstable();
        self.sorted += run;
    }
}

impl Iterator for AscendingIds {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        if self.next == self.sorted {
            self.sort_next_run();
        }
        let id = self.ids[..self.sorted].get(self.next).copied()?;
        self.next += 1;
        Some(id)
    }
}

#[cfg(test)]
#[path = "ascending_ids_tests.rs"]
mod tests;
