//! StreamIngester: ingestion through a bounded queue, drained in
//! micro-batches.

use crate::collection::types::Collection;
use crate::error::Error;
use crate::point::Point;

use parking_lot::{Mutex, MutexGuard};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Notify;

/// Configuration for the streaming ingestion pipeline.
///
/// Controls queue capacity, micro-batch sizing, and flush timing.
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
    /// How many points may wait to be written (backpressure threshold).
    #[serde(default = "default_buffer_size")]
    pub buffer_size: usize,

    /// Number of waiting points that trigger an immediate micro-batch flush;
    /// a full queue triggers one whatever this is.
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
    /// A queue of none takes no point, and the tokio interval behind the
    /// drain task asserts on a zero `flush_interval_ms`; a `buffer_size` past
    /// [`tokio::sync::Semaphore::MAX_PERMITS`] is refused as it has been
    /// since the queue was a tokio channel. `batch_size` takes any value: 0
    /// flushes every point, and no size is reserved up front.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] naming the first field out of range.
    pub fn validate(&self) -> crate::error::Result<()> {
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
    /// deleted, or deleted and created again, or its database opened again:
    /// nothing was queued, and the handle takes no write. Get the collection
    /// again.
    #[error(
        "collection dropped since this handle was opened: nothing was queued; get the \
         collection again"
    )]
    CollectionDropped,
}

/// Streaming ingestion handle for a single collection.
///
/// Points sent via [`try_send`](Self::try_send) wait in a queue; a
/// background task has them written, in micro-batches, by the collection's
/// `upsert` pipeline.
///
/// # The end of a stream
///
/// The queue owns the points until the batch they are in is written, so the
/// task is not needed to end it. Dropped — with the last handle on the
/// collection — the ingester waits for the batch being written, if one is,
/// and writes the rest itself, on the thread that drops it: when the drop
/// returns nothing is left to write, whatever became of the runtime. It
/// waits for nothing the runtime has to run. [`shutdown`](Self::shutdown)
/// does the same on a blocking thread, awaited.
pub struct StreamIngester {
    config: StreamingConfig,
    task: tokio::task::JoinHandle<()>,
    queue: Arc<StreamQueue>,
}

impl StreamIngester {
    /// Creates a new streaming ingester for the given collection.
    ///
    /// Spawns the background task. `collection` must not hold the ingester:
    /// the two would keep each other for ever.
    #[must_use]
    pub(crate) fn new(collection: Collection, config: StreamingConfig) -> Self {
        let queue = Arc::new(StreamQueue::new(collection));
        let task = tokio::spawn(drain_loop(Arc::clone(&queue), config.clone()));
        Self {
            config,
            task,
            queue,
        }
    }

    /// Goes on under `config`: the points that wait stay, in their order,
    /// for a new task.
    pub(crate) fn reconfigure(&mut self, config: StreamingConfig) {
        let task = tokio::spawn(drain_loop(Arc::clone(&self.queue), config.clone()));
        std::mem::replace(&mut self.task, task).abort();
        self.config = config;
        self.queue.batch_waits.notify_one();
    }

    /// Attempts to send a point into the stream.
    ///
    /// Returns immediately.
    ///
    /// # Errors
    ///
    /// - [`BackpressureError::BufferFull`] — `buffer_size` points wait.
    /// - [`BackpressureError::DrainTaskDead`] — the background task ended,
    ///   with its runtime. The points that wait are written when the stream
    ///   ends.
    pub fn try_send(&self, point: Point) -> Result<(), BackpressureError> {
        self.try_send_batch(vec![point]).map(drop)
    }

    /// Attempts to send a batch of points into the stream.
    ///
    /// If the queue fills up mid-batch, returns
    /// [`BackpressureError::BufferFull`] — the points already queued stay
    /// queued and are written.
    ///
    /// Returns the number of points successfully queued on success (all points).
    ///
    /// # Errors
    ///
    /// As [`try_send`](Self::try_send).
    pub fn try_send_batch(&self, points: Vec<Point>) -> Result<usize, BackpressureError> {
        if self.task.is_finished() {
            return Err(BackpressureError::DrainTaskDead);
        }
        let count = points.len();
        let mut waiting = self.queue.waiting.lock();
        let room = self.config.buffer_size.saturating_sub(waiting.len());
        waiting.extend(points.into_iter().take(room));
        let batch_waits = waiting.len() >= batch_of(&self.config);
        drop(waiting);
        if batch_waits {
            self.queue.batch_waits.notify_one();
        }
        if count > room {
            return Err(BackpressureError::BufferFull);
        }
        Ok(count)
    }

    /// Returns a reference to the streaming configuration.
    #[must_use]
    pub fn config(&self) -> &StreamingConfig {
        &self.config
    }

    /// Gracefully shuts down the ingester, writing the points that wait: its
    /// drop, on a blocking thread.
    pub async fn shutdown(self) {
        // A runtime that stops first drops the closure, and the ingester
        // with it.
        let _ = tokio::task::spawn_blocking(move || drop(self)).await;
    }

