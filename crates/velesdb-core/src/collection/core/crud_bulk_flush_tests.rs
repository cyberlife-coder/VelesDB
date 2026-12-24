//! Flushes beside a bulk load: a flush drains the async index builder's
//! queues, and one that finds another draining them leaves them to it.

use super::crud_bulk_tests::{points, slots_and_nodes, unlinked_slots, v2_collection, HOLD_ALL};
use std::sync::atomic::{AtomicBool, Ordering};

/// Flushes on several threads while a bulk load goes on: none panics, and
/// every point the load returned for is linked in the graph. Two flushes
/// running at once would each take a prefix off the queues, the second one of
/// points nothing had linked.
#[test]
fn flushes_during_a_bulk_load_lose_no_point() {
    const BATCH: u64 = 50;
    const COUNT: u64 = 3_000;
    let dir = tempfile::tempdir().expect("test: temp dir");
    let coll = v2_collection(dir.path().join("v2"), HOLD_ALL);
    let loading = AtomicBool::new(true);

    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while loading.load(Ordering::Acquire) {
                    coll.flush().expect("test: flush beside the load");
                }
            });
        }
        let loaded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for start in (0..COUNT).step_by(usize::try_from(BATCH).expect("test: fits")) {
                coll.upsert_bulk(&points(start..start + BATCH))
                    .expect("test: upsert_bulk beside the flushes");
            }
        }));
        loading.store(false, Ordering::Release);
        loaded.expect("test: the load went through");
    });
    coll.flush().expect("test: the last flush");

    // Not by searches: a graph search is approximate, and may miss a point
    // the graph holds.
    let count = usize::try_from(COUNT).expect("test: fits");
    assert_eq!(slots_and_nodes(&coll), (count, count), "slots, nodes");
    assert_eq!(unlinked_slots(&coll), Vec::<usize>::new());
}
