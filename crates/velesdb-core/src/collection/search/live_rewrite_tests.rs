//! A vector read while a row is rewritten: a row returned carries the score
//! of the vector returned with it and the rank of that score, and a row
//! stored all along is not missing for having been written again.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;

use serde_json::json;

use super::{exact_scans, on_index_answered, Nearest};
use crate::collection::core::write_hooks::{pause_after_placement, pause_after_row_write};
use crate::collection::search::pending::PendingRestriction;
use crate::collection::search::ranked::on_guard_release;
use crate::collection::streaming::{AsyncIndexBuilderConfig, DeferredIndexerConfig};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::fusion::FusionStrategy;
use crate::point::{Point, SearchResult};
use crate::storage::ChangeLog;
use crate::velesql::CompareOp;

const ORIGIN: [f32; 2] = [0.0, 0.0];

/// The row `id` at the distance `at` of the origin.
fn row_at(id: u64, at: f32) -> Point {
    let few = u64::from(id <= 3);
    Point::new(id, vec![at, 0.0], Some(json!({ "all": 1, "few": few })))
}

/// The rows `1..=count`, each at the distance of its id, linked in the index.
fn rows(dir: &tempfile::TempDir, count: u16) -> Collection {
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    collection
        .upsert((1..=count).map(|n| row_at(u64::from(n), f32::from(n))))
        .expect("test: rows");
    collection
}

