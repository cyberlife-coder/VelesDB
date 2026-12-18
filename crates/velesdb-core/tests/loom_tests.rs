//! Loom concurrency tests for `VelesDB` concurrent structures.
//!
//! These tests use the Loom library to verify the absence of data races
//! and deadlocks by exploring all possible thread interleavings.
//!
//! # Running Loom Tests
//!
//! ```bash
//! LOOM_MAX_PREEMPTIONS=3 RUSTFLAGS="--cfg loom" cargo test -p velesdb-core --features loom,persistence --test loom_tests -- --test-threads=1
//! ```
//!
//! # EPIC-023: Loom Concurrency Testing
//!
//! ## Tested Components
//!
//! - `ConcurrentEdgeStore`: Thread-safe edge storage with sharding
//! - Lock ordering verification (deadlock prevention)
//! - Cross-shard operations
//!
//! ## References
//!
//! - [Loom crate](https://github.com/tokio-rs/loom)
//! - [Loom user guide](https://docs.rs/loom/latest/loom/)

#![cfg(all(loom, feature = "persistence"))]

use loom::sync::Arc;
use loom::thread;

// Note: For loom tests, we need simplified versions of our structures
// that use loom's sync primitives. This module tests the concurrency
// patterns rather than the actual implementation.

/// Simplified edge for loom testing
#[derive(Clone, Debug, PartialEq)]
struct TestEdge {
    id: u64,
    source: u64,
    target: u64,
    label: String,
}

impl TestEdge {
    fn new(id: u64, source: u64, target: u64, label: &str) -> Self {
        Self {
            id,
            source,
            target,
            label: label.to_string(),
        }
    }
}

/// Simplified concurrent store for loom testing
/// Uses loom's RwLock and HashMap to verify lock ordering patterns
mod loom_edge_store {
    use super::TestEdge;
    use loom::sync::{Arc, RwLock};
    use std::collections::HashMap;

    pub struct LoomEdgeStore {
        shards: Vec<RwLock<HashMap<u64, TestEdge>>>,
        edge_ids: RwLock<HashMap<u64, u64>>, // edge_id -> source_id
        num_shards: usize,
    }

    impl LoomEdgeStore {
        pub fn new(num_shards: usize) -> Self {
            let shards = (0..num_shards)
                .map(|_| RwLock::new(HashMap::new()))
                .collect();
            Self {
                shards,
                edge_ids: RwLock::new(HashMap::new()),
                num_shards,
            }
        }

        fn shard_index(&self, node_id: u64) -> usize {
            (node_id as usize) % self.num_shards
        }

        pub fn add_edge(&self, edge: TestEdge) -> Result<(), &'static str> {
            let edge_id = edge.id;
            let source_id = edge.source;

            // Lock ordering: edge_ids FIRST, then shards in ascending order
            let mut ids = self.edge_ids.write().unwrap();
            if ids.contains_key(&edge_id) {
                return Err("edge exists");
            }

            let source_shard = self.shard_index(edge.source);
            let target_shard = self.shard_index(edge.target);

            if source_shard == target_shard {
                let mut guard = self.shards[source_shard].write().unwrap();
                guard.insert(edge_id, edge);
            } else {
                // Acquire locks in ascending order to prevent deadlock
                let (first_idx, second_idx) = if source_shard < target_shard {
                    (source_shard, target_shard)
                } else {
                    (target_shard, source_shard)
                };

                let mut first = self.shards[first_idx].write().unwrap();
                let mut second = self.shards[second_idx].write().unwrap();

                // Store edge in source shard
                if source_shard < target_shard {
                    first.insert(edge_id, edge.clone());
                } else {
                    second.insert(edge_id, edge.clone());
                }
            }

            ids.insert(edge_id, source_id);
            Ok(())
        }

        pub fn contains_edge(&self, edge_id: u64) -> bool {
            self.edge_ids.read().unwrap().contains_key(&edge_id)
        }

