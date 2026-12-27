//! What ends a vector read: its page full, or every vector it can reach read
//! — never a candidate budget spent on rows a filter refuses, nor an answer
//! of rows outside the set the read is restricted to.

use super::tests::{crowded, members, nearest_live, LIVE, QUERY};
use super::{Merged, Nearest};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;
use crate::scored_result::ScoredResult;

/// An answer's rows outside the set the search is restricted to — a bitmap
/// search passes an id no bitmap can hold — are not its members: as many of
/// them as the set holds do not settle the read.
#[test]
fn rows_outside_its_set_do_not_settle_a_restricted_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 0, 100);
    let set = members(&nearest_live(3));
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 10, 10).within(&set);
    let outside: Vec<u64> = (LIVE + 50..LIVE + 53).collect();

    let hits: Vec<ScoredResult> = collection
        .nearest_live_where(
            &want,
            |id, _| id < LIVE + 50,
            |_| {
                let rows = outside.iter().map(|&id| ScoredResult::new(id, 0.5));
                Ok(Merged::indexed(rows.collect()))
            },
        )
        .expect("test: read");

    let hits: Vec<u64> = hits.into_iter().map(|r| r.id).collect();
    assert_eq!(hits, nearest_live(3));
}

/// A budget is the first ask, never the end of the read: live rows the filter
/// refuses, as many as the budget, do not settle a page they leave short.
#[test]
fn live_rows_the_filter_refuses_do_not_settle_the_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = crowded(dir.path(), 0, 100);
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 2, 5);
    let asked = std::cell::RefCell::new(Vec::new());

    let hits: Vec<ScoredResult> = collection
        .nearest_live_where(
            &want,
            |id, _| id >= LIVE + 15,
            |n| {
                asked.borrow_mut().push(n);
                let nearest = LIVE..LIVE + u64::try_from(n).expect("test: small");
                let rows = nearest.map(|id| ScoredResult::new(id, 0.5));
                Ok(Merged::indexed(rows.collect()))
            },
        )
        .expect("test: read");

    let hits: Vec<u64> = hits.into_iter().map(|r| r.id).collect();
    assert_eq!(hits, [LIVE + 15, LIVE + 16]);
    let asked = asked.into_inner();
    assert_eq!(asked[0], 5, "the budget sizes the first ask");
    assert!(
        asked.is_sorted_by(|a, b| a < b),
        "each goes deeper: {asked:?}"
    );
}

/// A row written again and not indexed yet is scored on what storage holds
/// for it, also by the exact scan of a read whose rows carry the graph's
/// scores: the graph still holds the vector it was first written with, the
/// deferred indexer the overwrite.
#[test]
fn an_exact_scan_by_the_graphs_scores_reads_a_pending_row_from_storage() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let metric = DistanceMetric::Euclidean;
    let collection =
        Collection::create(dir.path().join("c"), 2, metric).expect("test: a collection");
    let row = |id: u64, x: f32| Point::new(id, vec![x, 0.0], None);
    let first = (1..=200_u16).map(|id| row(u64::from(id), f32::from(id)));
    collection
        .upsert(first.collect::<Vec<_>>())
        .expect("test: linked rows");
    let deferred = crate::collection::streaming::DeferredIndexerConfig {
        enabled: true,
        merge_threshold: 100_000,
        ..Default::default()
    };
    collection
        .apply_advanced_config(None, Some(Some(deferred)), None)
        .expect("test: install the deferred indexer");
    collection
        .upsert([row(200, 0.5)])
        .expect("test: a pending overwrite");
    let want = Nearest::rows(&[0.0, 0.0], metric, 2)
        .scored_by(crate::index::hnsw::index::IndexRowScores::Graph);

    let hits: Vec<ScoredResult> = collection
        .nearest_live(&want, |_| Ok(Merged::indexed(Vec::new())))
        .expect("test: read");

    let hits: Vec<(u64, f32)> = hits.into_iter().map(Into::into).collect();
    assert_eq!(hits, [(200, 0.5), (1, 1.0)]);
}
