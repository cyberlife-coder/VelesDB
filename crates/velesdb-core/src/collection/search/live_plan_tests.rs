//! How a vector read plans its asks: the pass rate an answer measured sizes
//! the next ask, judging the first budget settles nothing, the read switches
//! to the exact scan once another ask would cost more than it, and that scan
//! scores only the rows the read can match — the members of the set its
//! search is restricted to, the rows its filter passes.

use std::cell::RefCell;

use serde_json::json;

use super::{exact_scans, exact_scored, Merged, Nearest, MAX_ASKS};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::point::Point;
use crate::scored_result::ScoredResult;

const QUERY: [f32; 2] = [1.0, 0.0];

/// The first id: ids from it are the nearer the lower.
const FIRST: u64 = 10_000;

/// `n` rows, ids `FIRST..FIRST + n`, the nearer `QUERY` the lower the id;
/// `pass` sets which hold `"k": 1` (the others hold `"k": 0`).
fn lined(dir: &std::path::Path, n: u64, pass: impl Fn(u64) -> bool) -> Collection {
    let collection =
        Collection::create(dir.join("c"), 2, DistanceMetric::Cosine).expect("test: collection");
    let points: Vec<Point> = (0..n)
        .map(|i| {
            let step = f32::from(u16::try_from(i).expect("test: small id"));
            let k = u8::from(pass(FIRST + i));
            Point::new(
                FIRST + i,
                vec![1.0, 0.5 + 0.01 * step],
                Some(json!({ "k": k })),
            )
        })
        .collect();
    collection.upsert(points).expect("test: upsert");
    collection
}

/// What one read did: the ids it returned, the depth of each ask, and how
/// many exact scans it ran and rows they scored.
#[derive(Debug)]
struct Read {
    hits: Vec<u64>,
    asks: Vec<usize>,
    scans: u32,
    scored: usize,
}

/// A read of `want` accepting the ids `accept` takes, whose index answers
/// an ask of `n` with the `n` nearest of the `n_rows` ids, in order.
fn read_where(
    collection: &Collection,
    want: &Nearest<'_>,
    n_rows: u64,
    accept: impl Fn(u64) -> bool,
) -> Read {
    let (scans, scored) = (exact_scans(), exact_scored());
    let asks = RefCell::new(Vec::new());
    let hits: Vec<ScoredResult> = collection
        .nearest_live_where(
            want,
            |id, _| accept(id),
            |n| {
                asks.borrow_mut().push(n);
                let depth = u64::try_from(n).unwrap_or(u64::MAX).min(n_rows);
                let rows = (0..depth).map(|i| {
                    let rank = f32::from(u16::try_from(i).expect("test: small rank"));
                    ScoredResult::new(FIRST + i, 1.0 - 1e-4 * rank)
                });
                Ok(Merged::indexed(rows.collect()))
            },
        )
        .expect("test: read");
    Read {
        hits: hits.into_iter().map(|r| r.id).collect(),
        asks: asks.into_inner(),
        scans: exact_scans() - scans,
        scored: exact_scored() - scored,
    }
}

/// Judging the `budget` live candidates of the first ask settles nothing: a
/// filter passing fewer rows than its estimate leaves the read short of `k`
/// while matches remain, so it asks again or scans.
#[test]
fn judging_the_budget_never_settles_a_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = lined(dir.path(), 100, |_| true);
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 5, 10);

    let read = read_where(&collection, &want, 100, |id| id >= FIRST + 90);

    assert_eq!(read.hits, (FIRST + 90..FIRST + 95).collect::<Vec<_>>());
    assert!(
        read.asks.len() > 1 || read.scans == 1,
        "the first budget settled the read: {read:?}"
    );
}

/// The rate the first answer accepted at — 1 of 10 — sizes the second ask
/// at the depth that finds the 4 rows still missing, and that ask settles.
#[test]
fn the_measured_pass_rate_sizes_the_next_ask() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = lined(dir.path(), 1_000, |_| true);
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 5, 10);

    let read = read_where(&collection, &want, 1_000, |id| {
        (id - FIRST).is_multiple_of(10)
    });

    assert_eq!(read.hits, [0, 10, 20, 30, 40].map(|i| FIRST + i));
    assert_eq!(read.asks, [10, 50], "{read:?}");
    assert_eq!(read.scans, 0);
}