type Read = (&'static str, fn(&Collection) -> Vec<SearchResult>);

fn select(collection: &Collection, statement: &str) -> Vec<SearchResult> {
    let params = HashMap::from([("v".to_owned(), json!(ORIGIN))]);
    collection
        .execute_query_str(statement, &params)
        .expect("test: statement")
}

/// Every way to read the five nearest rows.
const READS: [Read; 9] = [
    ("search", |c| c.search(&ORIGIN, 5).expect("test: search")),
    ("filter", |c| {
        let all = Filter::new(Condition::eq("all", 1));
        c.search_with_filter(&ORIGIN, 5, &all)
            .expect("test: filter")
    }),
    ("batch", |c| {
        let mut pages = c.search_batch_parallel(&[&ORIGIN], 5);
        pages.as_mut().expect("test: batch").remove(0)
    }),
    ("filtered batch", |c| {
        let all = Some(Filter::new(Condition::eq("all", 1)));
        let mut pages = c.search_batch_with_filters(&[&ORIGIN], 5, &[all]);
        pages.as_mut().expect("test: filtered batch").remove(0)
    }),
    ("fused", |c| {
        c.multi_query_search(&[&ORIGIN], 5, FusionStrategy::Maximum, None)
            .expect("test: fused")
    }),
    ("NEAR", |c| {
        select(c, "SELECT * FROM c WHERE vector NEAR $v LIMIT 5")
    }),
    ("NEAR by the graph", |c| {
        let statement = "SELECT * FROM c WHERE vector NEAR $v LIMIT 5 WITH (rerank = false)";
        select(c, statement)
    }),
    ("two keys", |c| {
        let statement = "SELECT * FROM c WHERE vector NEAR $v \
                         ORDER BY similarity() DESC, id ASC LIMIT 5";
        select(c, statement)
    }),
    ("two keys by the graph", |c| {
        let statement = "SELECT * FROM c WHERE vector NEAR $v \
                         ORDER BY similarity() DESC, id ASC LIMIT 5 WITH (rerank = false)";
        select(c, statement)
    }),
];

/// Each row's score is the distance of the vector returned with it, and the
/// rows come nearest first.
fn assert_scored_as_returned(read: &str, page: &[SearchResult]) {
    for row in page {
        assert!(
            (row.score - row.point.vector[0]).abs() < 1e-3,
            "{read}: row {} has the score {} beside the vector {:?}",
            row.point.id,
            row.score,
            row.point.vector
        );
    }
    let sorted = page.windows(2).all(|pair| pair[0].score <= pair[1].score);
    assert!(sorted, "{read}: not nearest first");
}

fn ids(page: &[SearchResult]) -> Vec<u64> {
    page.iter().map(|row| row.point.id).collect()
}

/// The index answered with row 1 nearest, then row 1 moved away.
#[test]
fn a_row_moved_away_after_the_index_answered_leaves_the_page() {
    for (name, read) in &READS[..7] {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = rows(&dir, 200);
        let writer = collection.clone();
        on_index_answered(move || {
            writer
                .upsert(vec![row_at(1, 1_000.0)])
                .expect("test: rewrite");
        });

        let page = read(&collection);

        assert_scored_as_returned(name, &page);
        assert_eq!(ids(&page), [2, 3, 4, 5, 6], "{name}");
    }
}

/// Row 1 is stored at its new place and the index still holds the old one.
#[test]
fn a_row_the_index_holds_as_it_was_is_ranked_as_it_is_stored() {
    for (name, read) in READS {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = rows(&dir, 200);
        let (reader, (sent, page)) = (collection.clone(), mpsc::channel());
        let paused = pause_after_row_write(move || {
            sent.send(read(&reader)).expect("test: page");
        });
        collection
            .upsert(vec![row_at(1, 1_000.0)])
            .expect("test: rewrite");
        drop(paused);

        let page = page.recv().expect("test: page");
        assert_scored_as_returned(name, &page);
        assert_eq!(ids(&page), [2, 3, 4, 5, 6], "{name}");
    }
}

/// The async builder has mapped row 1 to its new, unlinked slot, and has not
/// queued it yet.
#[test]
fn a_row_being_placed_is_not_missing() {
    for (name, read) in READS {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = rows(&dir, 200);
        let config = AsyncIndexBuilderConfig::default();
        collection
            .apply_advanced_config(None, None, Some(Some(config)))
            .expect("test: async builder");
        let (reader, (sent, page)) = (collection.clone(), mpsc::channel());
        let paused = pause_after_placement(move || {
            sent.send(read(&reader)).expect("test: page");
        });
        collection
            .upsert_bulk(&[row_at(1, 1.5)])
            .expect("test: rewrite");
        drop(paused);

        let page = page.recv().expect("test: page");
        assert_scored_as_returned(name, &page);
        assert_eq!(ids(&page), [1, 2, 3, 4, 5], "{name}");
    }
}

/// `collection`'s five nearest, `rewrite` running during each of its first
/// `during` walks: such a walk passed the node of row 1 before the row had a
/// new one, and maps its nodes once the row has.
fn page_of_walks_during(
    collection: &Collection,
    during: usize,
    rewrite: impl Fn(),
) -> Vec<SearchResult> {
    let metric = DistanceMetric::Euclidean;
    let walks = std::cell::Cell::new(0);
    collection
        .nearest_live(&Nearest::rows(&ORIGIN, metric, 5), |n| {
            collection.search_merging_pending(&ORIGIN, n, metric, PendingRestriction::NONE, |m| {
                let quality = crate::SearchQuality::Balanced;
                let index = &collection.storage.index;
                walks.set(walks.get() + 1);
                if walks.get() > during {
                    return index.search_with_quality(&ORIGIN, m, quality);
                }
                let mut nodes = index.search_with_quality(&ORIGIN, m + 1, quality)?;
                rewrite();
                nodes.retain(|node| node.id != 1);
                Ok(nodes)
            })
        })
        .expect("test: page")
}

#[test]
fn a_row_indexed_again_during_the_walk_is_not_missing() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = rows(&dir, 200);

    let page = page_of_walks_during(&collection, 1, || {
        collection
            .upsert(vec![row_at(1, 1.5)])
            .expect("test: rewrite");
    });

    assert_scored_as_returned("walk", &page);
    assert_eq!(ids(&page), [1, 2, 3, 4, 5]);
}