        pub fn get_outgoing(&self, node_id: u64) -> Vec<TestEdge> {
            let shard = &self.shards[self.shard_index(node_id)];
            let guard = shard.read().unwrap();
            guard
                .values()
                .filter(|e| e.source == node_id)
                .cloned()
                .collect()
        }

        pub fn edge_count(&self) -> usize {
            self.edge_ids.read().unwrap().len()
        }
    }
}

use loom_edge_store::LoomEdgeStore;

// ============================================================================
// Test 2: Concurrent edge insertion (cross-shard, lock ordering)
// ============================================================================

#[test]
fn test_loom_concurrent_edge_insert_cross_shard() {
    loom::model(|| {
        let store = Arc::new(LoomEdgeStore::new(4));

        let s1 = Arc::clone(&store);
        let t1 = thread::spawn(move || {
            // Shard 0 -> Shard 1 (requires both locks)
            let _ = s1.add_edge(TestEdge::new(1, 0, 1, "edge_a"));
        });

        let s2 = Arc::clone(&store);
        let t2 = thread::spawn(move || {
            // Shard 1 -> Shard 0 (opposite direction - tests lock ordering)
            let _ = s2.add_edge(TestEdge::new(2, 1, 0, "edge_b"));
        });

        t1.join().unwrap();
        t2.join().unwrap();

        // Both edges should exist - no deadlock
        assert!(store.contains_edge(1));
        assert!(store.contains_edge(2));
        assert_eq!(store.edge_count(), 2);
    });
}

// ============================================================================
// Test 3: Concurrent read/write (reader-writer pattern)
// ============================================================================

#[test]
fn test_loom_concurrent_read_write() {
    loom::model(|| {
        let store = Arc::new(LoomEdgeStore::new(4));

        // Pre-populate with an edge
        store.add_edge(TestEdge::new(1, 0, 1, "initial")).unwrap();

        let s1 = Arc::clone(&store);
        let t1 = thread::spawn(move || {
            // Writer: add new edge
            let _ = s1.add_edge(TestEdge::new(2, 0, 2, "new_edge"));
        });

        let s2 = Arc::clone(&store);
        let t2 = thread::spawn(move || {
            // Reader: query outgoing edges
            let edges = s2.get_outgoing(0);
            // Reader must always observe the committed initial edge (id=1, 0->1),
            // regardless of interleaving with the concurrent writer (no torn read).
            assert!(edges
                .iter()
                .any(|e| e.id == 1 && e.source == 0 && e.target == 1));
        });

        t1.join().unwrap();
        t2.join().unwrap();

        // Final state should have both edges
        assert!(store.contains_edge(1));
        assert!(store.contains_edge(2));
    });
}

// ============================================================================
// Test 4: Duplicate edge insertion (race condition)
// ============================================================================

#[test]
fn test_loom_duplicate_edge_prevention() {
    loom::model(|| {
        let store = Arc::new(LoomEdgeStore::new(4));

        let s1 = Arc::clone(&store);
        let t1 = thread::spawn(move || s1.add_edge(TestEdge::new(1, 0, 1, "edge")));

        let s2 = Arc::clone(&store);
        let t2 = thread::spawn(move || s2.add_edge(TestEdge::new(1, 0, 1, "edge")));

        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();

        // Exactly one should succeed, one should fail
        assert!((r1.is_ok() && r2.is_err()) || (r1.is_err() && r2.is_ok()));
        assert_eq!(store.edge_count(), 1);
    });
}

// ============================================================================
// Test 5: Multiple threads inserting to different shards (no contention)
// ============================================================================

