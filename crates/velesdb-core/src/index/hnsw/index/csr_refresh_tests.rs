//! The base-layer CSR snapshot as `HnswIndex` exercises it: a default index
//! (base layer presized by `HnswParams::auto`) refreshes its snapshot at the
//! end of every batch, at each public search entry, and on load.

use super::HnswIndex;
use crate::distance::DistanceMetric;
use crate::index::hnsw::native::{CsrProbe, CSR_REBUILD_DIRTY_DIVISOR};
use crate::index::hnsw::params::HnswParams;
use crate::index::{SearchQuality, VectorIndex};
use crate::StorageMode;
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

/// The index's base-layer CSR state.
fn probe(index: &HnswIndex) -> CsrProbe {
    index.inner.read().base_csr_probe()
}

/// Right after a refresh, at most `1 / divisor` of the populated nodes go to
/// the lock path.
fn assert_mostly_served(index: &HnswIndex, context: &str) {
    let CsrProbe {
        served, populated, ..
    } = probe(index);
    let divisor = usize::try_from(CSR_REBUILD_DIRTY_DIVISOR).expect("a small divisor");
    assert!(populated > 0, "{context}: no populated node");
    assert!(
        served * divisor >= populated * (divisor - 1),
        "{context}: only {served} of {populated} nodes served from the snapshot"
    );
}

/// Inserts ids `range` one by one, with no search.
fn insert_each(index: &HnswIndex, range: std::ops::Range<u64>) {
    for id in range {
        index.insert(id, &vector(id));
    }
}

/// Inserts ids `range` as one parallel batch.
fn insert_batch(index: &HnswIndex, range: std::ops::Range<u64>) {
    let vectors: Vec<(u64, Vec<f32>)> = range.map(|id| (id, vector(id))).collect();
    let inserted = index.insert_batch_parallel(vectors.iter().map(|(id, v)| (*id, v.as_slice())));
    assert_eq!(inserted, vectors.len());
}

/// An index of `nodes` single inserts and no search: no snapshot yet.
fn unrefreshed_index(nodes: u64) -> HnswIndex {
    let index = HnswIndex::new(DIM, DistanceMetric::Euclidean).expect("index");
    insert_each(&index, 0..nodes);
    assert_eq!(
        probe(&index).stats.builds,
        0,
        "a single insert rebuilt the snapshot"
    );
    index
}

#[test]
fn every_batch_into_a_default_index_refreshes_the_snapshot() {
    let index = HnswIndex::new(DIM, DistanceMetric::Euclidean).expect("index");
    for batch in 0..10_u64 {
        insert_batch(&index, batch * 1_000..(batch + 1) * 1_000);
        assert_mostly_served(&index, &format!("after batch {batch}"));
    }
}

/// A search by codes walks the same snapshot: it is there after a batch, and a search
/// refreshes it after single inserts.
#[test]
fn a_quantized_index_refreshes_the_snapshot() {
    for mode in [StorageMode::SQ8, StorageMode::RaBitQ] {
        let params = HnswParams {
            storage_mode: mode,
            ..HnswParams::auto(DIM)
        };
        let index = HnswIndex::with_params(DIM, DistanceMetric::Euclidean, params).expect("index");
        insert_batch(&index, 0..2_000);
        assert_mostly_served(&index, &format!("{mode:?} after a batch"));
        insert_each(&index, 2_000..3_000);
        let _ = VectorIndex::search(&index, &vector(99_999), 5);
        assert_mostly_served(&index, &format!("{mode:?} after a search"));
    }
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
fn a_loaded_index_follows_its_real_nodes_not_its_presized_capacity() {
    let dir = tempfile::tempdir().expect("temp dir");
    // A default index presizes its base layer far past these nodes, and
    // its file holds every presized slot.
    let real = 3_000;
    let index = unrefreshed_index(real);
    index.save(dir.path()).expect("save");
    drop(index);

    let loaded = HnswIndex::load(dir.path(), DIM, DistanceMetric::Euclidean).expect("load");
    let at_load = probe(&loaded);
    assert_eq!(
        at_load.stats.builds, 1,
        "graph load did not build the snapshot"
    );
    assert_eq!(at_load.populated, usize::try_from(real).expect("small"));
    assert_eq!(at_load.live, at_load.populated, "live counted empty slots");
    assert_eq!(at_load.served, at_load.populated);
    // The load restarts the CSR state over its lists before it builds: the
    // stamps its own writes allocated go with the epochs they belonged to.
    assert_eq!(at_load.stamp_chunks, 0, "the load kept its own stamps");
    let copied = u64::try_from(at_load.live + at_load.edges + 1).expect("small");
    assert!(
        at_load.stats.work <= copied,
        "the load build copied empty slots"
    );

    // A threshold over the capacity would never rebuild for these.
    insert_each(&loaded, real..real + real / 3);
    let _ = VectorIndex::search(&loaded, &vector(800_000), 5);
    assert_mostly_served(&loaded, "after inserts into the loaded index");
    let after = probe(&loaded);
    assert!(
        after.stamp_chunks <= after.live.div_ceil(1_024),
        "stamps were allocated past the real nodes"
    );
}
