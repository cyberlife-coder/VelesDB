//! Which rows of a merged answer a read may count toward its page.

use super::{Counting, IndexAnswer, Merged, PendingSnapshot};
use crate::collection::search::rewritten::WritesSeen;
use crate::distance::DistanceMetric;
use crate::scored_result::ScoredResult;

/// The rows 1 at the distance 1 and 2 at 5, of an index asked for `asked` that
/// gave all it holds or not; then whether a read may count the row 2, the
/// waiting row 7 before it, and the same after it.
fn counted(asked: usize, gave_all: bool) -> [bool; 3] {
    let pending = PendingSnapshot::new(vec![7], WritesSeen::default());
    let rows = vec![ScoredResult::new(1, 1.0), ScoredResult::new(2, 5.0)];
    let answer = IndexAnswer { rows, asked };
    let counting = Counting::of(&answer, &pending, DistanceMetric::Euclidean, || gave_all);
    let merged = Merged {
        counting,
        ..Merged::indexed(Vec::new())
    };
    [(2, 5.0), (7, 3.0), (7, 6.0)]
        .map(|(id, score)| merged.counts(&ScoredResult::new(id, score), false))
}

/// A full answer vouches for the scores up to its last row.
#[test]
fn a_full_answer_vouches_for_a_waiting_row_before_its_last() {
    assert_eq!(counted(2, false), [true, true, false]);
}

/// A short one, which a cut walk gave, vouches for its own rows alone, however
/// far the last of them.
#[test]
fn a_short_answer_vouches_for_no_waiting_row() {
    assert_eq!(counted(3, false), [true, false, false]);
}

/// A short one that leaves no row out vouches for them all.
#[test]
fn a_short_answer_that_leaves_nothing_out_vouches_for_every_row() {
    assert_eq!(counted(3, true), [true, true, true]);
}
