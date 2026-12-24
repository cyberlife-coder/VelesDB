//! Faults a test injects into a WAL append: of an index's (`WalTail::append`)
//! or of a store's (`storage::append_log`).
//!
//! Each is armed for one context ("Edge WAL", "BM25 WAL", "sparse WAL",
//! "vector WAL", "payload WAL"), on the calling thread, and fires once, on
//! the next append of a WAL of that context:
//!
//! - [`fail_next_write`]: the write of a store's batch puts half of it in
//!   the file and fails — what a batch the writer cannot hold leaves on a
//!   full disk.
//! - [`refuse_appends`]: every write of a batch to the logs named fails
//!   with nothing written, for as long as it is armed: a disk that is full
//!   and stays full, where a file can still be cut.
//! - [`fail_next_flush_after`]: the flush writes the first bytes of the
//!   buffered append to the file and fails — what a full disk leaves, a
//!   fragment of an entry.
//! - [`fail_next_fsync`]: the flush writes the whole append and the fsync
//!   fails — whole entries in the file, behind no durability barrier.
//!   [`fail_fsync_after`] lets a number of appends through first: what a
//!   change that appends to several WALs needs to fail at one of them.
//! - [`fail_rollbacks`]: the truncation that takes a failed append back off
//!   the file fails too — the double fault — for as long as it is armed.
//! - [`fail_next_truncate_sync`]: a truncation — a rollback's or a cut's —
//!   shortens the file and its fsync fails: the file is as it should be,
//!   and nothing says so durably.
//! - [`fail_next_cut`]: an open's truncation of the tail its replay could
//!   not read fails, once the bytes are in their quarantine file.
//! - [`fail_next_removal`]: the removal of a file an append created, in a
//!   directory that could not be synced, fails too.
//!
//! A test may also run code inside an append ([`run_once_at`]) and learn
//! that an append found the WAL's lock taken ([`on_contended`]): what a
//! test of two appends to one file needs to order them without a clock.
//!
//! Every one of them is armed through a guard (`crate::hook_guard`): it is
//! disarmed when the guard is dropped, and a fault or a hook that was to be
//! reached and was not fails the test. Each fault has one slot: arming one
//! that is armed fails the test.

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::Arc;

use crate::hook_guard::{Armed, Slot};

/// Where in an append a test's hook runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum At {
    /// The WAL's file was not found; it is not created yet.
    Creating,
    /// The length the append starts from is read; nothing is written yet.
    LengthRead,
    /// The append failed; its rollback has truncated nothing yet.
    Rollback,
}

type Hook = Box<dyn FnOnce()>;

thread_local! {
    static HOOKS: RefCell<Vec<(u64, &'static str, At, Hook)>> = const { RefCell::new(Vec::new()) };
    static ARMED: Cell<u64> = const { Cell::new(0) };
    static CONTENDED: Slot<Hook> = const { Slot::new() };
}

/// Runs `hook` once, on this thread, when its next append to a `context`
/// WAL reaches `at`.
pub(crate) fn run_once_at(context: &'static str, at: At, hook: impl FnOnce() + 'static) -> Armed {
    let id = ARMED.with(|armed| armed.replace(armed.get() + 1));
    HOOKS.with(|hooks| hooks.borrow_mut().push((id, context, at, Box::new(hook))));
    Armed::required("a point inside a WAL append", move || {
        HOOKS.with(|hooks| {
            let mut hooks = hooks.borrow_mut();
            let before = hooks.len();
            hooks.retain(|(armed, ..)| *armed != id);
            hooks.len() != before
        })
    })
}

/// The hook [`run_once_at`] armed for `context` at `at`, run.
pub(super) fn reached(context: &str, at: At) {
    let hook = HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        let armed = hooks
            .iter()
            .position(|(_, c, a, _)| *c == context && *a == at)?;
        Some(hooks.remove(armed).3)
    });
    if let Some(hook) = hook {
        hook();
    }
}

/// Runs `hook` once, on this thread, when its next append finds the WAL's
/// append lock taken, before it waits for it.
pub(crate) fn on_contended(hook: impl FnOnce() + 'static) -> Armed {
    Slot::optional(
        &CONTENDED,
        "a WAL append that finds its lock taken",
        Box::new(hook),
    )
}

