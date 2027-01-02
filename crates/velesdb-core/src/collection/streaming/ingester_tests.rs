// Reason: clippy 1.90 similar_names flags idiomatic test bindings (dir/dim, ids/idx).
#![allow(clippy::similar_names)]
//! Extended tests for [`StreamIngester`] backpressure, shutdown drain,
//! and configuration defaults.

use super::ingester::{BackpressureError, StreamIngester, StreamingConfig};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;
use tempfile::TempDir;

/// A stream can be used after a panic that a caller caught, as in 8.2.0.
#[test]
fn a_stream_is_unwind_safe() {
    fn unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    unwind_safe::<StreamIngester>();
}

/// Helper: create a test collection in a temp directory.
fn test_collection(dim: usize) -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("test_ingester_coll");
    let coll = Collection::create(path, dim, DistanceMetric::Cosine).expect("create collection");
    (dir, coll)
}

/// Helper: create a point with the given id and dimension.
fn make_point(id: u64, dim: usize) -> Point {
    Point {
        id,
        vector: vec![0.1_f32; dim],
        payload: None,
        sparse_vectors: None,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Config defaults
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn streaming_config_defaults() {
    let cfg = StreamingConfig::default();
    assert_eq!(cfg.buffer_size, 10_000);
    assert_eq!(cfg.batch_size, 128);
    assert_eq!(cfg.flush_interval_ms, 50);
}

// ─────────────────────────────────────────────────────────────────────────────
// try_send with backpressure
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn ingester_try_send_buffer_full_error_display() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 1,
        batch_size: 1000,
        flush_interval_ms: 60_000,
    };
    let ingester = StreamIngester::new(coll, config);

    // Fill the single-slot channel
    assert!(ingester.try_send(make_point(1, 4)).is_ok());

    let err = ingester.try_send(make_point(2, 4)).unwrap_err();
    assert!(
        matches!(err, BackpressureError::BufferFull),
        "expected BufferFull, got: {err}"
    );
    // Verify Display impl
    let msg = format!("{err}");
    assert!(
        msg.contains("full"),
        "error message should mention 'full': {msg}"
    );

    ingester.shutdown().await;
}

#[tokio::test]
async fn ingester_config_accessor() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 42,
        batch_size: 7,
        flush_interval_ms: 99,
    };
    // values intentionally differ from StreamingConfig::default() so a stub
    // returning defaults would fail this test
    let ingester = StreamIngester::new(coll, config);

    let c = ingester.config();
    assert_eq!(c.buffer_size, 42);
    assert_eq!(c.batch_size, 7);
    assert_eq!(c.flush_interval_ms, 99);
    assert_ne!(c.buffer_size, StreamingConfig::default().buffer_size);

    ingester.shutdown().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// Shutdown drains pending items
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn ingester_shutdown_drains_all_pending() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 100,
        batch_size: 10_000,        // huge — won't auto-flush by batch
        flush_interval_ms: 60_000, // huge — won't auto-flush by timer
    };
    let coll_clone = coll.clone();
    let ingester = StreamIngester::new(coll, config);

    for i in 1..=5 {
        ingester.try_send(make_point(i, 4)).expect("send ok");
    }

    // Brief yield so drain loop receives points into its channel buffer
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Shutdown flushes everything
    ingester.shutdown().await;

    let results = coll_clone.get(&[1, 2, 3, 4, 5]).expect("test: read");
    let found = results.iter().filter(|r| r.is_some()).count();
    assert_eq!(found, 5, "shutdown must flush all pending points");
}

// ─────────────────────────────────────────────────────────────────────────────
// BackpressureError variants
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn backpressure_error_not_configured_display() {
    let err = BackpressureError::NotConfigured;
    let msg = format!("{err}");
    assert!(msg.contains("not configured"));
}

#[test]
fn backpressure_error_drain_task_dead_display() {
    let err = BackpressureError::DrainTaskDead;
    let msg = format!("{err}");
    assert!(msg.contains("dead"));
}

