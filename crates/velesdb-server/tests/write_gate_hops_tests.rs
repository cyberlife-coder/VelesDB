//! Without an observer a write route asks nothing, so it goes no further than
//! its own work: once to the blocking pool, as before the gate was asked.

mod common;
mod write_routes;

use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

use write_routes::{App, WRITES};

/// Keeps the pool's one thread until the sender is used or dropped.
fn occupy() -> (Sender<()>, tokio::task::JoinHandle<()>) {
    let (release, released) = channel();
    let busy = tokio::task::spawn_blocking(move || {
        let _ = released.recv();
    });
    (release, busy)
}

/// The pool has one thread. It is busy when the request comes, and again
/// right after the first job the request queues: a second one would wait.
#[test]
fn a_write_without_an_observer_goes_to_the_pool_once() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("test: runtime");
    runtime.block_on(async {
        for write in WRITES {
            let app = App::without_observer().await;
            let on = if write.route == "/collections" {
                "gone"
            } else {
                write.on
            };
            let (first, _) = occupy();
            let request = tokio::spawn(async move { app.run(write, on).await });
            // Nothing else runs: it goes as far as it can on the runtime.
            for _ in 0..64 {
                tokio::task::yield_now().await;
            }
            let (second, _) = occupy();
            drop(first);
            let answered = tokio::time::timeout(Duration::from_secs(20), request).await;
            drop(second);
            let (status, answer) = answered
                .unwrap_or_else(|_| panic!("{}: a second job", write.name()))
                .expect("test: joined");
            assert!(status.is_success(), "{}: {status} {answer}", write.name());
        }
    });
}
