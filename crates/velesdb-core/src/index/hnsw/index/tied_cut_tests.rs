//! A walk's cut inside a tie of the graph: the rows the graph ties compete
//! for the page by their stored scores, the walk read deeper to find them.

use crate::distance::DistanceMetric;
use crate::index::hnsw::auto_walks;
use crate::index::hnsw::index::HnswIndex;
use crate::index::VectorIndex;
use crate::scored_result::ScoredResult;
use crate::{HnswParams, SearchQuality, StorageMode};

use super::{Cut, Walked, DEEPER_WALKS};
use crate::index::hnsw::native::admitted::Sure;

const QUERY: [f32; 2] = [1.0, 0.0];

const ADAPTIVE: SearchQuality = SearchQuality::Adaptive {
    min_ef: 32,
    max_ef: 512,
};

/// `rows` rows the Jaccard graph ties at zero, and whose stored vectors rank
/// them by id, highest first.
fn tied(rows: u16) -> HnswIndex {
    let index = HnswIndex::new(2, DistanceMetric::Jaccard).expect("test: index");
    for id in 0..rows {
        index.insert(u64::from(id), &[1e-12 * f32::from(id + 1), 0.0]);
    }
    index
}

/// The same under Cosine, whose stored form is the normalized vector.
fn tied_under_cosine() -> HnswIndex {
    let index = HnswIndex::new(2, DistanceMetric::Cosine).expect("test: index");
    for id in 0..128_u16 {
        index.insert(u64::from(id), &[1e-10 * f32::from(id), 1.0]);
    }
    index
}

/// 128 rows no two of which the Cosine graph ties, nearest first by id.
fn separated() -> HnswIndex {
    let index = HnswIndex::new(2, DistanceMetric::Cosine).expect("test: index");
    for id in 1..=128_u16 {
        index.insert(u64::from(id), &[1.0, 0.01 * f32::from(id)]);
    }
    index
}

fn bits(rows: &[ScoredResult]) -> Vec<(u64, u32)> {
    rows.iter().map(|r| (r.id, r.score.to_bits())).collect()
}

fn ids_where(rows: u32, admit: impl Fn(u32) -> bool) -> roaring::RoaringBitmap {
    (0..rows).filter(|&id| admit(id)).collect()
}

/// The best `k` of `rows` by the score of their stored vectors.
fn best_by_stored(index: &HnswIndex, rows: &[ScoredResult], k: usize) -> Vec<(u64, u32)> {
    let mut rescored = index.rerank_candidates_simd(&QUERY, rows);
    index.metric.sort_scored_results(&mut rescored);
    rescored.truncate(k);
    bits(&rescored)
}

#[test]
fn the_graph_ties_rows_their_stored_vectors_tell_apart() {
    for index in [tied(128), tied_under_cosine()] {
        let walked = index.search_hnsw_only(&QUERY, 128, 512);
        assert_eq!(walked.len(), 128);
        let first = walked[0].score.to_bits();
        assert!(walked.iter().all(|row| row.score.to_bits() == first));
        let ranked: Vec<u64> = best_by_stored(&index, &walked, 128)
            .iter()
            .map(|&(id, _)| id)
            .collect();
        assert_eq!(ranked, (0..128).rev().collect::<Vec<u64>>());
    }
}

#[test]
fn a_cut_inside_a_tie_is_read_past_until_the_walk_covers_the_index() {
    for index in [tied(128), tied_under_cosine()] {
        let exact = bits(&index.brute_force_search_rayon(&QUERY, 70));
        for quality in [
            SearchQuality::Fast,
            SearchQuality::Balanced,
            SearchQuality::Accurate,
            SearchQuality::Custom(64),
            ADAPTIVE,
        ] {
            let rows = index
                .search_with_quality(&QUERY, 70, quality)
                .expect("test: search");
            assert_eq!(bits(&rows), exact, "{quality:?}");
            let batch = index
                .search_batch_parallel(&[&QUERY], 70, quality)
                .expect("test: batch");
            assert_eq!(bits(&batch[0]), exact, "batch {quality:?}");
        }
    }
}

