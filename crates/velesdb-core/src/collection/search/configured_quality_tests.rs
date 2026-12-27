//! The searches that name no quality of their own read the collection's
//! configured `[search]` one, down to the index call: `search_ids`, and what
//! a batch asks the index for once its shared parallel search left a query's
//! page short. `tests/search_config_defaults.rs` covers the other entry
//! points through their answers.

use super::{Merged, PendingRestriction};
use crate::collection::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;
use crate::test_fixtures::fixtures::setup_collection;
use crate::SearchQuality;

const DIM: usize = 32;
const POINTS: u64 = 4_000;
const K: usize = 10;
/// The smallest `ef_search` a `[search]` section accepts: its walk misses
/// neighbours a `Balanced` one finds.
const LOW: SearchQuality = SearchQuality::Custom(16);
const QUERIES: u64 = 8;

/// Deterministic pseudo-random coordinates.
fn vector(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            f32::from(u16::try_from(x % 10_000).expect("test: small")) / 10_000.0
        })
        .collect()
}

fn queries() -> impl Iterator<Item = Vec<f32>> {
    (0..QUERIES).map(|i| vector(POINTS + 1 + i))
}

/// A collection configured at [`LOW`].
fn configured_low() -> (tempfile::TempDir, Collection) {
    let (dir, collection) = setup_collection(DIM);
    let points: Vec<Point> = (0..POINTS)
        .map(|id| Point::new(id, vector(id), None))
        .collect();
    collection.upsert(points).expect("test: upsert");
    collection.set_runtime_search_quality(LOW);
    (dir, collection)
}

/// What the index returns at `quality`.
fn index_ids(collection: &Collection, query: &[f32], quality: SearchQuality) -> Vec<u64> {
    let index = &collection.storage.index;
    let hits = index.search_with_quality(query, K, quality);
    let hits = hits.expect("test: index search");
    hits.iter().map(|hit| hit.id).collect()
}

/// `answer` is the index's at the configured quality for every query, on
/// queries where the built-in `Balanced` gives another one.
fn assert_configured(collection: &Collection, answer: impl Fn(&[f32]) -> Vec<u64>) {
    let mut told_apart = false;
    for query in queries() {
        let low = index_ids(collection, &query, LOW);
        told_apart |= low != index_ids(collection, &query, SearchQuality::Balanced);
        assert_eq!(answer(&query), low);
    }
    assert!(
        told_apart,
        "CONTROL: both qualities answer alike on every query"
    );
}

#[test]
fn search_ids_runs_at_the_configured_quality() {
    let (_dir, collection) = configured_low();
    assert_configured(&collection, |query| {
        let hits = collection.search_ids(query, K).expect("test: search ids");
        hits.iter().map(|hit| hit.id).collect()
    });
}

#[test]
fn a_batch_asks_again_at_the_configured_quality() {
    let (_dir, collection) = configured_low();
    assert_configured(&collection, |query| {
        let none = PendingRestriction::NONE;
        let ask = collection.after_batch(
            Merged::indexed(Vec::new()),
            query,
            DistanceMetric::Cosine,
            none,
        );
        let first = ask(K).expect("test: the batch's own candidates");
        assert!(
            first.rows.is_empty(),
            "the first ask is what the batch found"
        );
        let again = ask(K).expect("test: ask again");
        again.rows.iter().map(|hit| hit.id).collect()
    });
}