    /// Ends the stream of a collection that was deleted: the points that
    /// wait are refused, and reported with their number. The collection is
    /// closed when this returns, which its delete needs: Windows removes no
    /// file that is mapped.
    pub(crate) fn let_go(self) {
        self.queue.close();
    }
}

impl Drop for StreamIngester {
    fn drop(&mut self) {
        self.task.abort();
        // A drop must not unwind, least of all during a panic.
        let write = || self.queue.write(batch_of(&self.config), 1);
        if std::panic::catch_unwind(write).is_err() {
            let points = self.queue.waiting.lock().len();
            tracing::error!(points, "a write panicked at the end of a stream");
        }
        self.queue.close();
    }
}

/// The points of a stream that are not written yet, and the collection they
/// go to.
struct StreamQueue {
    /// In the order they were sent. A leaf: held to add points or to take
    /// some, never across a write, so a producer waits for none.
    waiting: Mutex<VecDeque<Point>>,
    /// Told when a whole batch waits.
    batch_waits: Notify,
    /// The collection, or its name once the stream ended. Held from taking a
    /// batch off `waiting` until it is written, so whoever ends the stream finds every
    /// point either written or waiting. Taken on a thread that may block,
    /// before the directory's life and every lock of the collection, which
    /// the write takes ([`Self::writer`]).
    collection: Mutex<Result<Collection, String>>,
}

/// A panic of a write leaves the queue fit for use: it releases both locks,
/// the points that wait are whole, and `collection` is replaced in one step.
/// The points it was writing are lost.
impl std::panic::RefUnwindSafe for StreamQueue {}

impl StreamQueue {
    fn new(collection: Collection) -> Self {
        Self {
            waiting: Mutex::default(),
            batch_waits: Notify::new(),
            collection: Mutex::new(Ok(collection)),
        }
    }

    /// [`Self::collection`], locked.
    fn writer(&self) -> MutexGuard<'_, Result<Collection, String>> {
        crate::lock_audit::assert_outside_every_write();
        self.collection.lock()
    }

    /// Lets the collection go, once the batch being written is.
    fn close(&self) {
        let mut writer = self.writer();
        let Ok(name) = writer.as_ref().map(|open| open.config().name) else {
            return;
        };
        let closed = std::mem::replace(&mut *writer, Err(name));
        drop(writer);
        drop(closed);
    }

    /// Writes the points that wait, `batch` at a time, while `least` wait.
    fn write(&self, batch: usize, least: usize) {
        while self.write_batch(batch, least) {}
    }

    /// Writes one batch, as an upsert does; answers whether there was one.
    /// The observer, the caller's code, hears of it with nothing held.
    fn write_batch(&self, batch: usize, least: usize) -> bool {
        let writer = self.writer();
        // All at once where they are all refused.
        let batch = if writer.is_ok() { batch } else { usize::MAX };
        let batch = self.take(batch, least);
        let points = batch.len();
        if points == 0 {
            return false;
        }
        let written = match writer.as_ref() {
            Ok(collection) => collection.upsert_untold(batch),
            Err(name) => Err(Error::CollectionDropped(name.clone())),
        };
        drop(writer);
        match written {
            Ok(untold) => untold.tell(),
            Err(e) => tracing::error!(points, "Streaming drain flush failed: {e}"),
        }
        true
    }

    /// Takes the first `batch` points, none when fewer than `least` wait.
    fn take(&self, batch: usize, least: usize) -> Vec<Point> {
        let mut waiting = self.waiting.lock();
        let taken = if waiting.len() < least {
            0
        } else {
            batch.min(waiting.len())
        };
        waiting.drain(..taken).collect()
    }
}

/// How many points are written at once: `batch_size`, or as many as can
/// wait.
fn batch_of(config: &StreamingConfig) -> usize {
    config.batch_size.clamp(1, config.buffer_size)
}

/// The background task: has the points written each time a whole batch
/// waits, and what waits every `flush_interval_ms`. It holds none of them.
async fn drain_loop(queue: Arc<StreamQueue>, config: StreamingConfig) {
    let batch = batch_of(&config);
    let every = std::time::Duration::from_millis(config.flush_interval_ms);
    let mut interval = tokio::time::interval(every);
    // The first tick completes immediately; consume it.
    interval.tick().await;
    loop {
        tokio::select! {
            () = queue.batch_waits.notified() => {
                write_waiting(&queue, batch, batch).await;
                // So that the timer does not fire right after.
                interval.reset();
            }
            _ = interval.tick() => write_waiting(&queue, batch, 1).await,
        }
    }
}

/// [`StreamQueue::write`] on Tokio's blocking thread pool, so that it does
/// not stall the async runtime. A pool that never runs it leaves the points
/// where they are.
async fn write_waiting(queue: &Arc<StreamQueue>, batch: usize, least: usize) {
    if queue.waiting.lock().is_empty() {
        return;
    }
    let queue = Arc::clone(queue);
    let write = tokio::task::spawn_blocking(move || queue.write(batch, least));
    if let Err(e) = write.await {
        tracing::error!("Streaming drain task panicked: {e}");
    }
}

// All ingester tests live in ingester_tests.rs to keep this file under 500 NLOC.
// The sibling test file `ingester_tests.rs` is registered in `streaming/mod.rs`.
