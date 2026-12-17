//! Tests of the device a rescoring of a walk's candidates runs on.

use super::take_rescorings;
use crate::index::hnsw::index::{HnswIndex, IndexRowScores, NativeSearch};
use crate::index::VectorIndex;
use crate::{DistanceMetric, SearchQuality};

/// A 512-dimension Cosine index of 800 rows: a Balanced page of 200 rescores
/// an oversampled pool of 600 rows, past the device rerank threshold, while
/// the page alone is under it.
fn wide_index() -> HnswIndex {
    let index = HnswIndex::new(512, DistanceMetric::Cosine).expect("test: index");
    for id in 0u16..800 {
        let v: Vec<f32> = (0..512u16)
            .map(|axis| (f32::from(id) * 0.37 + f32::from(axis) * 0.011).sin())
            .collect();
        index.insert(u64::from(id), &v);
    }
    index
}

/// The device a search's rescoring runs on is the one [`HnswIndex::row_scores`]
/// gives the search: decided once, for the pool the search rescores, and
/// passed down — the rescoring decides nothing of its own.
#[test]
fn a_rescoring_runs_on_the_device_row_scores_gives_the_search() {
    let index = wide_index();
    let query: Vec<f32> = (0..512u16)
        .map(|axis| (f32::from(axis) * 0.013).cos())
        .collect();
    for k in [10, 200] {
        let quality = SearchQuality::Balanced;
        let IndexRowScores::Rerank { device } =
            index.row_scores(NativeSearch::Automatic, quality, k)
        else {
            panic!("test: k={k} rescores its rows");
        };
        take_rescorings();
        let page = index
            .search_with_quality(&query, k, quality)
            .expect("test: search");
        assert_eq!(page.len(), k);
        let devices: Vec<bool> = take_rescorings().iter().map(|&(on, _)| on).collect();
        assert_eq!(devices, [device], "k={k}");
    }
}
