//! Which rows of a merged answer a read may count toward its page.

use super::{Counting, IndexAnswer, Merged, PendingSnapshot};
use crate::distance::DistanceMetric;
use crate::scored_result::ScoredResult;

/// A full answer vouches for the scores up to its last row; a short one, which
/// a cut walk gave, for none but its own rows, however far the last of them.
#[test]
fn only_a_full_answer_vouches_for_a_waiting_row_before_its_last() {
    let pending = PendingSnapshot::new(vec![7], 1_000);
    let counted = |asked: usize| {
        let rows = vec![ScoredResult::new(1, 1.0), ScoredResult::new(2, 5.0)];
        let answer = IndexAnswer { rows, asked };
        let counting = Counting::of(&answer, &pending, DistanceMetric::Euclidean);
        let merged = Merged {
            rows: Vec::new(),
            counting,
        };
        [(2, 5.0), (7, 3.0), (7, 6.0)]
            .map(|(id, score)| merged.counts(&ScoredResult::new(id, score), false))
    };

    assert_eq!(counted(2), [true, true, false], "a full answer");
    assert_eq!(counted(3), [true, false, false], "a short one");
}
