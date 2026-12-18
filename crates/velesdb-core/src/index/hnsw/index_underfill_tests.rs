//! The bitmap under-fill retry: it must widen `ef`, not just
//! `candidates_k`, because the graph's result heap is bounded by `ef`.

use super::*;

/// The under-fill fixture: 1,500 cosine rows and a bitmap admitting only a
/// mid-far band of the query's ranking (places 300..380), mostly outside the
/// base-ef candidate set and reachable when the traversal digs deeper.
struct UnderfillBand {
    index: HnswIndex,
    query: Vec<f32>,
    bitmap: roaring::RoaringBitmap,
}

const UNDERFILL_K: usize = 20;

fn underfill_band() -> UnderfillBand {
    const DIM: usize = 64;
    const N: u64 = 1_500;
    let index = HnswIndex::new(DIM, DistanceMetric::Cosine).unwrap();
    for id in 0..N {
        index.insert(id, &resume_test_vector(DIM, id + 1));
    }
    let query = resume_test_vector(DIM, 987_654_321);
    let mut ranked: Vec<(u64, f32)> = (0..N)
        .map(|id| {
            let v = resume_test_vector(DIM, id + 1);
            (id, query.iter().zip(&v).map(|(a, b)| a * b).sum())
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut bitmap = roaring::RoaringBitmap::new();
    for &(id, _) in &ranked[300..380] {
        bitmap.insert(u32::try_from(id).unwrap());
    }
    UnderfillBand {
        index,
        query,
        bitmap,
    }
}

impl UnderfillBand {
    /// The ids a Balanced bitmap search's base-ef walk returns, its
    /// `candidates_k` multiplied by `widen_k` (1: the base pass itself).
    fn base_pass(&self, widen_k: usize) -> Vec<u64> {
        let ef = SearchQuality::Balanced.ef_search_for_scale(UNDERFILL_K, self.index.len());
        let candidates_k = UNDERFILL_K.saturating_mul(4).max(ef) * widen_k;
        self.index
            .search_hnsw_only_filtered(&self.query, candidates_k, ef, &self.bitmap)
            .rows
            .iter()
            .map(|r| r.id)
            .collect()
    }
}

/// Mechanism pin: the graph's result heap is bounded by `ef`, so doubling
/// `candidates_k` at the same `ef` re-runs the identical traversal and
/// returns the identical survivors; and the band under-fills the base pass,
/// so the retry under test runs.
#[test]
fn a_same_ef_retry_returns_the_same_survivors() {
    let band = underfill_band();
    let base = band.base_pass(1);
    assert_eq!(
        base,
        band.base_pass(2),
        "same-ef retry must be a no-op: candidates_k is not the exploration knob"
    );
    assert!(
        base.len() < UNDERFILL_K,
        "test setup: base pass must under-fill (got {} >= K={UNDERFILL_K})",
        base.len()
    );
}

/// Fix pin: the bitmap under-fill retry widens `ef`, not just
/// `candidates_k`, so the full path (base pass and widened retry) surfaces
/// strictly more allowed matches than the base pass alone.
#[test]
fn the_underfill_retry_widens_ef_and_finds_more_matches() {
    let band = underfill_band();
    let base = band.base_pass(1);
    let full = band
        .index
        .search_with_quality_and_bitmap(
            &band.query,
            UNDERFILL_K,
            SearchQuality::Balanced,
            &band.bitmap,
        )
        .unwrap();
    assert!(
        full.len() > base.len(),
        "widened-ef retry must find more allowed matches (base {}, full {})",
        base.len(),
        full.len()
    );
}
