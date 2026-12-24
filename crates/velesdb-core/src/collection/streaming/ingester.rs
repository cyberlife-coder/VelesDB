//! StreamIngester: bounded-channel ingestion with micro-batch drain.

use crate::collection::types::Collection;
use crate::point::Point;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::sync::Notify;

/// Configuration for the streaming ingestion pipeline.
///
/// Controls channel capacity, micro-batch sizing, and flush timing.
///
/// # Defaults
///
/// | Parameter          | Default  |
/// |--------------------|----------|
/// | `buffer_size`      | 10 000   |
/// | `batch_size`       | 128      |
/// | `flush_interval_ms`| 50       |
///
/// Persisted into `CollectionConfig` (schema v2+). The struct only describes
/// the pipeline shape (sizes/timing); the live `StreamIngester` is still
/// created on demand via `Collection::enable_streaming`. Each field carries a
/// serde default matching [`Default`] so an older or partial `config.json`
/// deserializes without error.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct StreamingConfig {
    /// Capacity of the bounded mpsc channel (backpressure threshold).
    #[serde(default = "default_buffer_size")]
    pub buffer_size: usize,

    /// Number of points that trigger an immediate micro-batch flush.
    #[serde(default = "default_batch_size")]
    pub batch_size: usize,

    /// Maximum time (ms) before a partial batch is flushed.
    #[serde(default = "default_flush_interval_ms")]
    pub flush_interval_ms: u64,
}

fn default_buffer_size() -> usize {
    10_000
}

fn default_batch_size() -> usize {
    128
}

fn default_flush_interval_ms() -> u64 {
    50
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            buffer_size: default_buffer_size(),
            batch_size: default_batch_size(),
            flush_interval_ms: default_flush_interval_ms(),
        }
    }
}

impl StreamingConfig {
    /// Checks the values the pipeline cannot run with.
    ///
    /// The tokio channel and interval behind the drain task assert on them,
    /// so before this check a REST, Python, Tauri or mobile caller could abort
    /// the process with a zero `buffer_size`, one past
    /// [`tokio::sync::Semaphore::MAX_PERMITS`], or a zero
    /// `flush_interval_ms`. `batch_size` takes any value: 0 flushes every
    /// point, and a size past memory is never reserved up front.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`](crate::error::Error::Config) naming the
    /// first field out of range.
    pub fn validate(&self) -> crate::error::Result<()> {
        use crate::error::Error;
        if self.buffer_size == 0 || self.buffer_size > tokio::sync::Semaphore::MAX_PERMITS {
            return Err(Error::Config(format!(
                "streaming buffer_size must be between 1 and {}, got {}",
                tokio::sync::Semaphore::MAX_PERMITS,
                self.buffer_size
            )));
        }
        if self.flush_interval_ms == 0 {
            return Err(Error::Config(
                "streaming flush_interval_ms must be at least 1".to_string(),
            ));
        }
        Ok(())
    }

    /// Constructs a config from explicit pipeline parameters.
    ///
    /// Provided because the struct is `#[non_exhaustive]` (future fields use
    /// serde defaults), so downstream crates cannot use a struct literal.
    #[must_use]
    pub fn new(buffer_size: usize, batch_size: usize, flush_interval_ms: u64) -> Self {
        Self {
            buffer_size,
            batch_size,
            flush_interval_ms,
        }
    }
}

/// Error returned when the streaming channel cannot accept a point.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BackpressureError {
    /// The ingestion buffer is full; the caller should retry after a short delay.
    #[error("streaming buffer is full (backpressure)")]
    BufferFull,

    /// Streaming is not configured on this collection.
    #[error("streaming is not configured on this collection")]
    NotConfigured,

    /// The drain task has exited; the streaming pipeline is no longer functional.
    ///
    /// This is a fatal condition — the server should respond 503 Service Unavailable
    /// and the collection may need to be reconfigured.
    #[error("streaming drain task has exited; the ingestion pipeline is dead")]
    DrainTaskDead,

    /// A point fails the checks an upsert runs (dimension, finite components,
    /// ingest limits); nothing of the call was queued.
    /// [`VectorCollection::validate_points_for_upsert`](crate::collection::VectorCollection::validate_points_for_upsert)
    /// names the refusal with core's code.
    #[error("invalid point: it fails the checks an upsert runs; nothing was queued")]
    InvalidPoint,

    /// The collection this handle was opened for was dropped since —
    /// deleted, or deleted and created again: nothing was queued, and the
    /// handle takes no write. Get the collection again.
    #[error(
        "collection dropped since this handle was opened: nothing was queued; get the \
         collection again"
    )]
    CollectionDropped,
}

