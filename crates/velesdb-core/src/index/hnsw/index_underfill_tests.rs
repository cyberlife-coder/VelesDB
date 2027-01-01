//! A filtered walk that finds too few rows runs once more, twice as wide.

use super::*;
use crate::index::hnsw::index::BitmapSearch;
use crate::index::hnsw::native::admitted::{Cut, Sure};
use crate::scored_result::ScoredResult;
use crate::{HnswParams, StorageMode};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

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
        let walked = self.index.search_hnsw_only_filtered(
            &self.query,
            cut,
            Sure::of(UNDERFILL_K),
            ef,
            &self.bitmap,
        );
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

const CROWD_DIMENSION: usize = 16;

/// 10,000 rows, one in four of which is among those of a crowd of 300 as near to each
/// other as codes of a byte can tell.
fn crowded_rows() -> Vec<Vec<f32>> {
    let mut draw = StdRng::seed_from_u64(5);
    let mut row = |width: f32| -> Vec<f32> {
        (0..CROWD_DIMENSION)
            .map(|_| width * draw.random::<f32>())
            .collect()
    };
    let centres: Vec<Vec<f32>> = (0..9).map(|_| row(1.0)).collect();
    let place = |at: usize| {
        if !at.is_multiple_of(4) {
            return row(1.0);
        }
        let apart = row(0.01);
        let centre = &centres[at / 4 % centres.len()];
        centre.iter().zip(&apart).map(|(c, x)| c + x).collect()
    };
    (0..10_000).map(place).collect()
}

fn crowded_index(mode: StorageMode, rows: &[Vec<f32>]) -> HnswIndex {
    let mut params = HnswParams::auto(CROWD_DIMENSION);
    params.storage_mode = mode;
    let index = HnswIndex::with_params(CROWD_DIMENSION, DistanceMetric::Euclidean, params)
        .expect("test: index");
    for (id, row) in (0..).zip(rows) {
        index.insert(id, row);
    }
    index
}

/// One row in five passes the filter: a search 64 wide for 50 of them finds fewer, and
/// those an `sq8` index finds are the nearest all the same. Of the ten first when the
/// caller needs ten, of all when it needs all.
#[test]
fn a_filtered_sq8_search_short_of_rows_still_finds_the_nearest() {
    let rows = crowded_rows();
    let admitted: roaring::RoaringBitmap = (0..10_000).filter(|id| id % 5 == 0).collect();
    let (full, sq8) = (
        crowded_index(StorageMode::Full, &rows),
        crowded_index(StorageMode::SQ8, &rows),
    );
    let needs = [
        (10, Sure::of(10).or_asked_again_below(10)),
        (50, Sure::of(50)),
    ];
    for (needed, sure) in needs {
        let mut missed = 0;
        for query in rows.iter().step_by(4).take(100) {
            let found = |index: &HnswIndex| {
                let quality = SearchQuality::Custom(64);
                let found =
                    index.search_bitmap(query, 50, sure, quality, &admitted, BitmapSearch::Walk);
                let mut found = found.expect("test: search");
                found.truncate(needed);
                found
            };
            let (by_vectors, by_codes) = (found(&full), found(&sq8));
            assert!((10..50).contains(&by_vectors.len()) || needed == 10);
            let is_found = |row: &&ScoredResult| by_codes.iter().any(|found| found.id == row.id);
            missed += by_vectors.iter().filter(|row| !is_found(row)).count();
        }
        assert!(missed <= needed, "{missed} missed of {needed} x 100");
    }
}
