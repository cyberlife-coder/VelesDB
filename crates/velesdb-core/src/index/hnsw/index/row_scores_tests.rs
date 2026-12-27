//! A search scores each row it returns on the vector the index stores for
//! it, whatever the depth it reads to.

use crate::distance::DistanceMetric;
use crate::index::hnsw::index::rerank::take_rescorings;
use crate::index::hnsw::index::{BitmapSearch, HnswIndex, IndexRowScores, NativeSearch};
use crate::index::VectorIndex;
use crate::scored_result::ScoredResult;
use crate::SearchQuality;

const DIM: u64 = 8;
const ROWS: u64 = 400;

const QUALITIES: [SearchQuality; 6] = [
    SearchQuality::Fast,
    SearchQuality::Balanced,
    SearchQuality::Accurate,
    SearchQuality::Custom(64),
    SearchQuality::Adaptive {
        min_ef: 32,
        max_ef: 512,
    },
    SearchQuality::AutoTune,
];

pub(super) fn vector(id: u64) -> Vec<f32> {
    (0..DIM)
        .map(|axis| {
            let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
            f32::from(u16::try_from(mixed).expect("test: below 1000")) / 1_000.0 + 0.001
        })
        .collect()
}

fn filled(index: HnswIndex) -> HnswIndex {
    for id in 0..ROWS {
        index.insert(id, &vector(id));
    }
    index
}

pub(super) fn index(metric: DistanceMetric) -> HnswIndex {
    let dimension = usize::try_from(DIM).expect("test: dimension");
    filled(HnswIndex::new(dimension, metric).expect("test: index"))
}

fn fast_insert_index(metric: DistanceMetric) -> HnswIndex {
    let dimension = usize::try_from(DIM).expect("test: dimension");
    filled(HnswIndex::new_fast_insert(dimension, metric).expect("test: index"))
}

pub(super) fn query() -> Vec<f32> {
    vector(ROWS + 7)
}

pub(super) fn bits(rows: &[ScoredResult]) -> Vec<(u64, u32)> {
    rows.iter().map(|r| (r.id, r.score.to_bits())).collect()
}

/// `rows`, each with the score its stored vector gives it.
pub(super) fn on_stored_vectors(index: &HnswIndex, rows: &[ScoredResult]) -> Vec<(u64, u32)> {
    bits(&index.rerank_candidates_simd(&query(), rows))
}

fn evens() -> roaring::RoaringBitmap {
    (0..ROWS)
        .filter(|id| id % 2 == 0)
        .map(|id| u32::try_from(id).expect("test: small id"))
        .collect()
}

#[test]
fn a_default_search_scores_its_rows_on_their_stored_vectors_at_any_depth() {
    for metric in [DistanceMetric::Cosine, DistanceMetric::Jaccard] {
        let index = index(metric);
        for quality in QUALITIES {
            for k in [10, 150, 250, 400] {
                let rows = index
                    .search_with_quality(&query(), k, quality)
                    .expect("test: search");
                assert_eq!(rows.len(), k, "{metric:?} {quality:?} k={k}");
                assert_eq!(
                    bits(&rows),
                    on_stored_vectors(&index, &rows),
                    "{metric:?} {quality:?} k={k}"
                );
            }
        }
    }
}

#[test]
fn a_batch_scores_its_rows_as_a_single_search_does() {
    let index = index(DistanceMetric::Cosine);
    let query = query();
    for quality in QUALITIES {
        for k in [10, 250] {
            let single = index
                .search_with_quality(&query, k, quality)
                .expect("test: search");
            let batch = index
                .search_batch_parallel(&[&query], k, quality)
                .expect("test: batch");
            assert_eq!(bits(&batch[0]), bits(&single), "{quality:?} k={k}");
        }
    }
}

#[test]
fn a_bitmap_walk_scores_its_rows_on_their_stored_vectors() {
    for metric in [DistanceMetric::Cosine, DistanceMetric::Jaccard] {
        let index = index(metric);
        let allowed = evens();
        for quality in QUALITIES {
            let rows = index
                .search_with_quality_and_bitmap(&query(), 20, quality, &allowed)
                .expect("test: bitmap search");
            assert_eq!(rows.len(), 20, "{metric:?} {quality:?}");
            let stored: Vec<_> = index
                .rerank_candidates_simd(&query(), &rows)
                .iter()
                .map(|r| (r.id, metric.clamp_score(r.score).to_bits()))
                .collect();
            assert_eq!(bits(&rows), stored, "{metric:?} {quality:?}");
        }
    }
}