/// Streaming ingestion handle for a single collection.
///
/// Owns a bounded mpsc sender and a background drain task. Points sent via
/// [`try_send`](Self::try_send) are accumulated into micro-batches and flushed
/// to the collection's existing `upsert` pipeline.
///
/// # Shutdown
///
/// Call [`shutdown`](Self::shutdown) to drain the remaining points and wait
/// for it. Dropped without it — with the last handle on the collection —
/// the drain task writes the points the channel holds, then ends: nothing
/// waits for it, and a runtime that stops first loses them.
pub struct StreamIngester {
    sender: mpsc::Sender<Point>,
    config: StreamingConfig,
    drain_handle: tokio::task::JoinHandle<()>,
    shutdown: Arc<Notify>,
    drained: Arc<Drained>,
}

/// The collection a drain task writes to, until a delete takes it back.
///
/// The task does not hold the collection itself: a task ends when its
/// runtime runs it, and a delete has to close the collection's files before
/// it returns — Windows removes no file that is mapped. The lock is a leaf:
/// held to clone the handle, or to take it, never across a write.
struct Drained {
    name: String,
    collection: Mutex<Option<Collection>>,
}

impl Drained {
    /// Writes `points`, as an upsert does; refused once the collection was
    /// taken back.
    fn upsert(&self, points: Vec<Point>) -> crate::error::Result<()> {
        let collection = self.collection.lock().clone();
        collection
            .ok_or_else(|| crate::error::Error::CollectionDropped(self.name.clone()))?
            .upsert(points)
    }
}

impl StreamIngester {
    /// Creates a new streaming ingester for the given collection.
    ///
    /// Spawns a background drain task that accumulates points and flushes
    /// micro-batches via `Collection::upsert`. `collection` must not hold
    /// the ingester: the two would keep each other for ever.
    #[must_use]
    pub(crate) fn new(collection: Collection, config: StreamingConfig) -> Self {
        let (tx, rx) = mpsc::channel(config.buffer_size);
        let shutdown = Arc::new(Notify::new());
        let drained = Arc::new(Drained {
            name: collection.config().name,
            collection: Mutex::new(Some(collection)),
        });

        let drain_handle = tokio::spawn(drain_loop(
            Arc::clone(&drained),
            rx,
            config.batch_size,
            config.flush_interval_ms,
            Arc::clone(&shutdown),
        ));

        Self {
            sender: tx,
            config,
            drain_handle,
            shutdown,
            drained,
        }
    }

    /// Attempts to send a point into the streaming channel.
    ///
    /// Returns immediately. If the channel is at capacity, returns
    /// [`BackpressureError::BufferFull`]. If the drain task has exited
    /// (channel closed), returns [`BackpressureError::DrainTaskDead`].
    ///
    /// # Errors
    ///
    /// - [`BackpressureError::BufferFull`] — the bounded channel is at capacity.
    /// - [`BackpressureError::DrainTaskDead`] — the drain task exited unexpectedly.
    pub fn try_send(&self, point: Point) -> Result<(), BackpressureError> {
        self.sender.try_send(point).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => BackpressureError::BufferFull,
            mpsc::error::TrySendError::Closed(_) => BackpressureError::DrainTaskDead,
        })
    }

    /// Attempts to send a batch of points into the streaming channel.
    ///
    /// Sends points one by one through the bounded channel. If the channel
    /// fills up mid-batch, returns [`BackpressureError::BufferFull`] — the
    /// points already sent before the full condition are still queued and
    /// will be drained normally. If the drain task has exited, returns
    /// [`BackpressureError::DrainTaskDead`] on the first failed send.
    ///
    /// Returns the number of points successfully queued on success (all points).
    ///
    /// # Errors
    ///
    /// - [`BackpressureError::BufferFull`] — the bounded channel filled mid-batch.
    /// - [`BackpressureError::DrainTaskDead`] — the drain task exited unexpectedly.
    pub fn try_send_batch(
        &self,
        points: Vec<crate::point::Point>,
    ) -> Result<usize, BackpressureError> {
        let count = points.len();
        for point in points {
            self.sender.try_send(point).map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => BackpressureError::BufferFull,
                mpsc::error::TrySendError::Closed(_) => BackpressureError::DrainTaskDead,
            })?;
        }
        Ok(count)
    }

    /// Returns a reference to the streaming configuration.
    #[must_use]
    pub fn config(&self) -> &StreamingConfig {
        &self.config
    }

    /// Gracefully shuts down the ingester, flushing any remaining buffered points.
    ///
    /// This notifies the drain loop to exit and awaits its completion.
    pub async fn shutdown(self) {
        self.shutdown.notify_one();
        // Ignore JoinError — the drain loop should not panic.
        let _ = self.drain_handle.await;
    }

    /// Takes the collection back from the drain task, for its delete: the
    /// task reports the points it still holds refused, and ends. A batch
    /// being written keeps the collection until its write, which the delete
    /// refuses or waited for, returns.
    pub(crate) fn let_go(self) {
        let collection = self.drained.collection.lock().take();
        drop(collection);
    }

    /// Stops the drain task where it is, for the ingester that replaces
    /// this one: the points it still holds are lost.
    pub(crate) fn abort(self) {
        self.drain_handle.abort();
        self.let_go();
    }
}

