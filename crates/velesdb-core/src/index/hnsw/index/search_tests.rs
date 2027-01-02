//! Tests for the adaptive-search escalation rule.

use super::should_escalate;
use crate::distance::DistanceMetric;
use crate::index::hnsw::index::HnswIndex;
use crate::index::VectorIndex;
use crate::SearchQuality;

/// A cosine tail that merely lands near zero is not a hard query.
///
/// Under a baseline of `min(|first|, |last|)` this reads as a spread of ~91
/// and escalates; measured from cosine's own floor of `-1.0` it is ~0.92 and
/// correctly does not. Every `Adaptive`/`AutoTune` query whose result tail
/// crosses zero would otherwise pay a second traversal.
#[test]
fn a_cosine_tail_near_zero_is_not_a_hard_query() {
    assert!(
        !should_escalate(DistanceMetric::Cosine, 0.9, -0.01),
        "a 0.9 -> -0.01 spread is ordinary for cosine and must not escalate"
    );
    // What the zero-based baseline would have computed, for contrast.
    let naive = (0.9_f32 - -0.01).abs() / 0.9_f32.abs().min(0.01);
    assert!(
        naive > 2.0,
        "the zero-based baseline really would have escalated here ({naive})"
    );
}

/// A genuinely heterogeneous cosine neighbourhood still escalates.
#[test]
fn a_wide_cosine_neighbourhood_escalates() {
    assert!(should_escalate(DistanceMetric::Cosine, 0.95, -0.9));
}

/// A tightly clustered cosine result set does not.
#[test]
fn a_tight_cosine_neighbourhood_does_not_escalate() {
    assert!(!should_escalate(DistanceMetric::Cosine, 0.95, 0.90));
}

/// Unbounded distance metrics keep the original zero-based relative spread.
///
/// Zero *is* the floor for a distance, so nothing changes for these: the ratio
/// is the meaningful quantity because the scale is set by the data.
#[test]
fn unbounded_metrics_keep_the_zero_based_relative_spread() {
    // A 1.0 -> 100.0 Euclidean gap is a 99x ratio: hard.
    assert!(should_escalate(DistanceMetric::Euclidean, 1.0, 100.0));
    // 10.0 -> 11.0 is a 0.1 ratio: easy.
    assert!(!should_escalate(DistanceMetric::Euclidean, 10.0, 11.0));
    assert!(should_escalate(DistanceMetric::Hamming, 1.0, 64.0));
}

/// Jaccard's floor is zero, so its baseline is unchanged by the floor rule.
#[test]
fn jaccard_floor_is_zero_so_its_baseline_is_unchanged() {
    // 0.9 -> 0.1 : baseline 0.1, spread 8 — hard either way.
    assert!(should_escalate(DistanceMetric::Jaccard, 0.9, 0.1));
    // 0.9 -> 0.5 : baseline 0.5, spread 0.8 — easy either way.
    assert!(!should_escalate(DistanceMetric::Jaccard, 0.9, 0.5));
}

/// A degenerate all-equal result set must not divide by zero into an escalation.
#[test]
fn an_all_equal_result_set_does_not_escalate() {
    assert!(!should_escalate(DistanceMetric::Cosine, 0.5, 0.5));
    assert!(!should_escalate(DistanceMetric::Euclidean, 0.0, 0.0));
    // Cosine pinned at its floor: baseline 0, diff 0 — still no escalation.
    assert!(!should_escalate(DistanceMetric::Cosine, -1.0, -1.0));
}

// --- nodes an upsert or a delete leaves behind ---

const DIM: usize = 16;
const POINTS: u64 = 300;

/// A deterministic, well-spread vector for `id`.
fn spread(id: u64) -> Vec<f32> {
    let mut state = id.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..DIM)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            f32::from(u16::try_from(state >> 48).expect("test: 16 bits")) / 65_536.0
        })
        .collect()
}