/// The premise of the tests above: the graph's score of a row is not the
/// score of its stored vector, so a search that returned it would fail them.
#[test]
fn an_index_without_exact_distances_returns_the_graph_score() {
    let index = fast_insert_index(DistanceMetric::Cosine);
    let rows = index
        .search_with_quality(&query(), 250, SearchQuality::Balanced)
        .expect("test: search");
    let walked = index.search_hnsw_only(&query(), 250, SearchQuality::Balanced.ef_search(250));
    assert_eq!(bits(&rows), bits(&walked));
    assert_ne!(bits(&rows), on_stored_vectors(&index, &rows));
}

#[test]
fn the_scorer_of_a_default_search_does_not_depend_on_its_depth() {
    let index = index(DistanceMetric::Cosine);
    let rescored = IndexRowScores::Rerank { device: false };
    for quality in QUALITIES {
        for pool in [1, 10, 199, 200, 201, 400, 4_000] {
            assert_eq!(
                index.row_scores(NativeSearch::Automatic, quality, pool),
                rescored,
                "{quality:?} pool={pool}"
            );
            assert_eq!(
                index.bitmap_row_scores(BitmapSearch::Walk, quality),
                IndexRowScores::Bitmap,
                "{quality:?} pool={pool}"
            );
        }
    }
    let perfect = SearchQuality::Perfect;
    assert_eq!(
        index.row_scores(NativeSearch::Automatic, perfect, 10),
        IndexRowScores::Arena
    );
    assert_eq!(
        index.bitmap_row_scores(BitmapSearch::Walk, perfect),
        IndexRowScores::Bitmap
    );
}

#[test]
fn an_index_without_exact_distances_scores_by_the_graph() {
    let index = fast_insert_index(DistanceMetric::Cosine);
    for quality in QUALITIES {
        assert_eq!(
            index.row_scores(NativeSearch::Automatic, quality, 10),
            IndexRowScores::Graph,
            "{quality:?}"
        );
    }
    // `Perfect` scans every stored vector whatever the index.
    assert_eq!(
        index.row_scores(NativeSearch::Automatic, SearchQuality::Perfect, 10),
        IndexRowScores::Arena
    );
    assert_eq!(
        index.bitmap_row_scores(BitmapSearch::Walk, SearchQuality::Balanced),
        IndexRowScores::Graph
    );
    // A `Perfect` bitmap search scans its bitmap's rows whatever the index.
    assert_eq!(
        index.bitmap_row_scores(BitmapSearch::Walk, SearchQuality::Perfect),
        IndexRowScores::Bitmap
    );
}

#[test]
fn an_index_small_enough_to_scan_scores_as_its_scan_does() {
    let index = HnswIndex::new(2, DistanceMetric::Cosine).expect("test: index");
    for id in 0..100_u16 {
        index.insert(u64::from(id), &[1.0, f32::from(id)]);
    }
    for quality in QUALITIES {
        assert_eq!(
            index.row_scores(NativeSearch::Automatic, quality, 10),
            IndexRowScores::Arena,
            "{quality:?}"
        );
        assert_eq!(
            index.bitmap_row_scores(BitmapSearch::Walk, quality),
            IndexRowScores::Bitmap,
            "{quality:?}"
        );
    }
}

#[cfg(feature = "persistence")]
#[test]
fn a_rerank_option_names_its_scorer_at_any_quality_and_depth() {
    let index = index(DistanceMetric::Cosine);
    assert_eq!(NativeSearch::of(None), NativeSearch::Automatic);
    for quality in QUALITIES.into_iter().chain([SearchQuality::Perfect]) {
        for pool in [10, 400] {
            assert_eq!(
                index.row_scores(NativeSearch::of(Some(false)), quality, pool),
                IndexRowScores::Graph,
                "{quality:?}"
            );
            assert_eq!(
                index.row_scores(NativeSearch::of(Some(true)), quality, pool),
                IndexRowScores::Rerank { device: false },
                "{quality:?}"
            );
            assert_eq!(
                index.full_depth_row_scores(quality, None),
                index.row_scores(NativeSearch::Automatic, quality, pool),
                "{quality:?}"
            );
        }
    }
}

/// A pool wider than `k` exists only while the index holds more than twice
/// `k` rows, under the qualities that walk at a fixed `ef_search`.
#[test]
fn a_search_oversamples_only_while_the_index_is_large_enough() {
    let index = index(DistanceMetric::Cosine);
    let pool =
        |quality: SearchQuality, k: usize| index.oversampled_pool(quality, k, quality.ef_search(k));
    assert_eq!(pool(SearchQuality::Fast, 10), Some(48));
    assert_eq!(pool(SearchQuality::Balanced, 10), Some(80));
    assert_eq!(pool(SearchQuality::Accurate, 10), Some(256));
    assert_eq!(pool(SearchQuality::Balanced, 199), Some(597));
    assert_eq!(pool(SearchQuality::Balanced, 200), None);
    assert_eq!(pool(SearchQuality::AutoTune, 10), None);
    assert_eq!(
        pool(
            SearchQuality::Adaptive {
                min_ef: 32,
                max_ef: 512
            },
            10
        ),
        None
    );
    assert_eq!(pool(SearchQuality::Perfect, 10), None);
}

