//! Streaming ingestion entry points of a [`Collection`]: a point is checked as
//! an upserted one is, then queued for the background drain.

use crate::collection::streaming::{BackpressureError, StreamIngester, StreamingConfig};
use crate::collection::types::Collection;
use crate::point::Point;

impl Collection {
    /// Refuses, before anything is queued, a point an upsert would refuse:
    /// the drain writes it later, where a refusal reaches no caller.
    fn validate_streamed(&self, points: &[Point]) -> Result<(), BackpressureError> {
        self.validate_points_for_upsert(points)
            .map_err(|_| BackpressureError::InvalidPoint)
    }

    /// Sends a point into the streaming ingestion channel, once it passes the
    /// checks an upsert runs.
    ///
    /// # Errors
    ///
    /// Returns [`BackpressureError::InvalidPoint`] — nothing queued — for a
    /// point an upsert would refuse ([`Self::validate_points_for_upsert`]
    /// names the refusal, with core's code), else [`BackpressureError`] on
    /// buffer-full, drain-dead or not-configured.
    pub fn stream_insert(&self, point: Point) -> Result<(), BackpressureError> {
        let _alive = self
            .alive()
            .map_err(|_| BackpressureError::CollectionDropped)?;
        self.validate_streamed(std::slice::from_ref(&point))?;
        let guard = self.streaming.stream_ingester.read();
        match guard.as_ref() {
            Some(ingester) => ingester.try_send(point),
            None => Err(BackpressureError::NotConfigured),
        }
    }

    /// Sends a batch of points into the streaming ingestion channel.
    ///
    /// Acquires the ingester read-lock once for the entire batch, eliminating
    /// per-point lock overhead. Returns the number of points successfully
    /// queued. If the channel fills mid-batch, returns
    /// [`BackpressureError::BufferFull`] (points already sent are still queued).
    ///
    /// # Errors
    ///
    /// Returns [`BackpressureError::InvalidPoint`] — nothing queued — when a
    /// point fails the checks an upsert runs ([`Self::validate_points_for_upsert`]
    /// names it), else [`BackpressureError`] on buffer-full, drain-dead, or
    /// not-configured.
    pub fn stream_insert_batch(&self, points: Vec<Point>) -> Result<usize, BackpressureError> {
        let _alive = self
            .alive()
            .map_err(|_| BackpressureError::CollectionDropped)?;
        self.validate_streamed(&points)?;
        let guard = self.streaming.stream_ingester.read();
        match guard.as_ref() {
            Some(ingester) => ingester.try_send_batch(points),
            None => Err(BackpressureError::NotConfigured),
        }
    }

    /// Enables streaming ingestion on this collection.
    ///
    /// Creates a [`StreamIngester`] with the given `config` and stores it in
    /// the `stream_ingester` field. Points can then be submitted via
    /// [`stream_insert`](Self::stream_insert).
    ///
    /// Calling this when streaming is already active goes on under the new
    /// `config`: the points that wait stay, before those sent from now on.
    ///
    /// Future: auto-enable from persisted StreamingConfig on open (STREAM-01)
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`](crate::error::Error::Config) for a config
    /// [`StreamingConfig::validate`] refuses; the current ingester, if any, is
    /// left running.
    pub fn enable_streaming(&self, config: StreamingConfig) -> crate::error::Result<()> {
        let _alive = self.alive()?;
        config.validate()?;
        let mut slot = self.streaming.stream_ingester.write();
        if let Some(running) = slot.as_mut() {
            running.reconfigure(config);
            return Ok(());
        }
        let mut drained = self.clone();
        // Not this handle's slot, which holds the ingester: the stream would
        // keep the collection that keeps the stream.
        drained.streaming.stream_ingester = std::sync::Arc::default();
        *slot = Some(StreamIngester::new(drained, config));
        drop(slot);
        Ok(())
    }

    /// Stops the stream of a collection its delete unregistered, which
    /// takes no write any more: the stream gives its handle back, so that
    /// the delete closes the collection's files, and the points that wait
    /// are reported refused, as any the collection refuses.
    pub(crate) fn stop_streaming(&self) {
        let ingester = self.streaming.stream_ingester.write().take();
        if let Some(ingester) = ingester {
            ingester.let_go();
        }
    }
}
