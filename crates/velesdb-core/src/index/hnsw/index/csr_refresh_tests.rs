//! The base-layer CSR snapshot as `HnswIndex` exercises it: a default index
//! (base layer presized by `HnswParams::auto`) refreshes its snapshot at the
//! end of every batch.

use super::HnswIndex;
use crate::distance::DistanceMetric;
use crate::index::hnsw::native::CSR_REBUILD_DIRTY_DIVISOR;

const DIM: usize = 16;

fn vector(seed: u64) -> Vec<f32> {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..DIM)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 40) as f32 / (1u64 << 24) as f32 - 0.5
        })
        .collect()
}

/// `(builds, served, live)` of the index's base-layer snapshot.
fn probe(index: &HnswIndex) -> (u64, usize, usize) {
    let (stats, (served, live)) = index
        .inner
        .read()
        .base_csr_probe()
        .expect("a default index uses the standard backend");
    (stats.builds, served, live)
}

/// Right after a refresh, at most `1 / divisor` of the live nodes go to the
/// lock path.
fn assert_mostly_served(index: &HnswIndex, context: &str) {
    let (_, served, live) = probe(index);
    let divisor = CSR_REBUILD_DIRTY_DIVISOR as usize;
    assert!(live > 0, "{context}: no live node");
    assert!(
        served * divisor >= live * (divisor - 1),
        "{context}: only {served} of {live} live nodes served from the snapshot"
    );
}

#[test]
fn every_batch_into_a_default_index_refreshes_the_snapshot() {
    let index = HnswIndex::new(DIM, DistanceMetric::Euclidean).expect("index");
    for batch in 0..10_u64 {
        let vectors: Vec<(u64, Vec<f32>)> = (batch * 1_000..(batch + 1) * 1_000)
            .map(|id| (id, vector(id)))
            .collect();
        let inserted =
            index.insert_batch_parallel(vectors.iter().map(|(id, v)| (*id, v.as_slice())));
        assert_eq!(inserted, 1_000);
        assert_mostly_served(&index, &format!("after batch {batch}"));
    }
}
