//! Faults a test injects into a WAL append (`WalTail::append`).
//!
//! Each is armed for one context ("Edge WAL", "BM25 WAL", "sparse WAL"), on
//! the calling thread, and fires once, on the next append of a WAL of that
//! context:
//!
//! - [`fail_next_flush_after`]: the flush writes the first bytes of the
//!   buffered append to the file and fails — what a full disk leaves, a
//!   fragment of an entry.
//! - [`fail_next_fsync`]: the flush writes the whole append and the fsync
//!   fails — whole entries in the file, behind no durability barrier.
//!   [`fail_fsync_after`] lets a number of appends through first: what a
//!   change that appends to several WALs needs to fail at one of them.
//! - [`fail_next_rollback`]: the truncation that takes a failed append back
//!   off the file fails too — the double fault. [`fail_rollbacks`] fails
//!   every one while it is armed.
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
use std::io::{BufWriter, Write};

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
    static ROLLBACK: ForContext = const { Slot::new() };
    static ROLLBACKS: ForContext = const { Slot::new() };
    static CUT: ForContext = const { Slot::new() };
    static TRUNCATE_SYNC: ForContext = const { Slot::new() };
    static REMOVAL: Slot<()> = const { Slot::new() };
}

/// The fault of `slot`, taken, if it is armed for `context`.
fn due(slot: &'static std::thread::LocalKey<ForContext>, context: &str) -> bool {
    slot.with(|slot| slot.take_if(|armed| *armed == context))
        .is_some()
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

/// Fails the next rollback of a failed append to a `context` WAL on this
/// thread: the bytes the append left stay in the file. Armed beside the
/// fault that fails the append itself.
pub(crate) fn fail_next_rollback(context: &'static str) -> Armed {
    Slot::required(&ROLLBACK, "a WAL rollback that fails", context)
}

/// Fails every rollback of a `context` WAL on this thread for as long as
/// the guard lives: a fault that persists. What a test of the ways a
/// refusal ends without a rollback needs — a file that was emptied or
/// replaced takes appends while its rollbacks would still fail.
pub(crate) fn fail_rollbacks(context: &'static str) -> Armed {
    Slot::optional(&ROLLBACKS, "WAL rollbacks that fail", context)
}

/// The rollback failure [`fail_next_rollback`] armed for `context`, once,
/// or the one [`fail_rollbacks`] keeps armed.
pub(super) fn rollback(context: &str) -> std::io::Result<()> {
    let lasting = ROLLBACKS.with(|all| all.read(|armed| *armed == context));
    if due(&ROLLBACK, context) || lasting == Some(true) {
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
pub(super) fn truncate_sync(context: &str) -> std::io::Result<()> {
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

/// The torn flush [`fail_next_flush_after`] armed for `context`, once:
/// writes the fragment straight to the file and fails.
pub(super) fn torn_flush(w: &mut BufWriter<std::fs::File>, context: &str) -> std::io::Result<()> {
    let armed = NEXT.with(|next| {
        next.take_if(|(armed, fault)| *armed == context && matches!(fault, Fault::TornFlush(_)))
    });
    let Some((_, Fault::TornFlush(written))) = armed else {
        return Ok(());
    };
    let fragment: Vec<u8> = w.buffer().iter().copied().take(written).collect();
    w.get_mut().write_all(&fragment)?;
    Err(std::io::Error::other("test: WAL flush failed"))
}

/// The fsync failure [`fail_fsync_after`] armed for `context`, once the
/// appends it lets through have passed here.
pub(super) fn fsync(context: &str) -> std::io::Result<()> {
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