#[test]
fn a_bitmap_walk_that_covers_the_index_returns_the_exact_page() {
    let index = tied(128);
    let evens = ids_where(128, |id| id % 2 == 0);
    for quality in [
        SearchQuality::Fast,
        SearchQuality::Balanced,
        SearchQuality::Accurate,
        SearchQuality::Custom(64),
        ADAPTIVE,
    ] {
        for k in [3, 20, 40] {
            let rows = index
                .search_with_quality_and_bitmap(&QUERY, k, quality, &evens)
                .expect("test: bitmap search");
            let exact = index
                .full_scan_with_bitmap(&QUERY, k, &evens)
                .expect("test: scan");
            assert_eq!(bits(&rows), bits(&exact), "{quality:?} k={k}");
        }
    }
}

/// Fewer admitted rows than the page asks for: the last admitted row is the
/// one the cut is compared with.
#[test]
fn a_bitmap_walk_left_short_reads_on_to_the_rest_of_its_tie() {
    let index = tied(128);
    let eighths = ids_where(128, |id| id % 8 == 0);
    let rows = index
        .search_with_quality_and_bitmap(&QUERY, 10, SearchQuality::Custom(16), &eighths)
        .expect("test: bitmap search");
    let exact = index
        .full_scan_with_bitmap(&QUERY, 10, &eighths)
        .expect("test: scan");
    assert_eq!(bits(&rows), bits(&exact));
}

#[test]
fn a_cut_that_splits_no_tie_costs_no_second_walk() {
    let index = separated();
    let before = auto_walks();
    let rows = index
        .search_with_quality(&QUERY, 70, SearchQuality::Balanced)
        .expect("test: search");
    assert_eq!(auto_walks() - before, 1);
    assert_eq!(rows.len(), 70);
    assert_eq!(bits(&rows), best_by_stored(&index, &rows, 70));
}

/// 128 rows in groups of four copies: a cut that falls inside a group is settled by
/// the rows the walk has read already.
#[test]
fn a_tie_the_walk_read_whole_costs_no_second_walk() {
    for mode in [StorageMode::Full, StorageMode::SQ8] {
        let mut params = HnswParams::auto(2);
        params.storage_mode = mode;
        let index = HnswIndex::with_params(2, DistanceMetric::Cosine, params).expect("test: index");
        for id in 0..128_u16 {
            index.insert(u64::from(id), &[1.0, 0.01 * f32::from(id / 4)]);
        }
        let before = auto_walks();
        let rows = index
            .search_with_quality(&QUERY, 10, SearchQuality::Custom(64))
            .expect("test: search");
        assert!(auto_walks() - before <= 1, "{mode:?}");
        let exact = index.brute_force_search_rayon(&QUERY, 10);
        assert_eq!(bits(&rows), bits(&exact), "{mode:?}");
    }
}

/// The under-filled first walk runs its one retry, which stops on the only
/// admitted row: the row read past it does not tie it, and nothing is read
/// deeper.
#[test]
fn a_walk_that_stops_on_an_admitted_row_is_not_read_deeper() {
    let index = separated();
    let only = ids_where(129, |id| id == 32);
    let before = auto_walks();
    let rows = index
        .search_with_quality_and_bitmap(&QUERY, 1, SearchQuality::Custom(16), &only)
        .expect("test: bitmap search");
    assert_eq!(auto_walks() - before, 2);
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [32]);
}

/// Twenty rows apart, then forty the graph ties, then sixty apart: nearest
/// first, by id but for the tied ones, whose stored vectors rank them by id
/// highest first.
fn tied_past_the_first_walk() -> HnswIndex {
    let index = HnswIndex::new(2, DistanceMetric::Cosine).expect("test: index");
    for id in 0..120_u16 {
        let vector = match id {
            0..20 => [1.0, 0.01 * f32::from(id + 1)],
            20..60 => [1e-10 * f32::from(id), 1.0],
            _ => [-0.01 * f32::from(id - 59), 1.0],
        };
        index.insert(u64::from(id), &vector);
    }
    index
}

