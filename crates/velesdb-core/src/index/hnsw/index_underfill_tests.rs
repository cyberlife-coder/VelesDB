//! A filtered walk that finds too few rows runs once more, twice as wide.

use super::*;
use crate::index::hnsw::native::admitted::Cut;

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
    /// The ids the first walk of a Balanced search among the band returns.
    fn base_pass(&self) -> Vec<u64> {
        let ef = SearchQuality::Balanced.ef_search_for_scale(UNDERFILL_K, self.index.len());
        let cut = Cut::At(UNDERFILL_K);
        let walked = self
            .index
            .search_hnsw_only_filtered(&self.query, cut, ef, &self.bitmap);
        walked.rows.iter().map(|row| row.id).collect()
    }
}

/// The first walk leaves the page short, and the search finds more rows than it.
#[test]
fn the_underfill_retry_widens_ef_and_finds_more_matches() {
    let band = underfill_band();
    let base = band.base_pass();
    assert!(base.len() < UNDERFILL_K, "PREMISE: {} rows", base.len());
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