/// A filter passing almost nothing: once the next ask the measured rate
/// calls for costs more than scanning the rows the read can reach, the read
/// scans at once — within a bounded number of asks — and scores only the
/// one row the filter passes.
#[test]
fn a_rare_filter_switches_to_a_scan_scoring_only_its_matches() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = lined(dir.path(), 1_000, |_| true);
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 5, 10);

    let read = read_where(&collection, &want, 1_000, |id| id == FIRST + 999);

    assert_eq!(read.hits, [FIRST + 999]);
    assert_eq!(read.scans, 1, "{read:?}");
    assert_eq!(
        read.scored, 1,
        "the scan scored rows the filter refuses: {read:?}"
    );
    assert!(read.asks.len() <= MAX_ASKS, "{read:?}");
    let judged: usize = read.asks.iter().sum();
    assert!(
        judged < 1_000,
        "the asks judged more than the scan reads: {read:?}"
    );
}

/// A read restricted to a set scans the set's members alone, never the
/// collection, once its walk keeps answering short.
#[test]
fn a_restricted_read_scans_its_set_alone() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = lined(dir.path(), 100, |_| true);
    let members: roaring::RoaringBitmap = (0..30_u32).map(|i| 10_000 + i).collect();
    let want = Nearest::rows(&QUERY, DistanceMetric::Cosine, 10).within(&members);

    let read = read_where(&collection, &want, 2, |_| true);

    assert_eq!(read.hits, (FIRST..FIRST + 10).collect::<Vec<_>>());
    assert_eq!(read.scans, 1, "{read:?}");
    assert_eq!(
        read.scored, 30,
        "the scan scored rows outside the set: {read:?}"
    );
}

/// The filtered search's exact scan evaluates the filter first and scores
/// only the 3 rows of 500 it passes.
#[test]
fn a_filtered_search_scan_scores_only_the_rows_its_filter_passes() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = lined(dir.path(), 500, |id| id >= FIRST + 497);
    let (scans, scored) = (exact_scans(), exact_scored());

    let hits = collection
        .search_with_filter(&QUERY, 5, &Filter::new(Condition::eq("k", 1)))
        .expect("test: filtered search");

    let ids: Vec<u64> = hits.iter().map(|r| r.point.id).collect();
    assert_eq!(ids, [FIRST + 497, FIRST + 498, FIRST + 499]);
    assert_eq!(exact_scans() - scans, 1);
    assert_eq!(
        exact_scored() - scored,
        3,
        "the scan scored rows the filter refuses"
    );
}

/// An index whose every answer leaves the read short, however deep the ask,
/// is asked [`MAX_ASKS`] times, then the read scans: each ask is sized by a
/// rate that keeps missing, and stays cheaper than the scan for a hundred
/// more.
#[test]
fn a_read_whose_estimate_keeps_missing_scans_after_max_asks() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = lined(dir.path(), 1_000, |_| true);
    let want = Nearest::judging(&QUERY, DistanceMetric::Cosine, 5, 5);

    let read = read_where(&collection, &want, 2, |_| true);

    assert_eq!(read.asks.len(), MAX_ASKS, "{read:?}");
    let last = read.asks[MAX_ASKS - 1];
    assert!(
        last * 10 < 1_000,
        "PREMISE: the cost rule still allows another ask: {read:?}"
    );
    assert_eq!(read.scans, 1, "{read:?}");
    assert_eq!(read.hits, (FIRST..FIRST + 5).collect::<Vec<_>>());
}

/// A batch scores the few rows an index names exactly, one scan per query,
/// as a single search does. Here the walk of the whole collection would fill
/// the page too, the rows the filter passes being the nearest: only the scans
/// tell the two apart, whatever the graph.
#[test]
fn a_batch_scans_the_few_rows_an_index_names() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = lined(dir.path(), 1_000, |id| id < FIRST + 10);
    collection.create_index("k").expect("test: index");
    let rare = Some(Filter::new(Condition::eq("k", 1)));
    let queries: [&[f32]; 3] = [&QUERY; 3];
    let (scans, scored) = (exact_scans(), exact_scored());

    let batch = collection
        .search_batch_with_filters(&queries, 5, &[rare.clone(), None, rare])
        .expect("test: batch");

    for (at, hits) in batch.iter().enumerate() {
        let ids: Vec<u64> = hits.iter().map(|r| r.point.id).collect();
        assert_eq!(ids, (FIRST..FIRST + 5).collect::<Vec<_>>(), "query {at}");
    }
    assert_eq!(exact_scans() - scans, 2, "one scan per filtered query");
    assert_eq!(exact_scored() - scored, 20, "the ten rows named, twice");
}