/// An index without exact-distance features, as a fast-insert collection
/// runs, which never reranks the walk: the shape the dropped results showed
/// on. Points are inserted one at a time, so the graph is the same on every
/// run.
fn indexes() -> [(&'static str, super::HnswIndex); 1] {
    let fast =
        super::HnswIndex::new_fast_insert(DIM, DistanceMetric::Euclidean).expect("test: index");
    for id in 0..POINTS {
        assert!(fast.insert_and_assign(id, &spread(id)), "premise: placed");
    }
    [("fast-insert", fast)]
}

fn first_id(index: &super::HnswIndex, query: &[f32], quality: crate::SearchQuality) -> Option<u64> {
    index
        .search_with_quality(query, 1, quality)
        .expect("test: search")
        .first()
        .map(|hit| hit.id)
}

/// An upsert leaves the id's old node in the graph, unmapped. A `k = 1`
/// search at the old vector reaches that node first; it must still return
/// the id's live node rather than nothing. 50 ids, each moved a little.
#[test]
fn a_node_an_upsert_left_behind_does_not_take_the_only_place() {
    for (shape, index) in indexes() {
        for id in 0..50 {
            let old = spread(id);
            let mut moved = old.clone();
            moved[0] += 1e-3;
            assert!(index.insert_and_assign(id, &moved), "premise: upserted");
            for quality in [crate::SearchQuality::Fast, crate::SearchQuality::Balanced] {
                assert_eq!(
                    first_id(&index, &old, quality),
                    Some(id),
                    "{shape} index, {quality:?}: id {id} after its upsert"
                );
            }
        }
    }
}

/// A delete leaves the node in the graph, unmapped. A `k = 1` search at
/// its vector must return the nearest point still there, not nothing.
#[test]
fn a_node_a_delete_left_behind_does_not_take_the_only_place() {
    for (shape, index) in indexes() {
        for id in 100..150 {
            assert!(index.remove(id), "premise: deleted");
            for quality in [crate::SearchQuality::Fast, crate::SearchQuality::Balanced] {
                let hit = first_id(&index, &spread(id), quality);
                assert!(
                    hit.is_some_and(|hit| hit != id),
                    "{shape} index, {quality:?}: deleted {id} left {hit:?}"
                );
            }
        }
    }
}

/// A Jaccard index whose vectors carry negative components: on such rows the
/// kernel's ratio of minima to maxima leaves `[0, 1]`.
#[cfg(feature = "persistence")]
fn jaccard_with_negative_weights() -> (super::HnswIndex, Vec<Vec<f32>>) {
    use crate::index::VectorIndex;
    let index = super::HnswIndex::new(4, DistanceMetric::Jaccard).expect("test: index");
    let vectors: Vec<Vec<f32>> = (0u16..300)
        .map(|id| {
            let f = f32::from(id);
            vec![-(f % 7.0) - 1.0, 2.0, (f * 0.37).sin(), 1.0]
        })
        .collect();
    for (id, vector) in (0u64..).zip(&vectors) {
        index.insert(id, vector);
    }
    (index, vectors)
}

/// A row's exact score has one owner: whatever path reads it — a short page,
/// a page past half the index, an adaptive walk, the bitmap walk, the
/// exhaustive scan — it is the score its stored vector gives it, inside the
/// metric's declared range.
#[cfg(feature = "persistence")]
#[test]
fn a_jaccard_row_scores_in_range_and_alike_on_every_path() {
    use crate::SearchQuality;
    let (index, vectors) = jaccard_with_negative_weights();
    let query = [-1.0_f32, 2.0, 0.3, 1.0];
    let (low, high) = DistanceMetric::Jaccard
        .score_range()
        .expect("test: bounded");
    let raw = |v: &[f32]| crate::simd_native::jaccard_similarity_native(&query, v);
    assert!(
        vectors.iter().any(|v| !(low..=high).contains(&raw(v))),
        "premise: the kernel leaves the range on some row"
    );
    let every: roaring::RoaringBitmap = (0u32..300).collect();
    let adaptive = SearchQuality::Adaptive {
        min_ef: 32,
        max_ef: 512,
    };
    for k in [10_usize, 200] {
        let reads = [
            (
                "balanced",
                index.search_with_quality(&query, k, SearchQuality::Balanced),
            ),
            ("adaptive", index.search_with_quality(&query, k, adaptive)),
            (
                "perfect",
                index.search_with_quality(&query, k, SearchQuality::Perfect),
            ),
            (
                "bitmap",
                index.search_with_quality_and_bitmap(&query, k, SearchQuality::Balanced, &every),
            ),
        ];
        for (read, rows) in reads {
            let rows = rows.expect("test: search");
            assert!(!rows.is_empty(), "{read} k={k}");
            let label = format!("{read} k={k}");
            assert_scored_as_stored(&index, &vectors, &query, &rows, &label);
        }
    }
}

/// Every row of `rows` carries the score its stored vector gives it, inside
/// the metric's declared range.
#[cfg(feature = "persistence")]
fn assert_scored_as_stored(
    index: &super::HnswIndex,
    vectors: &[Vec<f32>],
    query: &[f32],
    rows: &[crate::scored_result::ScoredResult],
    label: &str,
) {
    let (low, high) = index.metric.score_range().expect("test: bounded");
    for row in rows {
        let stored = &vectors[usize::try_from(row.id).expect("test: id")];
        assert!(
            (low..=high).contains(&row.score),
            "{label} row {}: {} out of range",
            row.id,
            row.score
        );
        assert_eq!(
            row.score.to_bits(),
            index.score_as_stored(query, stored).to_bits(),
            "{label} row {}",
            row.id
        );
    }
}

/// An index built without exact distances answers `Perfect` from every
/// stored vector on every path: the search, the batch and the scan of an
/// all-admitting bitmap return the same rows with the same score, the one
/// the exact scan of the stored vectors gives them.
#[test]
fn perfect_scores_a_fast_insert_index_on_its_stored_vectors_on_every_path() {
    use crate::index::hnsw::index::HnswIndex;
    use crate::index::VectorIndex;
    use crate::SearchQuality;
    let spread = |id: u64| -> Vec<f32> {
        (0..8_u64)
            .map(|axis| {
                let mixed = (id * 31 + axis * 17).wrapping_mul(2_654_435_761) % 1_000;
                f32::from(u16::try_from(mixed).expect("test: below 1000")) / 1_000.0 + 0.001
            })
            .collect()
    };
    for metric in [DistanceMetric::Cosine, DistanceMetric::Jaccard] {
        let index = HnswIndex::new_fast_insert(8, metric).expect("test: index");
        for id in 0..300 {
            index.insert(id, &spread(id));
        }
        let query = spread(1_000);
        let every: roaring::RoaringBitmap = (0..300).collect();
        let bits = |rows: Vec<crate::scored_result::ScoredResult>| -> Vec<(u64, u32)> {
            rows.iter().map(|r| (r.id, r.score.to_bits())).collect()
        };
        let exact = bits(
            index
                .full_scan_with_bitmap(&query, 20, &every)
                .expect("test: scan"),
        );
        let perfect = SearchQuality::Perfect;
        let searched = index
            .search_with_quality(&query, 20, perfect)
            .expect("test: search");
        assert_eq!(bits(searched), exact, "{metric:?} search");
        let batch = index
            .search_batch_parallel(&[&query], 20, perfect)
            .expect("test: batch");
        assert_eq!(bits(batch[0].clone()), exact, "{metric:?} batch");
        let filtered = index
            .search_with_quality_and_bitmap(&query, 20, perfect, &every)
            .expect("test: bitmap");
        assert_eq!(bits(filtered), exact, "{metric:?} bitmap");
    }
}

/// `Perfect` reads every row whatever `rerank`: no graph walk runs, and the
/// page is the exhaustive scan's — its stored scores, or under
/// `rerank = false` the graph's score of the rows it keeps, as the scan of
/// an all-admitting bitmap gives them.
#[cfg(feature = "persistence")]
#[test]
fn perfect_reads_every_row_whatever_rerank() {
    use crate::index::hnsw::index::{BitmapSearch, HnswIndex};
    use crate::index::hnsw::native::admitted::Sure;
    use crate::index::VectorIndex;
    use crate::SearchQuality;
    let spread = |id: u64| -> Vec<f32> {
        (0..8_u64)
            .map(|axis| (f32::from(u16::try_from(id * 7 + axis * 13).expect("small")) * 0.37).sin())
            .collect()
    };
    let bits = |rows: &[crate::scored_result::ScoredResult]| -> Vec<(u64, u32)> {
        rows.iter().map(|r| (r.id, r.score.to_bits())).collect()
    };
    let index = HnswIndex::new(8, DistanceMetric::Cosine).expect("test: index");
    for id in 0..300 {
        index.insert(id, &spread(id));
    }
    let query = spread(1_000);
    let every: roaring::RoaringBitmap = (0..300).collect();
    for rerank in [None, Some(true), Some(false)] {
        let before = crate::index::hnsw::auto_walks();
        let page = index
            .search_as(&query, 10, SearchQuality::Perfect, rerank)
            .expect("test: search");
        assert_eq!(
            crate::index::hnsw::auto_walks() - before,
            0,
            "{rerank:?}: a walk ran"
        );
        let scanned = index
            .search_bitmap(
                &query,
                10,
                Sure::of(10),
                SearchQuality::Perfect,
                &every,
                BitmapSearch::of(rerank, false),
            )
            .expect("test: bitmap scan");
        assert_eq!(bits(&page), bits(&scanned), "{rerank:?}");
    }
}

/// The codes only choose the candidates: a much wider adaptive walk must
/// hand over more of them, or it finds nothing more.
#[test]
#[cfg(feature = "persistence")]
fn a_wider_adaptive_search_of_rabitq_codes_finds_more() {
    use crate::scored_result::ScoredResult;
    use crate::{HnswIndex, SearchQuality, VectorIndex};
    use rand::{rngs::StdRng, RngExt, SeedableRng};

    const ROWS: usize = 6_000;
    let mut params = crate::HnswParams::auto(32);
    params.storage_mode = crate::StorageMode::RaBitQ;
    let index = HnswIndex::with_params(32, DistanceMetric::Euclidean, params).unwrap();
    let mut draw = StdRng::seed_from_u64(5);
    let mut row = || -> Vec<f32> { (0..32).map(|_| draw.random()).collect() };
    let rows: Vec<Vec<f32>> = (0..ROWS).map(|_| row()).collect();
    for (id, row) in (0..).zip(&rows) {
        index.insert(id, row);
    }

    let found = |min_ef: usize| -> usize {
        let quality = SearchQuality::Adaptive {
            min_ef,
            max_ef: 2 * min_ef,
        };
        let found_beside = |query: &Vec<f32>| {
            let best = index.search_with_quality(query, 10, SearchQuality::Perfect);
            let found = index.search_with_quality(query, 10, quality).unwrap();
            let is_found = |row: &&ScoredResult| found.iter().any(|other| other.id == row.id);
            best.unwrap().iter().filter(is_found).count()
        };
        rows.iter().step_by(200).map(found_beside).sum()
    };
    let (narrow, wide) = (found(32), found(1_024));
    assert!(narrow < 270 && wide >= 290, "{narrow} then {wide} of 300");
}

/// A page asked for without a bound is every row: no width is computed past
/// what a `usize` holds.
#[test]
fn a_page_without_a_bound_is_every_row() {
    let index = HnswIndex::new(4, DistanceMetric::Euclidean).expect("test: index");
    let rows = 1_500u16;
    for id in 0..rows {
        index.insert(u64::from(id), &[f32::from(id), 1.0, 0.0, 0.0]);
    }
    assert!(
        !index.scans_every_row(SearchQuality::Balanced),
        "premise: the graph is walked"
    );
    for quality in [
        SearchQuality::Fast,
        SearchQuality::Balanced,
        SearchQuality::AutoTune,
        SearchQuality::Accurate,
        SearchQuality::Perfect,
        SearchQuality::Custom(64),
        SearchQuality::Adaptive {
            min_ef: 32,
            max_ef: 64,
        },
    ] {
        let page = index
            .search_with_quality(&[0.0, 1.0, 0.0, 0.0], usize::MAX, quality)
            .expect("test: search");
        assert_eq!(page.len(), usize::from(rows), "{quality:?}");
    }
}