#[cfg(feature = "persistence")]
#[test]
fn a_vector_scored_as_stored_carries_the_score_of_its_indexed_copy() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::Euclidean,
        DistanceMetric::DotProduct,
        DistanceMetric::Hamming,
        DistanceMetric::Jaccard,
    ] {
        let index = index(metric);
        let every: Vec<ScoredResult> = (0..ROWS).map(|id| ScoredResult::new(id, 0.0)).collect();
        for row in index.rerank_candidates_simd(&query(), &every) {
            let from_storage = index.score_as_stored(&query(), &vector(row.id));
            assert_eq!(
                from_storage.to_bits(),
                metric.clamp_score(row.score).to_bits(),
                "{metric:?} row {}",
                row.id
            );
        }
    }
}

#[cfg(feature = "persistence")]
#[test]
fn scoring_a_vector_as_stored_waits_for_no_lock_of_the_index() {
    let index = index(DistanceMetric::Cosine);
    let held = index.inner.write();
    let (scored, wait) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let score = index.score_as_stored(&query(), &vector(3));
            scored.send(score).expect("test: the receiver waits");
        });
        let answer = wait.recv_timeout(std::time::Duration::from_secs(3));
        drop(held);
        assert!(answer.is_ok(), "the scoring waited for the index's lock");
    });
}

#[cfg(feature = "persistence")]
#[test]
fn a_near_score_refuses_another_dimension_and_ranks_a_nan_last() {
    let index = index(DistanceMetric::Cosine);
    assert_eq!(index.near_score_as_stored(&query(), &[1.0, 2.0]), None);
    let mut broken = vector(3);
    broken[0] = f32::NAN;
    assert_eq!(
        index.near_score_as_stored(&query(), &broken),
        Some(f32::NEG_INFINITY)
    );
}

/// A forced rerank scores each candidate on its stored vector once: the
/// search that finds the candidates already did where the index keeps exact
/// distances, and the rerank does where the index returns the graph's
/// score. Observed at the rescoring itself: the rows the forced rerank
/// rescores are those the search that finds its candidates rescores, and no
/// more; on an index without exact distances, each candidate once.
#[test]
fn a_forced_rerank_scores_each_candidate_once() {
    let query = query();
    let rescored = |rescorings: Vec<(bool, usize)>| -> usize {
        rescorings.iter().map(|&(_, rows)| rows).sum()
    };
    for metric in [DistanceMetric::Cosine, DistanceMetric::Jaccard] {
        let exact = index(metric);
        for quality in QUALITIES {
            take_rescorings();
            exact
                .search_with_quality_needing(&query, 40, 10, quality)
                .expect("test: search");
            let by_the_search = rescored(take_rescorings());
            let rows = exact
                .search_with_rerank_quality(&query, 10, 40, quality)
                .expect("test: forced rerank");
            assert_eq!(
                rescored(take_rescorings()),
                by_the_search,
                "{metric:?} {quality:?}"
            );
            assert_eq!(rows.len(), 10, "{metric:?} {quality:?}");
            assert_eq!(
                bits(&rows),
                on_stored_vectors(&exact, &rows),
                "{metric:?} {quality:?}"
            );
        }
        let graph = fast_insert_index(metric);
        take_rescorings();
        let rows = graph
            .search_with_rerank_quality(&query, 10, 40, SearchQuality::Balanced)
            .expect("test: forced rerank");
        assert_eq!(rescored(take_rescorings()), 40, "{metric:?}");
        assert_eq!(bits(&rows), on_stored_vectors(&graph, &rows), "{metric:?}");
    }
}

/// A search whose caller scores the rows itself does not first score the
/// rows its walk read: they come with the graph's score, the stored score
/// owed to those the caller leaves unscored.
#[cfg(feature = "persistence")]
#[test]
fn a_candidate_search_leaves_the_rows_it_read_to_its_caller() {
    let query = query();
    let adaptive = QUALITIES[4];
    let exact = index(DistanceMetric::Cosine);
    let (rows, owed) = exact
        .search_candidates_needing(&query, 50, 10, adaptive)
        .expect("test: candidates");
    assert!(owed, "the rows the walk read are the caller's to score");
    let walked = exact.graph_candidates(&query, adaptive, 50, 50, 10);
    assert_eq!(bits(&rows), bits(&walked));
    assert_ne!(bits(&rows), on_stored_vectors(&exact, &rows));

    // An oversampled pool chooses its rows by their stored scores.
    let (rows, owed) = exact
        .search_candidates_needing(&query, 50, 10, SearchQuality::Balanced)
        .expect("test: candidates");
    assert!(!owed, "a pool's rows are chosen by their stored scores");
    assert_eq!(bits(&rows), on_stored_vectors(&exact, &rows));

    // An index without exact distances returns the graph's score anyway.
    let (_, owed) = fast_insert_index(DistanceMetric::Cosine)
        .search_candidates_needing(&query, 50, 10, adaptive)
        .expect("test: candidates");
    assert!(!owed, "the graph's score is what such an index returns");
}