// ─────────────────────────────────────────────────────────────────────────────
// Drain loop integration tests (moved from ingester.rs inline tests)
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_stream_try_send_succeeds_when_capacity_available() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 10,
        batch_size: 100,
        flush_interval_ms: 5000,
    };
    let coll_clone = coll.clone();
    let ingester = StreamIngester::new(coll, config);

    let result = ingester.try_send(make_point(1, 4));
    assert!(
        result.is_ok(),
        "try_send should succeed when channel has capacity"
    );

    ingester.shutdown().await;

    let results = coll_clone.get(&[1]).expect("test: read");
    assert!(
        results[0].is_some(),
        "point accepted by try_send must be flushed to the collection on shutdown"
    );
}

#[tokio::test]
async fn test_stream_try_send_returns_buffer_full_when_at_capacity() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 2,
        batch_size: 100,
        flush_interval_ms: 60_000,
    };
    let ingester = StreamIngester::new(coll, config);

    assert!(ingester.try_send(make_point(1, 4)).is_ok());
    assert!(ingester.try_send(make_point(2, 4)).is_ok());

    let result = ingester.try_send(make_point(3, 4));
    assert!(result.is_err(), "should return error when buffer full");
    match result.unwrap_err() {
        BackpressureError::BufferFull => {}
        other => panic!("expected BufferFull, got: {other}"),
    }

    ingester.shutdown().await;
}

#[tokio::test]
async fn test_stream_drain_flushes_at_batch_size() {
    let (_dir, coll) = test_collection(4);
    let batch_size = 4;
    let config = StreamingConfig {
        buffer_size: 100,
        batch_size,
        flush_interval_ms: 60_000,
    };
    let coll_clone = coll.clone();
    let ingester = StreamIngester::new(coll, config);

    for i in 0..batch_size {
        ingester
            .try_send(make_point(i as u64 + 1, 4))
            .expect("send should succeed");
    }

    // Poll until batch-size flush completes (max 5s).
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let found_count = coll_clone
            .get(&[1, 2, 3, 4])
            .expect("test: read")
            .iter()
            .flatten()
            .count();
        if found_count == 4 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for batch flush (found {found_count}/4)"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    let results = coll_clone.get(&[1, 2, 3, 4]).expect("test: read");
    let found_count = results.iter().filter(|r| r.is_some()).count();
    assert_eq!(
        found_count, 4,
        "all {batch_size} points should be flushed via upsert"
    );

    ingester.shutdown().await;
}

#[tokio::test]
async fn test_stream_drain_flushes_partial_batch_after_timeout() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 100,
        batch_size: 100,
        flush_interval_ms: 50,
    };
    let coll_clone = coll.clone();
    let ingester = StreamIngester::new(coll, config);

    ingester.try_send(make_point(1, 4)).expect("send 1");
    ingester.try_send(make_point(2, 4)).expect("send 2");

    // Poll until timer-triggered partial flush completes (max 5s).
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let found_count = coll_clone
            .get(&[1, 2])
            .expect("test: read")
            .iter()
            .flatten()
            .count();
        if found_count == 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for partial batch flush (found {found_count}/2)"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    let results = coll_clone.get(&[1, 2]).expect("test: read");
    let found_count = results.iter().filter(|r| r.is_some()).count();
    assert_eq!(
        found_count, 2,
        "partial batch should be flushed after flush_interval_ms"
    );

    ingester.shutdown().await;
}

#[tokio::test]
async fn test_stream_shutdown_flushes_remaining_points() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 100,
        batch_size: 1000,
        flush_interval_ms: 60_000,
    };
    let coll_clone = coll.clone();
    let ingester = StreamIngester::new(coll, config);

    ingester.try_send(make_point(10, 4)).expect("send");
    ingester.try_send(make_point(11, 4)).expect("send");

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    ingester.shutdown().await;

    let results = coll_clone.get(&[10, 11]).expect("test: read");
    let found_count = results.iter().filter(|r| r.is_some()).count();
    assert_eq!(
        found_count, 2,
        "shutdown should flush remaining buffered points"
    );
}

