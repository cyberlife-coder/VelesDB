#![cfg(feature = "persistence")]
//! Searches beside writers that rewrite the rows they return: every row has
//! the score of the vector returned with it, comes in the order of the
//! scores, and is there when each of its writes keeps it in the page. Once
//! the writers are done, the index ranks the rows as they are stored.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use velesdb_core::collection::streaming::{AsyncIndexBuilderConfig, DeferredIndexerConfig};
use velesdb_core::{Database, DistanceMetric, Point, SearchResult, VectorCollection};

const ORIGIN: [f32; 2] = [0.0, 0.0];
/// The rows every write leaves nearest the origin, within 1 of it.
const NEAR: u64 = 5;
const ROWS: u64 = 400;

/// The row `id` of the write `round`: near rows stay near, the others stay
/// between 2 and 100 away, each at another distance from one round to the
/// next, and hardly ever at another row's.
fn row(id: u64, round: u64) -> Point {
    let step = (id * 7_919 + round * 104_729) % 65_521;
    let step = f32::from(u16::try_from(step).expect("test: small")) / 65_521.0;
    let at = if id <= NEAR { step } else { 2.0 + 98.0 * step };
    Point::new(id, vec![at, 0.0], Some(json!({ "round": round })))
}

/// How a collection indexes what is written.
#[derive(Clone, Copy, Debug)]
enum Indexing {
    AtOnce,
    Deferred,
    Queued,
}

fn collection(dir: &Path, indexing: Indexing) -> (Database, VectorCollection) {
    let db = Database::open(dir).expect("test: database");
    db.create_vector_collection("c", 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    let collection = db.get_vector_collection("c").expect("test: handle");
    let merge_threshold = 50;
    let (deferred, queued) = match indexing {
        Indexing::AtOnce => (None, None),
        Indexing::Deferred => (
            Some(Some(DeferredIndexerConfig {
                enabled: true,
                merge_threshold,
                ..DeferredIndexerConfig::default()
            })),
            None,
        ),
        Indexing::Queued => (
            None,
            Some(Some(AsyncIndexBuilderConfig {
                merge_threshold,
                ..AsyncIndexBuilderConfig::default()
            })),
        ),
    };
    collection
        .apply_advanced_config(None, deferred, queued)
        .expect("test: indexing");
    let rows: Vec<Point> = (1..=ROWS).map(|id| row(id, 0)).collect();
    collection.upsert_bulk(&rows).expect("test: rows");
    (db, collection)
}

fn check(page: &[SearchResult], when: &str) {
    for hit in page {
        assert!(
            (hit.score - hit.point.vector[0]).abs() < 1e-3,
            "{when}: row {} has the score {} beside the vector {:?}",
            hit.point.id,
            hit.score,
            hit.point.vector
        );
    }
    let sorted = page.windows(2).all(|pair| pair[0].score <= pair[1].score);
    assert!(sorted, "{when}: not nearest first");
    let mut ids: Vec<u64> = page.iter().map(|hit| hit.point.id).collect();
    ids.sort_unstable();
    assert_eq!(ids, (1..=NEAR).collect::<Vec<_>>(), "{when}: the near rows");
}

/// Writes every row again and again, in batches of `batch`, until told to
/// stop.
fn rewrite(collection: &VectorCollection, batch: usize, from: u64, stop: &AtomicBool) {
    let ids: Vec<u64> = (1..=ROWS).collect();
    let mut round = from;
    while !stop.load(Ordering::Relaxed) {
        round += 2;
        for ids in ids.chunks(batch) {
            let rows: Vec<Point> = ids.iter().map(|&id| row(id, round)).collect();
            let written = if batch > 3 {
                collection.upsert_bulk(&rows).map(|_| ())
            } else {
                collection.upsert(rows)
            };
            written.expect("test: rewrite");
        }
    }
}

fn search_while_rewriting(indexing: Indexing) {
    let dir = tempfile::tempdir().expect("test: directory");
    let (_db, collection) = collection(dir.path(), indexing);
    let k = usize::try_from(NEAR).expect("test: fits");
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| rewrite(&collection, 3, 0, &stop));
        scope.spawn(|| rewrite(&collection, 40, 1, &stop));
        let done = Instant::now() + Duration::from_secs(2);
        let searched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while Instant::now() < done {
                let page = collection.search(&ORIGIN, k).expect("test: search");
                check(&page, &format!("{indexing:?}, while written"));
            }
        }));
        stop.store(true, Ordering::Relaxed);
        if let Err(failure) = searched {
            std::panic::resume_unwind(failure);
        }
    });
    let page = collection.search(&ORIGIN, k).expect("test: search");
    check(&page, &format!("{indexing:?}, once written"));
}

#[test]
fn a_search_beside_writers_indexing_at_once() {
    search_while_rewriting(Indexing::AtOnce);
}

#[test]
fn a_search_beside_writers_deferring_the_index() {
    search_while_rewriting(Indexing::Deferred);
}

#[test]
fn a_search_beside_writers_queueing_for_the_index() {
    search_while_rewriting(Indexing::Queued);
}
