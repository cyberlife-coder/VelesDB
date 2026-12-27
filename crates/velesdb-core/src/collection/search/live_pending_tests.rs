//! A vector read while points wait to be indexed: one that waits takes its
//! rank and no better, whatever the index left out of its answer.

use serde_json::json;

use super::{exact_scans, index_asks};
use crate::collection::streaming::{AsyncIndexBuilderConfig, DeferredIndexerConfig};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::fusion::FusionStrategy;
use crate::point::{Point, SearchResult};

const ORIGIN: [f32; 2] = [0.0, 0.0];

/// The row at the distance `n` of the origin, under the id `n`.
fn row(n: u16) -> Point {
    let payload = json!({ "n": n, "all": 1 });
    Point::new(u64::from(n), vec![f32::from(n), 0.0], Some(payload))
}

/// What holds the rows that wait.
#[derive(Clone, Copy, Debug)]
enum Waiting {
    /// The deferred indexer: the index does not know them.
    Deferred,
    /// The async index builder: the index maps them, and links none.
    Placed,
}

const WAITING: [Waiting; 2] = [Waiting::Deferred, Waiting::Placed];

/// The rows `indexed`, then the rows `late`, which wait in `waiting`.
fn partly_indexed(
    dir: &tempfile::TempDir,
    waiting: Waiting,
    indexed: std::ops::RangeInclusive<u16>,
    late: std::ops::RangeInclusive<u16>,
) -> Collection {
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    collection
        .upsert(indexed.map(row))
        .expect("test: indexed rows");
    let merge_threshold = 100_000;
    let (deferred, builder) = match waiting {
        Waiting::Deferred => {
            let config = DeferredIndexerConfig {
                enabled: true,
                merge_threshold,
                ..DeferredIndexerConfig::default()
            };
            (Some(Some(config)), None)
        }
        Waiting::Placed => {
            let config = AsyncIndexBuilderConfig {
                merge_threshold,
                ..AsyncIndexBuilderConfig::default()
            };
            (None, Some(Some(config)))
        }
    };
    collection
        .apply_advanced_config(None, deferred, builder)
        .expect("test: indexing options");
    collection
        .upsert_bulk(&late.map(row).collect::<Vec<_>>())
        .expect("test: waiting rows");
    collection
}

fn ids(results: &[SearchResult]) -> Vec<u64> {
    results.iter().map(|r| r.point.id).collect()
}

/// The five nearest rows by every read of a page: plain, by a filter every
/// row passes, in a batch, fused, and by a graph's embedding search.
fn pages(collection: &Collection) -> Vec<(&'static str, Vec<u64>)> {
    let all = Filter::new(Condition::eq("all", 1));
    let queries: [&[f32]; 1] = [&ORIGIN];
    let search = collection.search(&ORIGIN, 5);
    let filtered = collection.search_with_filter(&ORIGIN, 5, &all);
    let batch = collection.search_batch_parallel(&queries, 5);
    let filtered_batch = collection.search_batch_with_filters(&queries, 5, &[Some(all)]);
    let fused = collection.multi_query_search(&queries, 5, FusionStrategy::Maximum, None);
    let embedding = collection.search_by_embedding(&ORIGIN, 5);
    vec![
        ("search", ids(&search.expect("test: search"))),
        ("filter", ids(&filtered.expect("test: filter"))),
        ("batch", ids(&batch.expect("test: batch")[0])),
        (
            "filtered batch",
            ids(&filtered_batch.expect("test: filtered batch")[0]),
        ),
        ("fused", ids(&fused.expect("test: fused"))),
        ("embedding", ids(&embedding.expect("test: embedding"))),
    ]
}

/// The index's nearest candidates all fail the filter while waiting rows
/// farther away pass it: the page is the nearest rows that pass.
#[test]
fn a_waiting_row_does_not_stand_for_a_nearer_one_the_filter_left_to_find() {
    for waiting in WAITING {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = partly_indexed(&dir, waiting, 1..=1_500, 1_501..=1_600);
        let far = Filter::new(Condition::gt("n", 900));

        let page = collection.search_with_filter(&ORIGIN, 5, &far);
        let batch = collection.search_batch_with_filters(&[&ORIGIN], 5, &[Some(far)]);

        let nearest = [901, 902, 903, 904, 905];
        assert_eq!(ids(&page.expect("test: page")), nearest, "{waiting:?}");
        assert_eq!(ids(&batch.expect("test: batch")[0]), nearest, "{waiting:?}");
    }
}

/// The walk dies among the rows deleted nearest the query, and answers short.
#[test]
fn a_waiting_row_does_not_stand_for_a_nearer_one_behind_deleted_rows() {
    for waiting in WAITING {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = partly_indexed(&dir, waiting, 1..=2_000, 2_001..=2_100);
        collection
            .delete(&(1..=500).collect::<Vec<_>>())
            .expect("test: delete");

        for (read, page) in pages(&collection) {
            assert_eq!(page, [501, 502, 503, 504, 505], "{waiting:?}, {read}");
        }
    }
}

/// The five nearest of `collection`, found by every read in one answer of the
/// index, which is not scanned.
fn assert_answered_at_once(collection: &Collection, case: &str) {
    let (scans, asks) = (exact_scans(), index_asks());
    let pages = pages(collection);
    let reads = u32::try_from(pages.len()).expect("test: read count");
    for (read, page) in pages {
        assert_eq!(page, [1, 2, 3, 4, 5], "{case}, {read}");
    }
    assert_eq!(exact_scans(), scans, "{case}");
    assert_eq!(index_asks(), asks + reads, "{case}");
}

/// Rows that wait nearer than every indexed one, or farther, take their rank,
/// and the index is asked once.
#[test]
fn a_waiting_row_takes_its_rank_without_another_ask() {
    for waiting in WAITING {
        for (indexed, late) in [(4..=1_000, 1..=3), (1..=1_000, 1_001..=1_100)] {
            let dir = tempfile::tempdir().expect("test: directory");
            let collection = partly_indexed(&dir, waiting, indexed, late.clone());

            assert_answered_at_once(&collection, &format!("{waiting:?} {late:?}"));
        }
    }
}

/// An index that can give fewer rows than the page, or none, has given all it
/// can: the waiting rows fill the page, and the index is asked once.
#[test]
fn the_waiting_rows_fill_the_page_of_an_index_with_no_more_to_give() {
    for waiting in WAITING {
        for indexed in [0, 2] {
            let dir = tempfile::tempdir().expect("test: directory");
            let collection = partly_indexed(&dir, waiting, 1..=indexed, indexed + 1..=400);

            assert_answered_at_once(&collection, &format!("{waiting:?}, {indexed} indexed"));
        }
    }
}

/// The rows the builder placed and a delete took out are still queued: they do
/// not make a short answer pass for all the index holds.
#[test]
fn waiting_rows_deleted_since_do_not_hide_what_the_index_left_out() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = partly_indexed(&dir, Waiting::Placed, 1..=400, 401..=1_000);
    let deleted = (1..=350).chain(451..=1_000).collect::<Vec<_>>();
    collection.delete(&deleted).expect("test: delete");

    for (read, page) in pages(&collection) {
        assert_eq!(page, [351, 352, 353, 354, 355], "{read}");
    }
}