/// More rows are written during the read than the change logs name.
#[test]
fn a_read_that_cannot_name_what_changed_asks_again() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = rows(&dir, 200);
    let more = u16::try_from(ChangeLog::CAPACITY + 10).expect("test: fits");

    let page = page_of_walks_during(&collection, 1, || {
        let far = |n: u16| row_at(1_000 + u64::from(n), 1_000.0 + f32::from(n));
        let rewritten = [row_at(1, 1.5)].into_iter();
        collection
            .upsert(rewritten.chain((0..more).map(far)))
            .expect("test: rewrite");
    });

    assert_scored_as_returned("walk", &page);
    assert_eq!(ids(&page), [1, 2, 3, 4, 5]);
}

/// The index moves more rows during every ask than its log names: the read
/// scans, and finds the row each walk missed.
#[test]
fn a_read_that_can_never_name_what_moved_scans() {
    let dir = tempfile::tempdir().expect("test: directory");
    let count = u16::try_from(ChangeLog::CAPACITY + 10).expect("test: fits");
    let collection = rows(&dir, count);
    let scans = exact_scans();

    let page = page_of_walks_during(&collection, usize::MAX, || {
        let near = |n: u16| row_at(u64::from(n), f32::from(n) + 0.25);
        collection
            .upsert((1..=count).map(near))
            .expect("test: rewrite");
    });

    assert_scored_as_returned("walk", &page);
    assert_eq!(ids(&page), [1, 2, 3, 4, 5]);
    assert_eq!(exact_scans() - scans, 1);
}

/// A scan scored row 1 where it was, then row 1 moved away.
#[test]
fn a_row_moved_away_during_an_exact_scan_leaves_the_page() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = rows(&dir, 3_000);
    let writer = collection.clone();
    let mut left = 1;
    let released = on_guard_release(move || {
        if left > 0 {
            left -= 1;
            writer
                .upsert(vec![row_at(1, 10_000.0)])
                .expect("test: rewrite");
        }
    });
    let want = Nearest::rows(&ORIGIN, DistanceMetric::Euclidean, 2_000).scanning();

    let page: Vec<SearchResult> = collection
        .nearest_live(&want, |_| unreachable!("a scan asks the index nothing"))
        .expect("test: page");
    drop(released);

    assert_scored_as_returned("scan", &page);
    assert_eq!(ids(&page), (2..=2_001).collect::<Vec<_>>());
}

/// Rows move away under every scan: the last one leaves out none that belongs
/// in the page, and keeps none that left it.
#[test]
fn an_exact_scan_always_written_under_leaves_no_row_out() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = rows(&dir, 3_000);
    let writer = collection.clone();
    let moved = Rc::new(Cell::new(0));
    let next = Rc::clone(&moved);
    let released = on_guard_release(move || {
        next.set(next.get() + 1);
        writer
            .upsert(vec![row_at(next.get(), 10_000.0)])
            .expect("test: rewrite");
    });
    let want = Nearest::rows(&ORIGIN, DistanceMetric::Euclidean, 2_000).scanning();

    let page: Vec<SearchResult> = collection
        .nearest_live(&want, |_| unreachable!("a scan asks the index nothing"))
        .expect("test: page");
    drop(released);

    assert_scored_as_returned("scan", &page);
    let moved = moved.get();
    assert!(moved > 1, "written under the first scan and the last");
    let ids = ids(&page);
    let ends = (ids.first(), ids.last(), ids.len());
    assert_eq!(ends, (Some(&(moved + 1)), Some(&(moved + 2_000)), 2_000));
}

