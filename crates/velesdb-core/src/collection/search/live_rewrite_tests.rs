//! A vector read while a row is rewritten: a row returned carries the score
//! of the vector returned with it and the rank of that score, and a row
//! stored all along is not missing for having been written again.

use std::collections::HashMap;
use std::sync::mpsc;

use serde_json::json;

use super::{on_index_answered, Nearest};
use crate::collection::core::write_hooks::{pause_after_placement, pause_after_row_write};
use crate::collection::search::pending::PendingRestriction;
use crate::collection::search::ranked::on_guard_release;
use crate::collection::streaming::AsyncIndexBuilderConfig;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::fusion::FusionStrategy;
use crate::point::{Point, SearchResult};
use crate::storage::ChangeLog;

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

/// `collection`'s five nearest, by a walk during which `rewrite` ran: it
/// passed the node of row 1 before the row had a new one, and maps its nodes
/// once the row has.
fn page_of_a_walk_during(collection: &Collection, rewrite: impl Fn()) -> Vec<SearchResult> {
    let metric = DistanceMetric::Euclidean;
    let walks = std::cell::Cell::new(0);
    collection
        .nearest_live(&Nearest::rows(&ORIGIN, metric, 5), |n| {
            collection.search_merging_pending(&ORIGIN, n, metric, PendingRestriction::NONE, |m| {
                let quality = crate::SearchQuality::Balanced;
                let index = &collection.storage.index;
                walks.set(walks.get() + 1);
                if walks.get() > 1 {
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

    let page = page_of_a_walk_during(&collection, || {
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

    let page = page_of_a_walk_during(&collection, || {
        let far = |n: u16| row_at(1_000 + u64::from(n), 1_000.0 + f32::from(n));
        let rewritten = [row_at(1, 1.5)].into_iter();
        collection
            .upsert(rewritten.chain((0..more).map(far)))
            .expect("test: rewrite");
    });

    assert_scored_as_returned("walk", &page);
    assert_eq!(ids(&page), [1, 2, 3, 4, 5]);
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

/// Every scan has a row it keeps moved away under it: the last one ranks that
/// row where it is stored.
#[test]
fn an_exact_scan_always_written_under_answers_in_order() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = rows(&dir, 3_000);
    let writer = collection.clone();
    let mut next = 1;
    let released = on_guard_release(move || {
        writer
            .upsert(vec![row_at(next, 10_000.0)])
            .expect("test: rewrite");
        next += 1;
    });
    let want = Nearest::rows(&ORIGIN, DistanceMetric::Euclidean, 2_000).scanning();

    let page: Vec<SearchResult> = collection
        .nearest_live(&want, |_| unreachable!("a scan asks the index nothing"))
        .expect("test: page");
    drop(released);

    assert_scored_as_returned("scan", &page);
    assert_eq!(page.len(), 2_000);
}
