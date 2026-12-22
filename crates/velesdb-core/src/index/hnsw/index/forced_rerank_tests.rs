//! A forced rerank reads one candidate pool for every page within the
//! candidate floor.

use super::tests::{index, query};
use crate::distance::DistanceMetric;
use crate::fusion::{candidate_depth, RERANK_OVERSAMPLING};
use crate::index::hnsw::index::rerank::take_rescorings;
use crate::SearchQuality;

/// Observed at the rescoring itself: a page of 1, 10 or 100 rows under
/// `rerank = true` scores the rows a search for the candidate depth scores.
#[test]
fn a_forced_rerank_reads_one_pool_for_every_page_within_the_floor() {
    let index = index(DistanceMetric::Cosine);
    let query = query();
    for quality in [
        SearchQuality::Fast,
        SearchQuality::Balanced,
        SearchQuality::Accurate,
        SearchQuality::Custom(64),
    ] {
        take_rescorings();
        index
            .search_with_quality(&query, candidate_depth(1, RERANK_OVERSAMPLING), quality)
            .expect("test: search");
        let pool = take_rescorings();
        assert!(!pool.is_empty(), "{quality:?} rescored nothing");
        for k in [1, 10, 100] {
            let rows = index
                .search_as(&query, k, quality, Some(true))
                .expect("test: forced rerank");
            assert_eq!(rows.len(), k, "{quality:?}");
            assert_eq!(take_rescorings(), pool, "{quality:?} for {k} rows");
        }
    }
}