#[test]
fn test_loom_parallel_insert_no_contention() {
    loom::model(|| {
        let store = Arc::new(LoomEdgeStore::new(4));

        let s1 = Arc::clone(&store);
        let t1 = thread::spawn(move || {
            // Shard 0
            let _ = s1.add_edge(TestEdge::new(1, 0, 0, "self_loop_0"));
        });

        let s2 = Arc::clone(&store);
        let t2 = thread::spawn(move || {
            // Shard 1
            let _ = s2.add_edge(TestEdge::new(2, 1, 1, "self_loop_1"));
        });

        let s3 = Arc::clone(&store);
        let t3 = thread::spawn(move || {
            // Shard 2
            let _ = s3.add_edge(TestEdge::new(3, 2, 2, "self_loop_2"));
        });

        t1.join().unwrap();
        t2.join().unwrap();
        t3.join().unwrap();

        // All edges should exist, each placed in its own shard (no loss/mis-shard).
        assert_eq!(store.edge_count(), 3);
        assert!(store.contains_edge(1) && store.contains_edge(2) && store.contains_edge(3));
        assert_eq!(store.get_outgoing(0).len(), 1);
        assert_eq!(store.get_outgoing(1).len(), 1);
        assert_eq!(store.get_outgoing(2).len(), 1);
    });
}

// ============================================================================
// Test 6: add_edge / delete phantom-edge race closure (#1442 re-fix)
// ============================================================================
//
// Models the fix in `collection/core/graph_api.rs`: `add_edge` holds the
// payload-store READ guard from the endpoint-existence check through the
// edge-store write (the WAL mutex is acquired WHILE that read guard is
// still held). `delete()` holds the payload-store WRITE guard from the
// edge cascade through the node's removal, so it cannot interleave between
// the check and the write, and no edge is added to a node it removes.
//
// The real path is loom-incompatible (the WAL append fsyncs to disk, and
// loom cannot model syscalls) — same limitation already documented for the
// rest of this file, hence a simplified model of just the lock
// interleaving, which is exactly what the fix changes.
mod loom_payload_guard {
    use loom::sync::{Mutex, RwLock};
    use std::collections::HashSet;

    /// Simplified graph: `payload` mirrors `payload_storage`, `wal` mirrors
    /// `edge_wal_lock`, `edges` mirrors the edge store.
    pub struct FixedGraph {
        payload: RwLock<HashSet<u64>>,
        wal: Mutex<()>,
        edges: RwLock<HashSet<(u64, u64)>>,
    }

    impl FixedGraph {
        pub fn new() -> Self {
            Self {
                payload: RwLock::new(HashSet::new()),
                wal: Mutex::new(()),
                edges: RwLock::new(HashSet::new()),
            }
        }

        pub fn seed(&self, node: u64) {
            self.payload.write().unwrap().insert(node);
        }

        /// Mirrors the fixed `add_edge`: the payload read guard spans the
        /// WAL-mutex acquisition and the edge-store write.
        pub fn add_edge(&self, source: u64, target: u64) -> bool {
            let payload = self.payload.read().unwrap();
            if !payload.contains(&source) || !payload.contains(&target) {
                return false;
            }
            let _wal = self.wal.lock().unwrap();
            self.edges.write().unwrap().insert((source, target));
            true
        }

        /// Mirrors `delete()`: under the payload write guard, the edge
        /// cascade takes the WAL mutex and removes the node's edges, and
        /// then the node is removed (`crud_read_delete.rs`'s
        /// `remove_rows_with_edges`, called under the delete's storage
        /// write guards, applies the node's removal before its edges'; the
        /// order inside the guard is not observable).
        pub fn delete(&self, node: u64) {
            let mut payload = self.payload.write().unwrap();
            {
                let _wal = self.wal.lock().unwrap();
                self.edges
                    .write()
                    .unwrap()
                    .retain(|(s, t)| *s != node && *t != node);
            }
            payload.remove(&node);
        }

        pub fn has_phantom_edge(&self, node: u64) -> bool {
            let payload_gone = !self.payload.read().unwrap().contains(&node);
            let edge_remains = self
                .edges
                .read()
                .unwrap()
                .iter()
                .any(|(s, t)| *s == node || *t == node);
            payload_gone && edge_remains
        }
    }
}

use loom_payload_guard::FixedGraph;