/// The hook [`on_contended`] armed on this thread, run.
pub(in crate::index) fn contended() {
    let hook = CONTENDED.with(Slot::take);
    if let Some(hook) = hook {
        hook();
    }
}

#[derive(Clone, Copy)]
enum Fault {
    /// Fail the write of a batch once half of it is in the file.
    TornWrite,
    /// Fail the flush once this many bytes of the buffer are in the file.
    TornFlush(usize),
    /// Fail the fsync, the flush having written everything, of the append
    /// that follows this many successful ones.
    Fsync { after: usize },
}

/// A fault armed for the WALs of one context.
type ForContext = Slot<&'static str>;

thread_local! {
    static NEXT: Slot<(&'static str, Fault)> = const { Slot::new() };
    static ROLLBACKS: ForContext = const { Slot::new() };
    static REFUSED: Slot<&'static [&'static str]> = const { Slot::new() };
    static CUT: ForContext = const { Slot::new() };
    static TRUNCATE_SYNC: ForContext = const { Slot::new() };
    static REMOVAL: Slot<()> = const { Slot::new() };
}

/// The fault of `slot`, taken, if it is armed for `context`.
fn due(slot: &'static std::thread::LocalKey<ForContext>, context: &str) -> bool {
    slot.with(|slot| slot.take_if(|armed| *armed == context))
        .is_some()
}

/// Fails the next write of a batch to a store's `context` WAL on this
/// thread, once half of the batch reached the file.
pub(crate) fn fail_next_write(context: &'static str) -> Armed {
    let fault = (context, Fault::TornWrite);
    Slot::required(&NEXT, "a WAL write that fails", fault)
}

/// Refuses every batch written to a store's log of `contexts` on this
/// thread for as long as the guard lives.
pub(crate) fn refuse_appends(contexts: &'static [&'static str]) -> Armed {
    Slot::optional(&REFUSED, "WAL appends that are refused", contexts)
}

/// Fails the next flush of a `context` WAL on this thread, once `written`
/// bytes of the append reached the file.
pub(crate) fn fail_next_flush_after(context: &'static str, written: usize) -> Armed {
    let fault = (context, Fault::TornFlush(written));
    Slot::required(&NEXT, "a WAL flush that fails", fault)
}

/// Fails the next fsync of a `context` WAL on this thread; the append it
/// follows is whole in the file.
pub(crate) fn fail_next_fsync(context: &'static str) -> Armed {
    fail_fsync_after(context, 0)
}

/// Fails the fsync of a `context` WAL append on this thread once `appends`
/// appends of that context went through.
pub(crate) fn fail_fsync_after(context: &'static str, appends: usize) -> Armed {
    let fault = (context, Fault::Fsync { after: appends });
    Slot::required(&NEXT, "a WAL fsync that fails", fault)
}

/// Fails every rollback of a failed append to a `context` WAL on this
/// thread for as long as the guard lives: the bytes the append left stay
/// in the file. Armed beside the fault that fails the append itself. It
/// persists, which is what a test of the ways a refusal ends without a
/// rollback needs — a file that was emptied or replaced takes appends
/// while its rollbacks would still fail.
pub(crate) fn fail_rollbacks(context: &'static str) -> Armed {
    Slot::optional(&ROLLBACKS, "WAL rollbacks that fail", context)
}

/// The rollback failure [`fail_rollbacks`] keeps armed for `context`.
pub(crate) fn rollback(context: &str) -> std::io::Result<()> {
    let armed = ROLLBACKS.with(|all| all.read(|armed| *armed == context));
    if armed == Some(true) {
        return Err(std::io::Error::other("test: WAL rollback failed"));
    }
    Ok(())
}

/// Fails the fsync of the next truncation of a `context` WAL on this
/// thread, the file having been shortened.
pub(crate) fn fail_next_truncate_sync(context: &'static str) -> Armed {
    let what = "the fsync of a WAL truncation that fails";
    Slot::required(&TRUNCATE_SYNC, what, context)
}

/// The failure [`fail_next_truncate_sync`] armed for `context`, once.
pub(crate) fn truncate_sync(context: &str) -> std::io::Result<()> {
    if due(&TRUNCATE_SYNC, context) {
        return Err(std::io::Error::other("test: WAL truncation fsync failed"));
    }
    Ok(())
}