/// Background drain loop that accumulates points and flushes micro-batches.
///
/// Uses `tokio::select!` with three branches:
/// 1. Shutdown notification — flush remaining batch and exit.
/// 2. Timer tick — flush partial batch if non-empty.
/// 3. Channel receive — push to batch; flush when `batch_size` reached.
// Reason: tokio::select! macro expansion inflates cognitive complexity beyond
// what the actual logic warrants. Each branch delegates to a helper function.
#[allow(clippy::cognitive_complexity)]
async fn drain_loop(
    collection: Arc<Drained>,
    mut rx: mpsc::Receiver<Point>,
    batch_size: usize,
    flush_interval_ms: u64,
    shutdown: Arc<Notify>,
) {
    // Grows with the points received. `flush_batch` takes the vector, so a
    // reservation of `batch_size` only ever served the first batch, and a
    // configured `batch_size` of `usize::MAX` aborted the process here.
    let mut batch: Vec<Point> = Vec::new();
    let mut interval = tokio::time::interval(std::time::Duration::from_millis(flush_interval_ms));
    // The first tick completes immediately; consume it.
    interval.tick().await;

    loop {
        tokio::select! {
            // Branch 1: shutdown signal — drain remaining channel items in
            // micro-batches (M-1: flush at batch_size to bound memory usage).
            () = shutdown.notified() => {
                drain_on_shutdown(&collection, &mut rx, &mut batch, batch_size).await;
                break;
            }

            // Branch 2: timer tick — flush partial batch
            _ = interval.tick() => {
                flush_if_non_empty(&collection, &mut batch).await;
            }

            // Branch 3: receive point from channel
            msg = rx.recv() => {
                if !handle_received_point(&collection, &mut batch, batch_size, &mut interval, msg).await {
                    break;
                }
            }
        }
    }
}

/// Drains remaining channel items in micro-batches during shutdown.
///
/// Flushes at `batch_size` boundaries to bound memory usage, then
/// flushes any remaining partial batch.
async fn drain_on_shutdown(
    collection: &Arc<Drained>,
    rx: &mut mpsc::Receiver<Point>,
    batch: &mut Vec<Point>,
    batch_size: usize,
) {
    while let Ok(point) = rx.try_recv() {
        batch.push(point);
        if batch.len() >= batch_size {
            flush_batch(collection, batch).await;
        }
    }
    flush_if_non_empty(collection, batch).await;
}

/// Flushes the batch only when it contains at least one point.
async fn flush_if_non_empty(collection: &Arc<Drained>, batch: &mut Vec<Point>) {
    if !batch.is_empty() {
        flush_batch(collection, batch).await;
    }
}

/// Handles a single received point (or channel-closed signal).
///
/// Returns `true` to continue the drain loop, `false` to break.
async fn handle_received_point(
    collection: &Arc<Drained>,
    batch: &mut Vec<Point>,
    batch_size: usize,
    interval: &mut tokio::time::Interval,
    msg: Option<Point>,
) -> bool {
    if let Some(point) = msg {
        batch.push(point);
        if batch.len() >= batch_size {
            flush_batch(collection, batch).await;
            // Reset the interval so the timer doesn't fire
            // immediately after a batch-size flush.
            interval.reset();
        }
        true
    } else {
        // Channel closed (all senders dropped).
        flush_if_non_empty(collection, batch).await;
        false
    }
}

/// Flushes the accumulated batch via the collection's existing upsert pipeline.
///
/// Runs the blocking upsert on Tokio's blocking thread pool to avoid stalling
/// the async runtime.
async fn flush_batch(collection: &Arc<Drained>, batch: &mut Vec<Point>) {
    let batch: Vec<Point> = std::mem::take(batch);
    let points = batch.len();

    let coll = Arc::clone(collection);
    // spawn_blocking wraps the synchronous upsert call (which acquires
    // multiple RwLocks and does mmap I/O) to prevent blocking the async runtime.
    let result = tokio::task::spawn_blocking(move || coll.upsert(batch)).await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::error!(points, "Streaming drain flush failed: {e}");
        }
        Err(e) => {
            tracing::error!(points, "Streaming drain task panicked: {e}");
        }
    }
}

// All ingester tests live in ingester_tests.rs to keep this file under 500 NLOC.
// The sibling test file `ingester_tests.rs` is registered in `streaming/mod.rs`.
