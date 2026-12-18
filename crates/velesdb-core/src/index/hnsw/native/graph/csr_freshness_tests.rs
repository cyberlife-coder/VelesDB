//! Base-layer CSR snapshot: rebuild cost and freshness, end to end through
//! `NativeHnsw` (#2075 follow-up).
//!
//! Two properties are pinned here, both by counting rather than timing:
//!
//! - **Amortized rebuilds.** A write never rebuilds the snapshot, so a run of
//!   sequential inserts performs none; with a search after every insert, the
//!   total rebuild work stays within a constant factor of the adjacency
//!   writes that caused it.
//! - **No stale read.** Whatever the interleaving, a neighbour list served
//!   from the snapshot equals the live, locked list once the writers are
//!   quiescent, and a search returns the same answer with or without it.

use super::super::distance::CpuDistance;
use super::super::layer::NodeId;
use super::NativeHnsw;
use crate::distance::DistanceMetric;
use std::sync::Arc;
use std::thread;

const DIM: usize = 16;
const M: usize = 8;
const EF_CONSTRUCTION: usize = 64;

fn vector(seed: u64) -> Vec<f32> {
    let mut s = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    (0..DIM)
        .map(|_| {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((s >> 33) as f32 / (1u64 << 31) as f32) - 0.5
        })
        .collect()
}

fn graph() -> NativeHnsw<CpuDistance> {
    NativeHnsw::new(
        CpuDistance::new(DistanceMetric::Euclidean),
        M,
        EF_CONSTRUCTION,
        0,
    )
}

/// Nodes whose neighbour list, as a search would read it now, differs from
/// the live locked list.
fn stale_nodes(hnsw: &NativeHnsw<CpuDistance>) -> Vec<NodeId> {
    let layers = hnsw.layers.read();
    let base = &layers[0];
    let snapshot = base.csr_snapshot();
    let stale = (0..hnsw.len())
        .filter(|&node| {
            let served: Vec<NodeId> = base
                .with_neighbors_resolved(node, snapshot.as_deref(), |n| n.iter().collect())
                .unwrap_or_default();
            served != base.get_neighbors(node)
        })
        .collect();
    drop(layers);
    stale
}

#[test]
fn sequential_inserts_never_rebuild_the_snapshot() {
    let hnsw = graph();
    for i in 0..1_500 {
        hnsw.insert(&vector(i)).expect("insert");
    }
    let stats = hnsw.layers.read()[0].csr_stats();
    assert!(stats.writes > 0, "the inserts recorded no adjacency write");
    assert_eq!(
        stats.builds, 0,
        "an insert rebuilt the base-layer CSR: {stats:?}"
    );
}

#[test]
fn interleaved_insert_and_search_rebuild_work_is_amortized() {
    let hnsw = graph();
    for i in 0..3_000 {
        hnsw.insert(&vector(i)).expect("insert");
        let _ = hnsw.search(&vector(i + 1_000_000), 5, 32);
    }
    let stats = hnsw.layers.read()[0].csr_stats();
    // The phenomenon first: readers did rebuild and read a snapshot.
    assert!(
        stats.builds > 0,
        "no search ever built a snapshot: {stats:?}"
    );
    // Each rebuild copies at most `(1 + max degree)` slots per node, and is
    // preceded by at least `nodes / divisor` newly dirtied nodes, each one a
    // recorded write: total work is linear in the writes.
    let per_write = (1 + hnsw.max_connections_0 as u64)
        * (super::super::csr_adjacency::CSR_REBUILD_DIRTY_DIVISOR + 1);
    assert!(
        stats.work <= per_write * stats.writes + stats.builds,
        "rebuild work is not amortized over the writes: {stats:?}, bound {per_write} per write"
    );
    assert!(stale_nodes(&hnsw).is_empty());
}

#[test]
fn snapshot_reads_equal_live_reads_under_interleaving() {
    let hnsw = graph();
    for i in 0..1_200 {
        hnsw.insert(&vector(i)).expect("insert");
        if i % 7 == 0 {
            let _ = hnsw.search(&vector(i + 7_000_000), 5, 32);
        }
        if i % 97 == 0 {
            assert_eq!(stale_nodes(&hnsw), Vec::<NodeId>::new(), "after {i}");
        }
    }
    let with_snapshot: Vec<_> = (0..20)
        .map(|q| hnsw.search(&vector(q + 9_000_000), 10, 64))
        .collect();
    hnsw.layers.write()[0].drop_csr_snapshot();
    let live: Vec<_> = (0..20)
        .map(|q| hnsw.search(&vector(q + 9_000_000), 10, 64))
        .collect();
    assert_eq!(with_snapshot, live);
}

#[test]
fn reordering_keeps_the_snapshot_fresh() {
    let hnsw = graph();
    for i in 0..1_200 {
        hnsw.insert(&vector(i)).expect("insert");
    }
    let _ = hnsw.search(&vector(5_000_000), 5, 32);
    let _ = hnsw.reorder_for_locality().expect("reorder");
    assert_eq!(stale_nodes(&hnsw), Vec::<NodeId>::new());
}

#[test]
fn concurrent_inserts_and_searches_never_leave_a_stale_snapshot() {
    let hnsw = Arc::new(graph());
    for i in 0..200 {
        hnsw.insert(&vector(i)).expect("insert");
    }
    let mut handles = Vec::new();
    for writer in 0..2_u64 {
        let hnsw = Arc::clone(&hnsw);
        handles.push(thread::spawn(move || {
            for i in 0..600 {
                hnsw.insert(&vector(10_000 + writer * 1_000 + i))
                    .expect("insert");
            }
        }));
    }
    for reader in 0..2_u64 {
        let hnsw = Arc::clone(&hnsw);
        handles.push(thread::spawn(move || {
            for q in 0..1_500 {
                let _ = hnsw.search(&vector(20_000_000 + reader * 10_000 + q), 5, 32);
            }
        }));
    }
    for handle in handles {
        handle.join().expect("no thread panicked");
    }
    assert!(hnsw.layers.read()[0].csr_stats().builds > 0);
    assert_eq!(stale_nodes(&hnsw), Vec::<NodeId>::new());
}