#[tokio::test]
#[allow(clippy::cast_possible_truncation)]
async fn test_stream_searchable_immediately() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 100,
        batch_size: 4,
        flush_interval_ms: 50,
    };
    let coll_clone = coll.clone();
    let ingester = StreamIngester::new(coll, config);

    for i in 1..=4u64 {
        let mut vec = vec![0.0_f32; 4];
        vec[(i as usize - 1) % 4] = 1.0;
        let p = Point {
            id: i,
            vector: vec,
            payload: None,
            sparse_vectors: None,
        };
        ingester.try_send(p).expect("send should succeed");
    }

    // Poll until search returns the inserted points (firm deadline = 500ms).
    // Replaces the previous fixed 25ms sleep that was flaky on Windows CI.
    let query = vec![1.0, 0.0, 0.0, 0.0];
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
    let results = loop {
        let r = coll_clone.search(&query, 4).expect("search should succeed");
        if !r.is_empty() || tokio::time::Instant::now() >= deadline {
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert!(
        !results.is_empty(),
        "ingester drain stalled past 500ms deadline"
    );
    assert_eq!(results[0].point.id, 1, "closest match should be id=1");

    ingester.shutdown().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// try_send_batch (#416)
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn try_send_batch_sends_all_points() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 100,
        batch_size: 10,
        flush_interval_ms: 50,
    };
    let coll_clone = coll.clone();
    let ingester = StreamIngester::new(coll, config);

    let points: Vec<Point> = (1..=5).map(|i| make_point(i, 4)).collect();
    let sent = ingester.try_send_batch(points).expect("batch send ok");
    assert_eq!(sent, 5);

    // Poll until all 5 points are flushed (max 5s).
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let found = coll_clone
            .get(&[1, 2, 3, 4, 5])
            .expect("test: read")
            .iter()
            .flatten()
            .count();
        if found == 5 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for batch flush (found {found}/5)"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    ingester.shutdown().await;
}

#[tokio::test]
async fn try_send_batch_empty_vec_returns_zero() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig::default();
    let ingester = StreamIngester::new(coll, config);

    let sent = ingester.try_send_batch(Vec::new()).expect("empty batch ok");
    assert_eq!(sent, 0);

    ingester.shutdown().await;
}

#[tokio::test]
async fn try_send_batch_partial_on_buffer_full() {
    let (_dir, coll) = test_collection(4);
    let config = StreamingConfig {
        buffer_size: 3,
        batch_size: 1000,          // huge -- won't auto-flush by batch
        flush_interval_ms: 60_000, // huge -- won't auto-flush by timer
    };
    let ingester = StreamIngester::new(coll, config);

    let points: Vec<Point> = (1..=10).map(|i| make_point(i, 4)).collect();
    let result = ingester.try_send_batch(points);

    // Should get a BufferFull error because we tried to send 10 into a 3-slot channel.
    match result {
        Err(BackpressureError::BufferFull) => {
            // Expected: some points were sent before the channel was full.
        }
        Ok(sent) => {
            // If the drain consumed some between sends, we might succeed.
            assert!(sent <= 10);
        }
        Err(other) => panic!("expected BufferFull or Ok, got: {other}"),
    }

    ingester.shutdown().await;
}

// ─────────────────────────────────────────────────────────────────────────────
// The end of a stream
// ─────────────────────────────────────────────────────────────────────────────

/// A drop waits for the batch being written: here the write waits for a
/// guard the test holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_drop_waits_for_the_batch_being_written() {
    use std::time::Duration;
    let (_dir, coll) = test_collection(4);
    let ingester = StreamIngester::new(coll.clone(), StreamingConfig::new(16, 1, 60_000));
    let (stalled_tx, stalled_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let storage = coll.storage.payload_storage.clone();
    let holder = std::thread::spawn(move || {
        let stalled = storage.write();
        stalled_tx.send(()).expect("test: held");
        let _ = release_rx.recv();
        drop(stalled);
    });
    stalled_rx.recv().expect("test: held");
    ingester.try_send(make_point(1, 4)).expect("test: queued");
    // The batch is taken, and its write waits.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
    let dropper = std::thread::spawn(move || {
        drop(ingester);
        dropped_tx.send(()).expect("test: told");
    });
    let early = dropped_rx.recv_timeout(Duration::from_millis(300)).is_ok();
    release_tx.send(()).expect("test: released");
    holder.join().expect("test: holder");
    let ended = dropped_rx.recv_timeout(Duration::from_secs(10));
    ended.expect("test: the drop returns");
    dropper.join().expect("test: dropper");

    assert!(!early, "the drop returned with a batch half written");
    assert!(coll.get(&[1]).expect("test: read")[0].is_some());
}
