//! Every rescoring of rows on their stored vectors takes its device from
//! the one decision ([`HnswIndex::rescores_on_device`]) and is recorded at
//! the one rescoring entry ([`HnswIndex::rerank_candidates`]): a bitmap
//! walk's page and a pool no search decided before (a PQ pool) included,
//! which used to score on the host without either.

use super::take_rescorings;
use crate::distance::DistanceMetric;
use crate::index::hnsw::index::{HnswIndex, IndexRowScores, NativeSearch};
use crate::index::VectorIndex;
use crate::scored_result::ScoredResult;
use crate::SearchQuality;

const DIM: usize = 8;
const ROWS: u64 = 400;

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

/// A bitmap walk rescores its page through the rescoring entry, on the
/// device the search's scorer names.
#[test]
fn a_bitmap_walk_rescores_its_page_through_the_one_decision() {
    let index = index();
    let allowed: roaring::RoaringBitmap = (0..u32::try_from(ROWS).expect("test: rows"))
        .filter(|id| id % 2 == 0)
        .collect();
    let quality = SearchQuality::Balanced;
    let IndexRowScores::Rerank { device } =
        index.row_scores(NativeSearch::Automatic, quality, index.len())
    else {
        panic!("premise: an index with exact distances rescores a bitmap walk");
    };
    take_rescorings();
    let rows = index
        .search_bitmap(
            &vector(ROWS + 7),
            10,
            quality,
            &allowed,
            NativeSearch::Automatic,
        )
        .expect("test: bitmap search");
    let rescorings = take_rescorings();
    assert_eq!(rows.len(), 10);
    assert!(!rescorings.is_empty(), "the page was rescored unrecorded");
    for (on_device, rescored) in rescorings {
        assert_eq!(on_device, device, "the search's device");
        assert!(rescored >= rows.len(), "{rescored} rows rescored");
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

#[cfg(feature = "gpu")]
const WIDE: usize = 1_024;
#[cfg(feature = "gpu")]
const WIDE_ROWS: u64 = 400;

#[cfg(feature = "gpu")]
fn wide(id: u64) -> Vec<f32> {
    (0..WIDE as u64)
        .map(|axis| {
            let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("test: below 1000")) / 1_000.0 + 0.001
        })
        .collect()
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