/// The retry of a walk that admitted too few rows ends where the retry did,
/// not where the first walk did: here the first walk stops among rows apart,
/// and its retry inside a tie, which is read past like any other.
#[test]
fn the_cut_after_a_retry_is_where_it_ended() {
    let index = tied_past_the_first_walk();
    let tied = ids_where(120, |id| (20..60).contains(&id));
    let first = index.search_hnsw_only_filtered(&QUERY, Cut::PastTie(1), Sure::of(1), 16, &tied);
    assert!(first.rows.is_empty(), "PREMISE: the first walk admits none");
    let retry = index.search_hnsw_only_filtered(&QUERY, Cut::PastTie(1), Sure::of(1), 32, &tied);
    let last = retry.rows.last().map(|row| row.score);
    assert!(last.is_some(), "PREMISE: the retry admits rows");
    assert_eq!(
        retry.cut, last,
        "PREMISE: the retry's cut is inside the tie"
    );
    assert_ne!(first.cut, last, "PREMISE: the first walk's cut is not");

    let before = auto_walks();
    let rows = index
        .search_with_quality_and_bitmap(&QUERY, 1, SearchQuality::Custom(16), &tied)
        .expect("test: bitmap search");

    assert_eq!(
        auto_walks() - before,
        2 + DEEPER_WALKS,
        "the walk, its retry, then the deeper walks past the tie"
    );
    let exact = index
        .full_scan_with_bitmap(&QUERY, 1, &tied)
        .expect("test: scan");
    assert_eq!(bits(&rows), bits(&exact));
}

/// The premise of reading past a tie under Cosine and Jaccard only: under
/// the other metrics the graph's score is the stored vector's, bit for bit.
#[test]
fn the_other_metrics_score_a_row_in_the_graph_as_its_stored_vector_does() {
    for metric in [
        DistanceMetric::Euclidean,
        DistanceMetric::DotProduct,
        DistanceMetric::Hamming,
    ] {
        for dimension in [4_u64, 16, 67] {
            let spread = |id: u64| -> Vec<f32> {
                (0..dimension)
                    .map(|axis| {
                        let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
                        f32::from(u16::try_from(mixed).expect("test: below 1000")) / 1_000.0
                    })
                    .collect()
            };
            let size = usize::try_from(dimension).expect("test: dimension");
            let index = HnswIndex::new(size, metric).expect("test: index");
            for id in 0..150 {
                index.insert(id, &spread(id));
            }
            let query = spread(1_000);
            let walked = index.search_hnsw_only(&query, 150, 600);
            assert!(walked.len() > 100, "{metric:?} {dimension}");
            let stored = index.rerank_candidates_simd(&query, &walked);
            assert_eq!(bits(&walked), bits(&stored), "{metric:?} {dimension}");
        }
    }
}

/// A tie wider than the escalation reads: two deeper walks, then the best
/// rows by stored score among those the last walk read — not a scan of the
/// index.
#[test]
fn the_escalation_stops_after_two_deeper_walks() {
    let index = tied(2_000);
    let rows = index
        .search_with_quality(&QUERY, 20, ADAPTIVE)
        .expect("test: search");
    let deepest = 20 << DEEPER_WALKS;
    let read = index.graph_walk(&QUERY, ADAPTIVE, Cut::PastTie(20), 20, deepest);
    assert_eq!(read.rows.len(), deepest);
    assert_eq!(bits(&rows), best_by_stored(&index, &read.rows, 20));
    // An approximation, as the walk is: the tie reaches past what it read.
    let exact = index.brute_force_search_rayon(&QUERY, 20);
    assert_ne!(bits(&rows), bits(&exact));
}

/// A walk four times as wide as its page has read enough of a tie, wherever it ended.
#[test]
fn a_walk_wide_for_its_page_is_not_read_deeper() {
    let index = tied(2_000);
    for (page, walks) in [(10, 1), (16, 1), (17, 2), (33, 3)] {
        let before = auto_walks();
        let rows = index
            .search_with_quality(&QUERY, page, SearchQuality::Custom(64))
            .expect("test: search");
        assert_eq!(auto_walks() - before, walks, "a page of {page}");
        assert_eq!(rows.len(), page);
    }
}

#[test]
fn a_bitmap_walk_stops_after_two_deeper_walks() {
    let index = tied(2_000);
    let every = ids_where(2_000, |_| true);
    let before = auto_walks();
    let rows = index
        .search_with_quality_and_bitmap(&QUERY, 3, SearchQuality::Custom(16), &every)
        .expect("test: bitmap search");
    assert_eq!(auto_walks() - before, 1 + DEEPER_WALKS);
    let deepest = 16 << DEEPER_WALKS;
    // And one node past it, which tells of a tie.
    let read = index
        .search_hnsw_only_filtered(&QUERY, Cut::PastTie(3), Sure::of(3), deepest, &every)
        .rows;
    assert_eq!(read.len(), deepest + 1);
    assert_eq!(bits(&rows), best_by_stored(&index, &read, 3));
}

