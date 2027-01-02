//! Synchronous work on the blocking pool, for a request that waits for it.

use tokio::sync::oneshot;
use tokio::task::{JoinError, JoinHandle};

/// Work given to the blocking pool, until its request stops waiting. Dropped
/// before a thread of the pool began it, the work never runs: a full pool does
/// not work for the clients that have left. Once begun it goes on to its end,
/// and what it answers is lost.
pub(crate) struct OnWorker<T> {
    handle: JoinHandle<T>,
    begun: oneshot::Receiver<()>,
}

impl<T: Send + 'static> OnWorker<T> {
    pub(crate) fn run(work: impl FnOnce() -> T + Send + 'static) -> Self {
        let (tell, begun) = oneshot::channel();
        let handle = tokio::task::spawn_blocking(move || {
            // Refused when nobody asks whether the work has begun.
            let _ = tell.send(());
            work()
        });
        Self { handle, begun }
    }

    /// Waits for a thread of the pool to begin the work. Asked once.
    pub(crate) async fn has_begun(&mut self) {
        // An error says that the work was given up, which `ended` reports.
        let _ = (&mut self.begun).await;
    }

    /// Waits for the end of the work.
    ///
    /// # Errors
    ///
    /// The panic of the work.
    pub(crate) async fn ended(mut self) -> Result<T, JoinError> {
        (&mut self.handle).await
    }
}

impl<T> Drop for OnWorker<T> {
    fn drop(&mut self) {
        // Does nothing to work that has begun.
        self.handle.abort();
    }
}

#[cfg(test)]
#[path = "on_worker_tests.rs"]
mod tests;