/// The same when each scan has more written under it than the change log
/// names: the last one scores every row under one hold.
#[test]
fn an_exact_scan_that_cannot_name_what_changed_leaves_no_row_out() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = rows(&dir, 3_000);
    let writer = collection.clone();
    let moved = Rc::new(Cell::new(0));
    let next = Rc::clone(&moved);
    let released = on_guard_release(move || {
        next.set(next.get() + 1);
        let again = std::iter::repeat_n(3_000, ChangeLog::CAPACITY).map(|id| row_at(id, 3_000.0));
        let moved = row_at(next.get(), 10_000.0);
        writer
            .upsert(std::iter::once(moved).chain(again))
            .expect("test: rewrite");
    });
    let want = Nearest::rows(&ORIGIN, DistanceMetric::Euclidean, 2_000).scanning();

    let page: Vec<SearchResult> = collection
        .nearest_live(&want, |_| unreachable!("a scan asks the index nothing"))
        .expect("test: page");
    drop(released);

    assert_scored_as_returned("scan", &page);
    let moved = moved.get();
    let ids = ids(&page);
    let ends = (ids.first(), ids.last(), ids.len());
    assert_eq!(ends, (Some(&(moved + 1)), Some(&(moved + 2_000)), 2_000));
}

/// The rows `1..=count` linked in the index and `waiting`, each as
/// `(id, distance)`, written since and not indexed yet.
fn rows_and_waiting(dir: &tempfile::TempDir, count: u16, waiting: &[(u64, f32)]) -> Collection {
    let collection = rows(dir, count);
    let deferred = DeferredIndexerConfig {
        enabled: true,
        merge_threshold: 100_000,
        ..Default::default()
    };
    collection
        .apply_advanced_config(None, Some(Some(deferred)), None)
        .expect("test: deferred indexing");
    let waiting: Vec<Point> = waiting.iter().map(|&(id, at)| row_at(id, at)).collect();
    collection
        .upsert_bulk(&waiting)
        .expect("test: waiting rows");
    collection
}

/// Row 1 moves to `at` once the index answered, while `waiting` rows wait to
/// be indexed: every read of the index gives `expected`.
fn assert_page_beside_waiting(count: u16, waiting: &[(u64, f32)], at: f32, expected: [u64; 5]) {
    for (name, read) in &READS[..7] {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = rows_and_waiting(&dir, count, waiting);
        let writer = collection.clone();
        on_index_answered(move || {
            writer.upsert(vec![row_at(1, at)]).expect("test: rewrite");
        });
        let page = read(&collection);
        assert_scored_as_returned(name, &page);
        assert_eq!(ids(&page), expected, "{name}");
    }
}

/// The waiting rows do not push out the one that takes the place of a row
/// moved back within what the index gave.
#[test]
fn a_row_moved_back_beside_waiting_rows_leaves_its_place_to_the_next() {
    let waiting = [(201, 2.5), (202, 2.6)];
    assert_page_beside_waiting(200, &waiting, 4.9, [2, 201, 202, 3, 4]);
}

/// The same when the index gave every row it holds.
#[test]
fn a_row_moved_away_from_a_small_index_leaves_its_place_to_a_waiting_row() {
    let waiting = [(11, 1.5), (12, 2.5), (13, 3.5), (14, 3.6)];
    assert_page_beside_waiting(4, &waiting, 1_000.0, [11, 2, 12, 3, 13]);
}

/// A threshold on a named vector is judged on the payload returned: the row
/// written once the index answered is refused, or returned as it was.
#[test]
fn a_threshold_on_a_named_vector_reads_the_row_returned() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = rows(&dir, 20);
    let named =
        |id: u64, at: f32| Point::new(id, vec![1.0, 0.0], Some(json!({ "side": [at, 0.0] })));
    collection
        .upsert(vec![named(1, 0.0), named(2, 0.0)])
        .expect("test: named vectors");
    let query = [("side".to_owned(), ORIGIN.to_vec(), CompareOp::Gt, 1.0)];
    let read = collection
        .get(&[1, 2])
        .expect("test: read")
        .into_iter()
        .flatten();
    let read: Vec<SearchResult> = read.map(|point| SearchResult::new(point, 1.0)).collect();
    collection
        .upsert(vec![named(1, 9.0)])
        .expect("test: rewrite");

    let kept = collection.filter_by_similarity(read, &query, 5);

    let kept: Vec<_> = kept
        .iter()
        .map(|(row, side)| (row.point.id, *side))
        .collect();
    assert_eq!(kept, [(1, 0.0), (2, 0.0)]);
}
