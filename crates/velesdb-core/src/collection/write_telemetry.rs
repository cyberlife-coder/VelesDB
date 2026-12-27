//! Write telemetry: how a collection reports its completed writes and
//! deletes to the [`DatabaseObserver`] of the database that registered it.
//!
//! Deletes all funnel through `Collection::delete`, which reports them with
//! `on_delete` the same way.
//!
//! Core fires `on_upsert` itself, from the storage entry points every write
//! funnels through — `Collection::upsert` (vector path), `upsert_metadata`,
//! `upsert_bulk`, `upsert_bulk_from_raw` and `store_node_payloads` — so a
//! write reaches the observer once whatever surface made it: `VelesQL` DML, a
//! REST handler, a binding, the streaming drain. Entry points that delegate to
//! another one (metadata-only `upsert`, `store_node_payload`, a graph node
//! with an embedding) report through the one they delegate to, never twice.
//!
//! # The observer is foreign code
//!
//! It may read, write, flush or delete the very collection it hears of, or
//! wait for a thread that does. So it runs with nothing held: neither a lock
//! of the collection nor its directory gate (`index/dir_life.rs`), which a
//! delete waits for. That is not each write's to remember. A write that is
//! reported hands its whole body to [`Collection::run_write`], the only
//! caller of the observer here: the body runs in the gate and returns what
//! it did ([`Report`]), and the observer hears of it once the gate is left.
//! A stream's write, made under the lock of its queue, is told once that is
//! let go too ([`Untold`]).
//! The body is given owned data, so an iterator of the caller is walked
//! before the gate too.
//!
//! A collection opened directly (`Collection::create`/`open`, not through a
//! `Database`) has no observer and reports nothing.

use std::sync::{Arc, OnceLock};

use crate::observer::DatabaseObserver;

use super::types::Collection;
use crate::error::Result;

/// The observer a registered collection reports to, with the name it is
/// registered under.
pub(crate) struct UpsertReporter {
    collection: String,
    observer: Arc<dyn DatabaseObserver>,
}

/// What a write did, for the observer ([`Collection::run_write`]).
#[derive(Debug, Clone, Copy)]
#[must_use = "the observer is told by the `run_write` that gets it"]
pub(crate) enum Report {
    /// A write of this many points.
    Upserted(usize),
    /// A delete of this many ids.
    Deleted(usize),
}

/// What a write that is done has to tell the observer.
#[must_use = "the observer has not been told"]
pub(crate) struct Untold {
    reporter: UpsertReporterSlot,
    report: Report,
}

/// Shared by every clone of one collection, so the registry's copy and the
/// handles it hands out report to the same observer. Set once, at
/// registration: a database's observer never changes after open.
pub(crate) type UpsertReporterSlot = Arc<OnceLock<UpsertReporter>>;

impl Collection {
    /// Wires this collection's writes to `observer` under `collection`.
    ///
    /// Called by `Database` registration only. A second call is a no-op: the
    /// slot belongs to the database that admitted the collection first.
    pub(crate) fn attach_upsert_observer(
        &self,
        collection: &str,
        observer: Arc<dyn DatabaseObserver>,
    ) {
        // Ignoring the `Err` is the documented no-op on a second attach.
        let _ = self.runtime.upsert_reporter.set(UpsertReporter {
            collection: collection.to_owned(),
            observer,
        });
    }

    /// Runs `write`, a write of this collection, in the directory gate, and
    /// tells the observer what it did once the gate is left. A write that
    /// fails is not reported; one that did its work and has an error to
    /// return with it hands that over inside `T`.
    ///
    /// Not called inside another write: the observer would run in that one's
    /// gate. `write_gate_tests.rs` reads the sources for it, and every test
    /// that observes checks it, with every lock of the collection
    /// ([`Untold::tell`]).
    ///
    /// # Errors
    ///
    /// [`Error::CollectionDropped`](crate::Error::CollectionDropped) once
    /// the collection was deleted; else `write`'s error.
    pub(crate) fn run_write<T>(&self, write: impl FnOnce() -> Result<(Report, T)>) -> Result<T> {
        let (untold, written) = self.run_untold(write)?;
        untold.tell();
        Ok(written)
    }

    /// [`Self::run_write`] for a caller that holds something the observer
    /// must not run under: it tells it once it let that go.
    ///
    /// # Errors
    ///
    /// As [`Self::run_write`].
    pub(crate) fn run_untold<T>(
        &self,
        write: impl FnOnce() -> Result<(Report, T)>,
    ) -> Result<(Untold, T)> {
        let alive = self.alive()?;
        let (report, written) = write()?;
        drop(alive);
        let reporter = Arc::clone(&self.runtime.upsert_reporter);
        Ok((Untold { reporter, report }, written))
    }
}

impl Untold {
    /// Calls the observer. A write of zero points stored nothing, a delete
    /// of none removed nothing: neither is reported.
    pub(crate) fn tell(self) {
        let Some(reporter) = self.reporter.get() else {
            return;
        };
        #[cfg(test)]
        assert_eq!(
            (
                crate::lock_audit::guards_held(),
                crate::pools::Awaited::held()
            ),
            (0, 0),
            "the observer runs with no lock and no directory gate held"
        );
        let (observer, name) = (&reporter.observer, &reporter.collection);
        match self.report {
            Report::Upserted(0) | Report::Deleted(0) => {}
            Report::Upserted(count) => observer.on_upsert(name, count),
            Report::Deleted(count) => observer.on_delete(name, count),
        }
    }
}