#[test]
fn loom_payload_guard_excludes_delete_during_edge_write() {
    loom::model(|| {
        let graph = Arc::new(FixedGraph::new());
        graph.seed(1);
        graph.seed(2);

        let g1 = Arc::clone(&graph);
        let t1 = thread::spawn(move || {
            g1.add_edge(1, 2);
        });

        let g2 = Arc::clone(&graph);
        let t2 = thread::spawn(move || {
            g2.delete(1);
        });

        t1.join().unwrap();
        t2.join().unwrap();

        // Whichever order the two threads actually ran in, the fixed lock
        // nesting must never leave an edge whose endpoint payload is gone.
        assert!(
            !graph.has_phantom_edge(1),
            "fixed lock order must never leave a phantom edge"
        );
    });
}

// =========================================================================
// The CSR rebuild protocol: rebuilds counted as they start, before they
// clear the dirty flag, and as they end, after a failed one set it again.
// A reader that finds as many ended as started, then a clear flag, then
// none started since, reads a snapshot that holds every write it saw
// complete.
// =========================================================================
//
// Models `collection/graph/edge_concurrent`'s `Rebuilding` (snapshot.rs),
// `ensure_csr_fresh` and `csr_is_authoritative` (query.rs) with the same
// atomics and orderings: `edges` stands for the shards, `snapshot` for the
// CSR snapshot (the count of edges it was built from).
mod loom_csr_rebuild {
    use loom::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    pub struct Csr {
        pub edges: AtomicUsize,
        pub snapshot: AtomicUsize,
        dirty: AtomicBool,
        started: AtomicU64,
        ended: AtomicU64,
    }

    /// `Rebuilding`: counted as started at `enter` and as ended at drop; a
    /// rebuild that cleared a set flag and installed nothing sets it again
    /// before it counts itself ended.
    struct Rebuilding<'a> {
        csr: &'a Csr,
        owes_a_csr: bool,
    }

    impl<'a> Rebuilding<'a> {
        fn enter(csr: &'a Csr) -> Self {
            csr.started.fetch_add(1, Ordering::AcqRel);
            Self {
                csr,
                owes_a_csr: false,
            }
        }
    }

    impl Drop for Rebuilding<'_> {
        fn drop(&mut self) {
            if self.owes_a_csr {
                self.csr.dirty.store(true, Ordering::Release);
            }
            self.csr.ended.fetch_add(1, Ordering::AcqRel);
        }
    }

    impl Csr {
        pub fn new() -> Self {
            Self {
                edges: AtomicUsize::new(0),
                snapshot: AtomicUsize::new(0),
                dirty: AtomicBool::new(false),
                started: AtomicU64::new(0),
                ended: AtomicU64::new(0),
            }
        }

        /// An edge write: the shard first, then the dirty flag.
        pub fn add_edge(&self) {
            self.edges.fetch_add(1, Ordering::AcqRel);
            self.dirty.store(true, Ordering::Release);
        }

        /// `ensure_csr_fresh`; `install` false models a rebuild that fails.
        pub fn ensure_fresh(&self, install: bool) {
            if !self.dirty.load(Ordering::Acquire) {
                return;
            }
            let mut rebuilding = Rebuilding::enter(self);
            rebuilding.owes_a_csr = self.dirty.swap(false, Ordering::AcqRel);
            if rebuilding.owes_a_csr && install {
                let read = self.edges.load(Ordering::Acquire);
                self.snapshot.store(read, Ordering::Release);
                rebuilding.owes_a_csr = false;
            }
        }

        /// `csr_is_authoritative`: ended, then started, then the flag, then
        /// started again.
        pub fn is_authoritative(&self) -> bool {
            let ended = self.ended.load(Ordering::Acquire);
            let started = self.started.load(Ordering::Acquire);
            started == ended
                && !self.dirty.load(Ordering::Acquire)
                && self.started.load(Ordering::Acquire) == started
        }
    }
}