/// A filtered walk returns the page and the rows tied with its last one, not every
/// candidate it met: each costs a search by codes the reading of a vector.
#[test]
fn a_bitmap_walk_returns_no_more_than_its_page() {
    let index = separated();
    let even = ids_where(129, |id| id % 2 == 0);
    let walked = index.bitmap_walk(
        &QUERY,
        (5, Sure::of(5)),
        1,
        SearchQuality::Custom(64),
        &even,
    );
    let ids: Vec<u64> = walked.rows.iter().map(|row| row.id).collect();
    assert_eq!(ids, [2, 4, 6, 8, 10]);
}

#[test]
fn a_walk_is_read_deeper_only_while_its_cut_ties_the_last_row_kept() {
    let index = tied(128);
    let row = |id: u64, score: f32| ScoredResult::new(id, score);
    let scales = |walks: &[Walked]| -> Vec<usize> {
        let copy = |walk: &Walked| Walked {
            rows: walk.rows.clone(),
            cut: walk.cut,
        };
        let mut asked = vec![1];
        index.read_past_tied_cut(2, copy(&walks[0]), |scale| {
            asked.push(scale);
            Some(copy(&walks[asked.len() - 1]))
        });
        asked
    };
    let walk = |scores: &[f32], cut: Option<f32>| Walked {
        rows: (0..)
            .zip(scores)
            .map(|(id, &score)| row(id, score))
            .collect(),
        cut,
    };
    // No tie at the cut, a walk that ran out, no row kept: one walk.
    assert_eq!(scales(&[walk(&[0.9, 0.8], Some(0.7))]), [1]);
    assert_eq!(scales(&[walk(&[0.9, 0.8], None)]), [1]);
    assert_eq!(scales(&[walk(&[], Some(0.7))]), [1]);
    // A tie the second walk reads past.
    let tie = || walk(&[0.9, 0.8], Some(0.8));
    assert_eq!(scales(&[tie(), walk(&[0.9, 0.8, 0.8], Some(0.7))]), [1, 2]);
    // Fewer rows than the page: the last one is the row kept.
    assert_eq!(
        scales(&[walk(&[0.8], Some(0.8)), walk(&[0.8], None)]),
        [1, 2]
    );
    // A tie no walk reads past: two deeper walks, no more.
    assert_eq!(scales(&[tie(), tie(), tie(), tie()]), [1, 2, 4]);
}

/// The one cut rule: of the rows a walk read, the first `k` and those the
/// graph ties with the `k`-th have a claim on the page; a row the graph
/// ranks strictly after them has none, however deep the walk read.
#[test]
fn only_the_rows_through_the_cut_tie_have_a_claim_on_the_page() {
    let index = tied(128);
    let read = Walked {
        rows: (0..)
            .zip([0.9, 0.8, 0.8, 0.7])
            .map(|(id, score)| ScoredResult::new(id, score))
            .collect(),
        cut: Some(0.6),
    };
    let rows = index.read_past_tied_cut(2, read, |_| None);
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [0, 1, 2]);
}

/// A filter that admits every row returns the page no filter returns when
/// the cut falls inside a tie of the graph: both walks keep their rows by
/// the same cut rule.
#[test]
fn an_all_admitting_bitmap_returns_the_unfiltered_page_in_a_tie() {
    for index in [tied(128), tied_under_cosine()] {
        let every = ids_where(128, |_| true);
        for quality in [
            SearchQuality::Fast,
            SearchQuality::Balanced,
            SearchQuality::Accurate,
            SearchQuality::Custom(64),
            ADAPTIVE,
        ] {
            let plain = index
                .search_with_quality(&QUERY, 70, quality)
                .expect("test: search");
            let filtered = index
                .search_with_quality_and_bitmap(&QUERY, 70, quality, &every)
                .expect("test: bitmap search");
            assert_eq!(bits(&filtered), bits(&plain), "{quality:?}");
        }
    }
}
