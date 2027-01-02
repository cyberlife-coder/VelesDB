//! A test's hooks into a write: each runs a closure on the thread that set
//! it, once, at a point a concurrent operation must not slip into.
//!
//! - [`pause_before_text_wal`]: a row write, a BM25 change or a delete about
//!   to take `text_wal` shared — what it must not hold while it waits there,
//!   and the window another write enters after a write read its rows
//!   (`collection/core/row_changes.rs`).
//! - [`pause_after_text_wal`]: a BM25 change between its WAL append and its
//!   in-memory apply — the window a BM25 snapshot must not fall into
//!   (`Collection::change_text_index`).
//! - [`pause_after_node_membership`]: a write holding the node locks of its
//!   ids, before it writes — one of payloads alone once it read which of
//!   them hold a vector, or, on a vector collection, before it does — the
//!   window no write changing that membership may enter
//!   (`collection/core/size.rs`).
//! - [`pause_between_row_stores`]: a row write — an upsert, bulk or not —
//!   once its payloads are stored and before its vectors are, both stores'
//!   guards held: no read or write may see that moment (`RowStores::both`).
//! - [`pause_after_row_stores`]: the same write once it stored its sparse
//!   vectors too and released those guards, before its BM25 change.
//! - [`pause_after_row_write`]: a row write — an upsert, bulk or not — once
//!   it released its storage guards and before the work that follows them:
//!   the window a reader must find every index derived from the payloads
//!   already in line with what the guards held.
//! - [`pause_after_delete_stores`]: a delete once it removed its rows and
//!   released its storage guards — from here on a write may store one of
//!   its ids again, and what the delete still does must not undo that
//!   write (`Collection::delete_counted`).
//! - [`refuse_next_placement`]: fails the placement of a bulk write's
//!   vectors in the graph's arena, once its stores hold the points
//!   (`Collection::upsert_bulk`).
//! - [`pause_after_placement`]: a bulk write once its vectors are placed in
//!   the graph's arena and mapped there, before its ids are queued to be
//!   linked: a search of that moment must find them
//!   (`Collection::place_and_queue`).
//! - [`pause_after_index_visible`]: a secondary index a `CREATE INDEX` builds,
//!   once readers can see it — what they read there must be every row's.
//!
//! Each is armed through a guard (`crate::hook_guard`): the hook is disarmed
//! when the guard is dropped, and a test whose operation never reached the
//! point fails there.

use std::sync::atomic::Ordering;

use crate::collection::types::Collection;
use crate::hook_guard::{Armed, Slot};

type Pause = Slot<Box<dyn FnOnce()>>;

thread_local! {
    static BEFORE_TEXT_WAL: Pause = const { Slot::new() };
    static AFTER_TEXT_WAL: Pause = const { Slot::new() };
    static AFTER_NODE_MEMBERSHIP: Pause = const { Slot::new() };
    static BETWEEN_ROW_STORES: Pause = const { Slot::new() };
    static AFTER_ROW_STORES: Pause = const { Slot::new() };
    static AFTER_ROW_WRITE: Pause = const { Slot::new() };
    static AFTER_INDEX_VISIBLE: Pause = const { Slot::new() };
    static AFTER_DELETE_STORES: Pause = const { Slot::new() };
    static AFTER_PLACEMENT: Pause = const { Slot::new() };
    static REFUSED_PLACEMENT: Slot<()> = const { Slot::new() };
}

fn arm(
    hook: &'static std::thread::LocalKey<Pause>,
    what: &'static str,
    pause: impl FnOnce() + 'static,
) -> Armed {
    Slot::required(hook, what, Box::new(pause))
}

fn fire(hook: &'static std::thread::LocalKey<Pause>) {
    let pause = hook.with(Slot::take);
    if let Some(pause) = pause {
        pause();
    }
}

/// Runs `pause` in the next BM25 change or delete this thread makes, just
/// before it takes `text_wal` shared.
pub(crate) fn pause_before_text_wal(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &BEFORE_TEXT_WAL,
        "a BM25 change or delete about to take text_wal",
        pause,
    )
}

/// Runs the closure [`pause_before_text_wal`] set on this thread, once.
pub(crate) fn before_text_wal() {
    fire(&BEFORE_TEXT_WAL);
}

/// Runs `pause` in the next BM25 change this thread makes, once its WAL
/// append returned and before its in-memory apply.
pub(crate) fn pause_after_text_wal(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &AFTER_TEXT_WAL,
        "a BM25 change between its WAL append and its apply",
        pause,
    )
}