/// A reader that finds the CSR snapshot authoritative reads one that holds
/// every edge write it saw complete, whatever a rebuild — one that
/// installs, one that fails — does meanwhile.
#[test]
fn loom_csr_authoritative_snapshot_holds_every_completed_write() {
    for install in [true, false] {
        loom::model(move || {
            let csr = Arc::new(loom_csr_rebuild::Csr::new());
            let written = Arc::new(loom::sync::atomic::AtomicBool::new(false));

            let (c, w) = (Arc::clone(&csr), Arc::clone(&written));
            let writer = thread::spawn(move || {
                c.add_edge();
                w.store(true, loom::sync::atomic::Ordering::Release);
            });
            let c = Arc::clone(&csr);
            let rebuilder = thread::spawn(move || c.ensure_fresh(install));

            let saw_written = written.load(loom::sync::atomic::Ordering::Acquire);
            if csr.is_authoritative() {
                let held = csr.snapshot.load(loom::sync::atomic::Ordering::Acquire);
                assert!(
                    !saw_written || held >= 1,
                    "an authoritative snapshot lacks a write that completed"
                );
            }
            writer.join().unwrap();
            rebuilder.join().unwrap();
        });
    }
}

// =========================================================================
// `NameLocks`: one holder per collection name, and a waiter woken when it
// is released.
// =========================================================================
//
// Models `database/name_locks.rs` with loom's mutex and condvar: `lock`
// waits on the condvar while the name is held, the guard's drop removes the
// name and notifies every waiter.
mod loom_name_locks {
    use loom::sync::{Condvar, Mutex};
    use std::collections::HashSet;

    pub struct NameLocks {
        held: Mutex<HashSet<&'static str>>,
        released: Condvar,
    }

    impl NameLocks {
        pub fn new() -> Self {
            Self {
                held: Mutex::new(HashSet::new()),
                released: Condvar::new(),
            }
        }

        /// `NameLocks::lock`, then `section`, then the guard's drop.
        pub fn with(&self, name: &'static str, section: impl FnOnce()) {
            let mut held = self.held.lock().unwrap();
            while held.contains(name) {
                held = self.released.wait(held).unwrap();
            }
            held.insert(name);
            drop(held);

            section();

            self.held.lock().unwrap().remove(name);
            self.released.notify_all();
        }
    }
}

/// Two threads locking one name never hold it together, and neither waits
/// forever: loom reports a deadlock if a waiter is never woken.
#[test]
fn loom_name_locks_exclude_and_wake() {
    use loom::sync::atomic::{AtomicUsize, Ordering};
    loom::model(|| {
        let locks = Arc::new(loom_name_locks::NameLocks::new());
        let inside = Arc::new(AtomicUsize::new(0));
        let section = |inside: &AtomicUsize| {
            assert_eq!(
                inside.fetch_add(1, Ordering::AcqRel),
                0,
                "two threads hold one name"
            );
            inside.fetch_sub(1, Ordering::AcqRel);
        };
        let (l, i) = (Arc::clone(&locks), Arc::clone(&inside));
        let other = thread::spawn(move || l.with("docs", || section(&i)));
        locks.with("docs", || section(&inside));
        other.join().unwrap();
    });
}

/// A name held does not hold up another name: each thread waits for the
/// other inside its own name's section, which deadlocks if one name's lock
/// waited for the other's.
#[test]
fn loom_name_locks_two_names_do_not_wait_for_each_other() {
    use loom::sync::atomic::{AtomicBool, Ordering};
    loom::model(|| {
        let locks = Arc::new(loom_name_locks::NameLocks::new());
        let a_in = Arc::new(AtomicBool::new(false));
        let (l, a) = (Arc::clone(&locks), Arc::clone(&a_in));
        let other = thread::spawn(move || {
            l.with("a", || a.store(true, Ordering::Release));
        });
        locks.with("b", || {
            while !a_in.load(Ordering::Acquire) {
                thread::yield_now();
            }
        });
        other.join().unwrap();
    });
}
