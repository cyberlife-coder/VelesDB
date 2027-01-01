//! Every rescoring of rows on their stored vectors is recorded at the one
//! rescoring entry ([`HnswIndex::rerank_candidates`]) and takes its device
//! from the one decision ([`HnswIndex::rescores_on_device`]), a pool no
//! search decided before (a PQ pool) included; a search restricted to a
//! bitmap asks for none and rescores on the host.

use super::take_rescorings;
use crate::distance::DistanceMetric;
#[cfg(feature = "persistence")]
use crate::index::hnsw::index::BitmapSearch;
use crate::index::hnsw::index::HnswIndex;
use crate::index::hnsw::native::admitted::Sure;
use crate::index::VectorIndex;
use crate::scored_result::ScoredResult;
#[cfg(any(feature = "gpu", feature = "persistence"))]
use crate::SearchQuality;

const DIM: usize = 8;
const ROWS: u64 = 400;

#[cfg(any(feature = "gpu", feature = "persistence"))]
const WIDE: usize = 1_024;
#[cfg(any(feature = "gpu", feature = "persistence"))]
const WIDE_ROWS: u64 = 400;

#[cfg(any(feature = "gpu", feature = "persistence"))]
fn wide(id: u64) -> Vec<f32> {
    (0..WIDE as u64)
        .map(|axis| {
            let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("test: below 1000")) / 1_000.0 + 0.001
        })
        .collect()
}

fn vector(id: u64) -> Vec<f32> {
    (0..8_u64)
        .map(|axis| {
            let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("test: below 1000")) / 1_000.0 + 0.001
        })
        .collect()
}

fn index() -> HnswIndex {
    let index = HnswIndex::new(DIM, DistanceMetric::Cosine).expect("test: index");
    for id in 0..ROWS {
        index.insert(id, &vector(id));
    }
    index
}

/// Without the `gpu` feature the decision is the host, whatever the pool:
/// no rescoring of a default build can score on a device.
#[cfg(not(feature = "gpu"))]
#[test]
fn without_a_device_every_pool_rescores_on_the_host() {
    let index = index();
    for pool in [0, 1, 10, 4_096, 1_000_000, usize::MAX] {
        assert!(!index.rescores_on_device(pool), "pool {pool}");
    }
}

/// A search restricted to a bitmap rescores its page on the host, whatever
/// its caller's `rerank` option, though a `gpu` build would send a pool of
/// that size to the device; the graph's scores are rescored nowhere.
#[cfg(feature = "persistence")]
#[test]
fn a_search_restricted_to_a_bitmap_rescores_on_the_host() {
    let index = HnswIndex::new(WIDE, DistanceMetric::Cosine).expect("test: index");
    for id in 0..WIDE_ROWS {
        index.insert(id, &wide(id));
    }
    let every: roaring::RoaringBitmap = (0..400).collect();
    let page = 300;
    assert_eq!(
        index.rescores_on_device(page),
        cfg!(feature = "gpu"),
        "premise: only a gpu build sends this page to the device"
    );
    for (rerank, rescored) in [(None, true), (Some(true), true), (Some(false), false)] {
        take_rescorings();
        let rows = index
            .search_bitmap(
                &wide(WIDE_ROWS + 7),
                page,
                Sure::of(page),
                SearchQuality::Balanced,
                &every,
                BitmapSearch::of(rerank, false),
            )
            .expect("test: bitmap search");
        let rescorings = take_rescorings();
        assert_eq!(rows.len(), page, "{rerank:?}");
        assert_eq!(!rescorings.is_empty(), rescored, "{rerank:?}");
        for (on_device, read) in rescorings {
            assert!(!on_device, "{rerank:?}: rescored on the device");
            assert!(read >= page, "{rerank:?}: {read} rows rescored");
        }
    }
}

/// A pool no search decided before is rescored on the device the decision
/// gives its size.
#[test]
fn a_pool_rescores_on_the_device_its_size_decides() {
    let index = index();
    let pool: Vec<ScoredResult> = (0..40).map(|id| ScoredResult::new(id, 0.0)).collect();
    take_rescorings();
    let rows = index.rescore(&vector(ROWS + 7), &pool);
    assert_eq!(rows.len(), pool.len());
    assert_eq!(
        take_rescorings(),
        vec![(index.rescores_on_device(pool.len()), pool.len())]
    );
}

/// With the device built in, the decision is the size threshold: a pool
/// whose rows times dimension pass 262,144 values rescores on the device,
/// one at the threshold on the host.
#[cfg(feature = "gpu")]
#[test]
fn the_device_decision_turns_at_the_threshold() {
    let index = index();
    let at = 262_144 / DIM;
    assert!(!index.rescores_on_device(at), "pool {at}");
    assert!(index.rescores_on_device(at + 1), "pool {}", at + 1);
    assert!(!index.rescores_on_device(0));
}

/// Every rescoring path passes the device the decision gives its pool, not
/// a device of its own: with pools above the threshold, each rescoring is
/// recorded on the device.
#[cfg(feature = "gpu")]
#[test]
fn every_rescoring_path_passes_the_device_its_pool_decides() {
    let index = HnswIndex::new_fast_insert(WIDE, DistanceMetric::Cosine).expect("test: index");
    for id in 0..WIDE_ROWS {
        index.insert(id, &wide(id));
    }
    let query = wide(WIDE_ROWS + 7);
    let pool: Vec<ScoredResult> = (0..300).map(|id| ScoredResult::new(id, 0.0)).collect();
    take_rescorings();
    index.rescore(&query, &pool);
    let explicit = take_rescorings();
    index
        .search_with_rerank_with_ef(&query, 10, 300, 400)
        .expect("test: explicit rerank");
    let walked = take_rescorings();
    index
        .search_with_rerank_quality(&query, 10, 300, SearchQuality::Balanced)
        .expect("test: quality rerank");
    let quality = take_rescorings();
    for (path, rescorings) in [
        ("rescore", explicit),
        ("with_ef", walked),
        ("quality", quality),
    ] {
        assert!(!rescorings.is_empty(), "{path}: no rescoring recorded");
        for (on_device, rows) in rescorings {
            assert!(rows * WIDE > 262_144, "{path}: premise, pool {rows}");
            assert!(on_device, "{path}: pool {rows} rescored on the host");
        }
    }
}
