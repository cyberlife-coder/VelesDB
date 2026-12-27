//! A vector read while points wait to be indexed: one that waits takes its
//! rank and no better, whatever the index left out of its answer.

use serde_json::json;

use super::exact_scans;
use crate::collection::streaming::DeferredIndexerConfig;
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

/// The rows `indexed`, then the rows `waiting` in the deferred indexer.
fn partly_indexed(
    dir: &tempfile::TempDir,
    indexed: std::ops::RangeInclusive<u16>,
    waiting: std::ops::RangeInclusive<u16>,
) -> Collection {
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    collection
        .upsert(indexed.map(row))
        .expect("test: indexed rows");
    let deferred = DeferredIndexerConfig {
        enabled: true,
        merge_threshold: 100_000,
        ..DeferredIndexerConfig::default()
    };
    collection
        .apply_advanced_config(None, Some(Some(deferred)), None)
        .expect("test: deferred indexer");
    collection
        .upsert(waiting.map(row))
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
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = partly_indexed(&dir, 1..=1_500, 1_501..=1_600);
    let far = Filter::new(Condition::gt("n", 900));

    let page = collection.search_with_filter(&ORIGIN, 5, &far);
    let batch = collection.search_batch_with_filters(&[&ORIGIN], 5, &[Some(far)]);

    let nearest = [901, 902, 903, 904, 905];
    assert_eq!(ids(&page.expect("test: page")), nearest);
    assert_eq!(ids(&batch.expect("test: batch")[0]), nearest);
}

/// The walk dies among the rows deleted nearest the query, and answers short.
#[test]
fn a_waiting_row_does_not_stand_for_a_nearer_one_behind_deleted_rows() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = partly_indexed(&dir, 1..=2_000, 2_001..=2_100);
    collection
        .delete(&(1..=500).collect::<Vec<_>>())
        .expect("test: delete");

    for (read, page) in pages(&collection) {
        assert_eq!(page, [501, 502, 503, 504, 505], "{read}");
    }
}

/// Waiting rows nearer than the indexed ones come first, and are found
/// without a scan.
#[test]
fn a_waiting_row_takes_its_rank() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = partly_indexed(&dir, 4..=1_000, 1..=3);
    let scans = exact_scans();

    for (read, page) in pages(&collection) {
        assert_eq!(page, [1, 2, 3, 4, 5], "{read}");
    }
    assert_eq!(exact_scans(), scans, "the index answered them all");
}

/// An index that holds fewer rows than the page, or none, has given all it
/// has: the waiting rows fill the page, and nothing is scanned again.
#[test]
fn the_waiting_rows_fill_the_page_of_an_index_with_no_more_to_give() {
    for indexed in [0, 2] {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = partly_indexed(&dir, 1..=indexed, indexed + 1..=400);
        let scans = exact_scans();

        for (read, page) in pages(&collection) {
            assert_eq!(page, [1, 2, 3, 4, 5], "{read}, {indexed} indexed");
        }
        assert_eq!(exact_scans(), scans, "{indexed} indexed");
    }
}