/// Fails the next cut of a `context` WAL's unreadable tail on this thread,
/// at open: the bytes are in their quarantine file and still in the WAL.
pub(crate) fn fail_next_cut(context: &'static str) -> Armed {
    Slot::required(&CUT, "the cut of a WAL's tail that fails", context)
}

/// The cut failure [`fail_next_cut`] armed for `context`, once.
pub(super) fn cut(context: &str) -> std::io::Result<()> {
    if due(&CUT, context) {
        return Err(std::io::Error::other("test: WAL cut failed"));
    }
    Ok(())
}

/// Fails, on this thread, the next removal of a WAL file whose creation
/// could not be made durable in its directory: the file stays.
pub(crate) fn fail_next_removal() -> Armed {
    let what = "the removal of a WAL file just created that fails";
    Slot::required(&REMOVAL, what, ())
}

/// The removal failure [`fail_next_removal`] armed, once.
pub(super) fn removal() -> std::io::Result<()> {
    if REMOVAL.with(Slot::take).is_some() {
        return Err(std::io::Error::other("test: WAL file removal failed"));
    }
    Ok(())
}

/// The refusal [`refuse_appends`] keeps armed for `context`, or the torn
/// write [`fail_next_write`] armed for it, once: writes
/// what the writer holds, then half of `batch` straight to the file, and
/// fails.
pub(crate) fn torn_write<W: Write>(
    w: &mut BufWriter<W>,
    batch: &[u8],
    context: &str,
) -> std::io::Result<()> {
    let refused = REFUSED.with(|all| all.read(|contexts| contexts.contains(&context)));
    if refused == Some(true) {
        return Err(std::io::Error::other("test: WAL append refused"));
    }
    let armed = NEXT.with(|next| {
        next.take_if(|(armed, fault)| *armed == context && matches!(fault, Fault::TornWrite))
    });
    if armed.is_none() {
        return Ok(());
    }
    w.flush()?;
    w.get_mut().write_all(&batch[..batch.len() / 2])?;
    Err(std::io::Error::other("test: WAL write failed"))
}

/// How much of what it holds the flush [`fail_next_flush_after`] armed for
/// `context` writes before it fails, once.
fn stops_after(context: &str) -> Option<usize> {
    let armed = NEXT.with(|next| {
        next.take_if(|(armed, fault)| *armed == context && matches!(fault, Fault::TornFlush(_)))
    });
    match armed {
        Some((_, Fault::TornFlush(written))) => Some(written),
        _ => None,
    }
}

/// The torn flush [`fail_next_flush_after`] armed for `context`, once:
/// writes the fragment straight to the file and fails.
pub(super) fn torn_flush(w: &mut BufWriter<File>, context: &str) -> std::io::Result<()> {
    let Some(written) = stops_after(context) else {
        return Ok(());
    };
    let fragment: Vec<u8> = w.buffer().iter().copied().take(written).collect();
    w.get_mut().write_all(&fragment)?;
    Err(std::io::Error::other("test: WAL flush failed"))
}

/// [`torn_flush`] of a log that keeps its writer after the failure: the
/// writer holds the bytes behind the fragment, as one whose flush stopped
/// does.
pub(crate) fn torn_kept_flush(w: &mut BufWriter<Arc<File>>, context: &str) -> std::io::Result<()> {
    let Some(written) = stops_after(context) else {
        return Ok(());
    };
    let mut file = Arc::clone(w.get_ref());
    let empty = BufWriter::with_capacity(w.capacity(), Arc::clone(&file));
    let (_, held) = std::mem::replace(w, empty).into_parts();
    let held = held.unwrap_or_else(std::io::WriterPanicked::into_inner);
    let (fragment, rest) = held.split_at(written.min(held.len()));
    file.write_all(fragment)?;
    w.write_all(rest)?;
    Err(std::io::Error::other("test: WAL flush failed"))
}

/// The fsync failure [`fail_fsync_after`] armed for `context`, once the
/// appends it lets through have passed here.
pub(crate) fn fsync(context: &str) -> std::io::Result<()> {
    let mut due = false;
    NEXT.with(|next| {
        next.step(|fault| match fault {
            (armed, Fault::Fsync { after }) if armed == context => {
                due = after == 0;
                (after > 0).then(|| (armed, Fault::Fsync { after: after - 1 }))
            }
            other => Some(other),
        });
    });
    if due {
        return Err(std::io::Error::other("test: WAL fsync failed"));
    }
    Ok(())
}