/// A row the index stops mapping between the walk and the rescoring has no
/// stored vector left to score: every rescoring drops it.
#[test]
fn a_row_unmapped_before_the_rescoring_is_dropped() {
    let query = query();
    let ids = |rows: &[ScoredResult]| -> Vec<u64> { rows.iter().map(|row| row.id).collect() };
    for metric in [DistanceMetric::Cosine, DistanceMetric::Jaccard] {
        let exact = index(metric);
        let walked = exact.search_hnsw_only(&query, 20, 64);
        assert_eq!(walked.len(), 20, "{metric:?}");
        let gone = walked[3].id;
        assert!(exact.remove(gone), "{metric:?}: premise");
        let kept: Vec<u64> = ids(&walked).into_iter().filter(|&id| id != gone).collect();

        let stored = exact.rerank_candidates_simd(&query, &walked);
        assert_eq!(ids(&stored), kept, "{metric:?}: stored scores");
        let graph = exact.graph_scored(&query, &walked);
        assert_eq!(ids(&graph), kept, "{metric:?}: graph scores");
        let (page, _) = exact.rerank_sort_and_truncate_timed(&query, &walked, 20, false);
        assert_eq!(page.len(), 19, "{metric:?}");
        assert!(!ids(&page).contains(&gone), "{metric:?}: the page");
    }
}

/// A 64-dimension Cosine index wide enough that a rescoring takes whole
/// microseconds, with a latency target the average can adapt a pool to.
fn timed_index() -> HnswIndex {
    let index = HnswIndex::new(64, DistanceMetric::Cosine).expect("test: index");
    index.set_rerank_latency_target_us(1);
    for id in 0u16..1500 {
        let v: Vec<f32> = (0..64u16)
            .map(|axis| (f32::from(id * 5 + axis) * 0.0013).sin())
            .collect();
        index.insert(u64::from(id), &v);
    }
    index
}

/// Only an oversampled rescoring feeds the rerank latency average: it is the
/// one whose pool the average adapts. A page past half the index, an
/// adaptive or auto-tuned search and a batch past oversampling rescore the
/// rows they read and leave it untouched; a short page of the same index,
/// the control, feeds it.
#[test]
fn only_an_oversampled_rescoring_feeds_the_rerank_latency_average() {
    let index = timed_index();
    let query: Vec<f32> = (0..64u16)
        .map(|axis| (f32::from(axis) * 0.009).cos())
        .collect();
    let adaptive = SearchQuality::Adaptive {
        min_ef: 32,
        max_ef: 512,
    };
    for (k, quality) in [
        (1000, SearchQuality::Balanced),
        (20, adaptive),
        (20, SearchQuality::AutoTune),
    ] {
        assert_eq!(
            index.oversampled_pool(quality, k, quality.ef_search(k)),
            None
        );
        let rows = index
            .search_with_quality(&query, k, quality)
            .expect("test: search");
        assert!(!rows.is_empty(), "{quality:?} k={k}");
        assert_eq!(
            index.rerank_latency_ema_us(),
            0,
            "{quality:?} k={k} fed the average"
        );
    }
    let batch = index
        .search_batch_parallel(&[query.as_slice()], 1000, SearchQuality::Balanced)
        .expect("test: batch");
    assert!(!batch[0].is_empty());
    assert_eq!(
        index.rerank_latency_ema_us(),
        0,
        "a batch past oversampling fed the average"
    );

    index
        .search_with_quality(&query, 20, SearchQuality::Accurate)
        .expect("test: search");
    assert!(
        index.rerank_latency_ema_us() > 0,
        "control: an oversampled rescoring feeds the average"
    );
}

/// The index scores a row in the form its graph keeps the vector: one rule,
/// the graph's distance engine's, under every metric and either
/// constructor.
#[test]
fn the_index_and_its_graph_keep_one_stored_form() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::Euclidean,
        DistanceMetric::DotProduct,
        DistanceMetric::Hamming,
        DistanceMetric::Jaccard,
    ] {
        for index in [index(metric), fast_insert_index(metric)] {
            let graph_form = index.inner.read().scoring_graph().stores_unit_norm();
            assert_eq!(index.stores_unit_norm(), graph_form, "{metric:?}");
            assert_eq!(graph_form, metric == DistanceMetric::Cosine, "{metric:?}");
        }
    }
}