/// Runs the closure [`pause_after_text_wal`] set on this thread, once.
pub(crate) fn after_text_wal() {
    fire(&AFTER_TEXT_WAL);
}

/// Runs `pause` in the next write on this thread that takes node locks,
/// once it holds them: a write of payloads alone once it read which of its
/// ids hold a vector, or, on a vector collection, before it does.
pub(crate) fn pause_after_node_membership(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &AFTER_NODE_MEMBERSHIP,
        "a write holding the node locks of its ids",
        pause,
    )
}

/// Runs the closure [`pause_after_node_membership`] set on this thread, once.
pub(crate) fn after_node_membership() {
    fire(&AFTER_NODE_MEMBERSHIP);
}

/// Runs `pause` in the next row write on this thread, once it stored its
/// payloads and before it stores its vectors.
pub(crate) fn pause_between_row_stores(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &BETWEEN_ROW_STORES,
        "a row write between its payloads and its vectors",
        pause,
    )
}

/// Runs the closure [`pause_between_row_stores`] set on this thread, once.
pub(crate) fn between_row_stores() {
    fire(&BETWEEN_ROW_STORES);
}

/// Runs `pause` in the next row write on this thread, once it stored its
/// rows, sparse vectors included, and released their guards, before its BM25
/// change.
pub(crate) fn pause_after_row_stores(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &AFTER_ROW_STORES,
        "a row write between its rows and its BM25 change",
        pause,
    )
}

/// Runs the closure [`pause_after_row_stores`] set on this thread, once.
pub(crate) fn after_row_stores() {
    fire(&AFTER_ROW_STORES);
}

/// Runs `pause` in the next row write on this thread, once it released its
/// storage guards.
pub(crate) fn pause_after_row_write(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &AFTER_ROW_WRITE,
        "a row write that released its storage guards",
        pause,
    )
}

/// Runs the closure [`pause_after_row_write`] set on this thread, once.
pub(crate) fn after_row_write() {
    fire(&AFTER_ROW_WRITE);
}

/// Runs `pause` in the next delete on this thread, once it removed its rows
/// and released its storage guards.
pub(crate) fn pause_after_delete_stores(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &AFTER_DELETE_STORES,
        "a delete that released its storage guards",
        pause,
    )
}

/// Runs the closure [`pause_after_delete_stores`] set on this thread, once.
pub(crate) fn after_delete_stores() {
    fire(&AFTER_DELETE_STORES);
}

/// Runs `pause` in the next bulk write on this thread that places its
/// vectors in the graph's arena, before it queues them.
pub(crate) fn pause_after_placement(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &AFTER_PLACEMENT,
        "a bulk write that placed its vectors",
        pause,
    )
}

/// Runs the closure [`pause_after_placement`] set on this thread, once.
pub(crate) fn after_placement() {
    fire(&AFTER_PLACEMENT);
}

/// Fails the next placement of a bulk write's vectors on this thread, as an
/// arena that cannot grow does.
pub(crate) fn refuse_next_placement() -> Armed {
    Slot::required(&REFUSED_PLACEMENT, "a bulk write's placement", ())
}

/// What `place` returns, or — without running it — the failure
/// [`refuse_next_placement`] set on this thread.
pub(crate) fn placement<T>(
    place: impl FnOnce() -> crate::error::Result<T>,
) -> crate::error::Result<T> {
    if REFUSED_PLACEMENT.with(Slot::take).is_some() {
        return Err(crate::error::Error::AllocationFailed(
            "test: the arena cannot grow".to_owned(),
        ));
    }
    place()
}

/// Runs `pause` in the next secondary index this thread builds, once readers
/// can see it.
pub(crate) fn pause_after_index_visible(pause: impl FnOnce() + 'static) -> Armed {
    arm(
        &AFTER_INDEX_VISIBLE,
        "a secondary index readers can see",
        pause,
    )
}

/// Runs the closure [`pause_after_index_visible`] set on this thread, once.
pub(crate) fn after_index_visible() {
    fire(&AFTER_INDEX_VISIBLE);
}

/// How many vectors `collection` has stored and how many it has given its
/// vector index since the index was saved.
pub(crate) fn vector_work(collection: &Collection) -> (u64, u64) {
    let stored = collection
        .storage
        .vector_storage
        .read()
        .changes()
        .revision();
    let indexed = &collection.generations.inserts_since_last_hnsw_save;
    (stored, indexed.load(Ordering::Relaxed))
}
