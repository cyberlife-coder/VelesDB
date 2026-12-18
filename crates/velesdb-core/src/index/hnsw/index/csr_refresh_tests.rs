//! The base-layer CSR snapshot as `HnswIndex` exercises it: a default index
//! (base layer presized by `HnswParams::auto`) refreshes its snapshot at the
//! end of every batch, at each public search entry, and on load.

use super::HnswIndex;
use crate::distance::DistanceMetric;
use crate::index::hnsw::native::CSR_REBUILD_DIRTY_DIVISOR;
use crate::index::{SearchQuality, VectorIndex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

const DIM: usize = 16;

fn vector(seed: u64) -> Vec<f32> {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..DIM)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            f32::from(u16::try_from(s >> 48).expect("16 bits")) / 65_536.0 - 0.5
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
    let divisor = usize::try_from(CSR_REBUILD_DIRTY_DIVISOR).expect("a small divisor");
    assert!(live > 0, "{context}: no live node");
    assert!(
        served * divisor >= live * (divisor - 1),
        "{context}: only {served} of {live} live nodes served from the snapshot"
    );
}

/// An index of `nodes` single inserts and no search: no snapshot yet.
fn unrefreshed_index(nodes: u64) -> HnswIndex {
    let index = HnswIndex::new(DIM, DistanceMetric::Euclidean).expect("index");
    for id in 0..nodes {
        index.insert(id, &vector(id));
    }
    assert_eq!(probe(&index).0, 0, "a single insert rebuilt the snapshot");
    index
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

/// Inserts ids `range` as one parallel batch.
fn insert_batch(index: &HnswIndex, range: std::ops::Range<u64>) {
    let vectors: Vec<(u64, Vec<f32>)> = range.map(|id| (id, vector(id))).collect();
    let inserted = index.insert_batch_parallel(vectors.iter().map(|(id, v)| (*id, v.as_slice())));
    assert_eq!(inserted, vectors.len());
}

#[test]
fn read_only_searches_after_a_contended_ingest_serve_from_the_snapshot() {
    let index = Arc::new(HnswIndex::new(DIM, DistanceMetric::Euclidean).expect("index"));
    let done = Arc::new(AtomicBool::new(false));
    // A searcher refreshing the snapshot while the batches hold list locks:
    // some of its builds are abandoned on a contended list.
    let searcher = {
        let (index, done) = (Arc::clone(&index), Arc::clone(&done));
        thread::spawn(move || {
            let mut q = 0_u64;
            while !done.load(Ordering::Acquire) {
                let _ = VectorIndex::search(&*index, &vector(500_000 + q % 64), 5);
                q += 1;
            }
        })
    };
    for batch in 0..10_u64 {
        insert_batch(&index, batch * 1_000..(batch + 1) * 1_000);
    }
    done.store(true, Ordering::Release);
    searcher.join().expect("the searcher did not panic");

    for q in 0..200 {
        let _ = VectorIndex::search(&*index, &vector(700_000 + q), 5);
    }
    assert_mostly_served(&index, "after the ingest");
}

/// A named search entry point, called for its side effect.
type EntryPoint = (&'static str, fn(&HnswIndex, &[f32]));

#[test]
fn every_index_search_entry_refreshes_the_snapshot() {
    let query = vector(99_999);
    let entries: [EntryPoint; 2] = [
        ("VectorIndex::search", |index, q| {
            let _ = VectorIndex::search(index, q, 5);
        }),
        ("search_with_quality(AutoTune)", |index, q| {
            let _ = index.search_with_quality(q, 5, SearchQuality::AutoTune);
        }),
    ];
    for (name, search) in entries {
        let index = unrefreshed_index(400);
        search(&index, &query);
        assert_mostly_served(&index, name);
    }
}

#[test]
fn a_loaded_index_serves_from_its_snapshot_before_any_search() {
    let dir = tempfile::tempdir().expect("temp dir");
    let index = unrefreshed_index(400);
    index.save(dir.path()).expect("save");
    drop(index);

    let loaded = HnswIndex::load(dir.path(), DIM, DistanceMetric::Euclidean).expect("load");
    let (builds, served, live) = probe(&loaded);
    assert_eq!(builds, 1, "graph load did not build the snapshot");
    assert_eq!(served, live);
}
