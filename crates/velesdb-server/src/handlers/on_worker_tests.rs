use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

use super::OnWorker;

/// A runtime whose blocking pool has one thread.
fn one_thread() -> tokio::runtime::Runtime {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    runtime.max_blocking_threads(1).enable_time();
    runtime.build().expect("test: a runtime")
}

/// Work given up while the pool was full never runs.
#[test]
fn work_given_up_before_it_began_never_runs() {
    one_thread().block_on(async {
        let (release, hold) = channel::<()>();
        let first = OnWorker::run(move || {
            let _ = hold.recv();
        });
        let ran = Arc::new(AtomicUsize::new(0));
        let count = || {
            let ran = Arc::clone(&ran);
            OnWorker::run(move || ran.fetch_add(1, Ordering::Relaxed))
        };
        let mut given_up = count();
        let waited = tokio::time::timeout(Duration::from_millis(20), given_up.has_begun());
        waited.await.expect_err("test: the pool is full");
        drop(given_up);
        let kept = count();
        drop(release);
        first.ended().await.expect("test: released");
        assert_eq!(kept.ended().await.expect("test: ran"), 0);
    });
}

/// Work given up once begun goes on to its end.
#[test]
fn work_given_up_once_begun_goes_on() {
    one_thread().block_on(async {
        let (release, hold) = channel::<()>();
        let (tell, told) = channel();
        let mut work = OnWorker::run(move || {
            let _ = hold.recv();
            tell.send(()).expect("test: heard");
        });
        work.has_begun().await;
        drop(work);
        drop(release);
        OnWorker::run(move || told.recv_timeout(Duration::from_secs(20)))
            .ended()
            .await
            .expect("test: joined")
            .expect("test: the work ended");
    });
}

#[tokio::test]
async fn a_panic_is_an_error() {
    let mut work = OnWorker::<()>::run(|| panic!("boom"));
    work.has_begun().await;
    let error = work.ended().await.expect_err("test: a panic");
    assert!(error.is_panic());
}
