//! What was written while a vector read ran, and what the read makes of it.
//!
//! A read asks the index, then takes the rows from storage. A row written in
//! between, or by a write still running, is another one in storage than the
//! one the index found: its score is that of its old vector. And a row the
//! index moves to a new node during the walk is not found at all: the walk
//! passed its old node, which names no row any more, and never saw the new
//! one. So a read notes where it starts among the writes ([`WritesSeen`]),
//! and under the storage guards it takes its rows from it brings them in
//! line ([`Collection::bring_current`]):
//!
//! - a row the index found and a write since, or one still running, stored
//!   is scored on what storage holds;
//! - a row the index moved since is added, scored the same way;
//! - a row found twice, at its old node and its new one, is kept once.
//!
//! The stores and the index name what changed in a log of bounded length
//! ([`crate::storage::ChangeLog`]). A read during which more was stored than
//! the log keeps scores on storage every row it found. One during which more
//! was moved cannot tell what it misses: it asks the index again, at most
//! [`RESTARTS`] times, then scans what it can match exactly (`live_exact.rs`).

use std::sync::Arc;

use rustc_hash::FxHashSet;

use super::pending::{Merged, PendingSnapshot};
use crate::collection::types::Collection;
use crate::error::Result;
use crate::scored_result::ScoredResult;
use crate::storage::answer_reads::vector_ref_of;
use crate::storage::MmapStorage;

/// How many times a read starts over because more was written while it ran
/// than a change log keeps.
pub(super) const RESTARTS: u32 = 2;

/// Where a read starts among the writes of the vector store and the index.
#[derive(Clone, Debug, Default)]
pub(crate) struct WritesSeen {
    stored: u64,
    moved: u64,
    /// The ids of the writes running then, a sorted list each.
    storing: Vec<Arc<[u64]>>,
}

impl WritesSeen {
    /// Whether the log of `vectors` still names every id stored since.
    pub(super) fn names_stored(&self, vectors: &MmapStorage) -> bool {
        vectors.changes().changed_since(self.stored).is_some()
    }

    /// Whether `vectors` stored an id since; it may have stored any when its
    /// log no longer names them all.
    pub(super) fn stored_since(&self, vectors: &MmapStorage) -> impl Fn(u64) -> bool {
        let stored = vectors.changes().changed_since(self.stored);
        let stored = stored.map(FxHashSet::from_iter);
        move |id| stored.as_ref().is_none_or(|ids| ids.contains(&id))
    }
}

/// The rows written since a [`WritesSeen`], or by a write running then.
pub(super) struct Rewritten {
    /// The ids stored since, `None` when the log no longer names them all.
    stored: Option<FxHashSet<u64>>,
    /// The ids the index moved to another node since, `None` likewise.
    moved: Option<FxHashSet<u64>>,
    storing: Vec<Arc<[u64]>>,
}

impl Rewritten {
    /// Whether nothing was written.
    fn is_empty(&self) -> bool {
        let none = |ids: &Option<FxHashSet<u64>>| ids.as_ref().is_some_and(FxHashSet::is_empty);
        self.storing.is_empty() && none(&self.stored) && none(&self.moved)
    }

    /// Whether every id the index moved is named.
    fn names_moved(&self) -> bool {
        self.moved.is_some()
    }

    /// Whether the index may have scored `id` on another vector than the one
    /// storage holds; every id when a change is not named.
    pub(super) fn holds(&self, id: u64) -> bool {
        let in_log =
            |ids: &Option<FxHashSet<u64>>| ids.as_ref().is_none_or(|ids| ids.contains(&id));
        in_log(&self.stored)
            || in_log(&self.moved)
            || self
                .storing
                .iter()
                .any(|ids| ids.binary_search(&id).is_ok())
    }
}

/// What [`Collection::bring_current`] made of a read's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Current {
    /// Each row has the score of the vector storage holds, and none the index
    /// moved is missing.
    Settled,
    /// The same scores, but the index moved more rows than its log names: one
    /// of them may be missing.
    MayLack,
}

impl Collection {
    /// Where a read starts among the writes. Taken before the queues of
    /// unindexed points are read, and before the index is
    /// ([`Collection::snapshot_pending`]): what a write did before is in the
    /// index, in a queue or in `storing`.
    ///
    /// LOCK ORDER: vector_storage(2), read, released; then the leaf locks of
    /// the index's moves and of the running writes, one after the other.
    pub(super) fn writes_seen(&self) -> WritesSeen {
        let stored = self.storage.vector_storage.read().changes().revision();
        WritesSeen {
            stored,
            moved: self.storage.index.moves(),
            storing: self.storage.storing.now(),
        }
    }

    /// The rows written since `seen`, as `vectors` and the index hold them.
    pub(super) fn rewritten_since(&self, seen: &WritesSeen, vectors: &MmapStorage) -> Rewritten {
        let set = |ids: Vec<u64>| ids.into_iter().collect();
        Rewritten {
            stored: vectors.changes().changed_since(seen.stored).map(set),
            moved: self.storage.index.moved_since(seen.moved).map(set),
            storing: seen.storing.clone(),
        }
    }

    /// Brings `candidates` in line with what `vectors` holds, under the guard
    /// their rows are taken from it (module doc). `admits` says which rows
    /// the index search was restricted to.
    pub(super) fn bring_current(
        &self,
        candidates: &mut Merged,
        query: &[f32],
        admits: impl Fn(u64) -> bool,
        vectors: &MmapStorage,
    ) -> Result<Current> {
        let Some(seen) = &candidates.seen else {
            return Ok(Current::Settled);
        };
        let rewritten = self.rewritten_since(seen, vectors);
        if rewritten.is_empty() {
            return Ok(Current::Settled);
        }
        let mut found = FxHashSet::default();
        candidates.rows.retain(|row| found.insert(row.id));
        let is_missing = |&id: &u64| !found.contains(&id) && admits(id);
        let missing = rewritten.moved.iter().flatten().copied().filter(is_missing);
        let missing: Vec<u64> = missing.collect();
        self.rescore(candidates, &rewritten, query, vectors)?;
        self.add_rows(candidates, &missing, query, vectors)?;
        Ok(if rewritten.names_moved() {
            Current::Settled
        } else {
            Current::MayLack
        })
    }

    /// Scores on what `vectors` holds each of `candidates` that `rewritten`
    /// holds.
    fn rescore(
        &self,
        candidates: &mut Merged,
        rewritten: &Rewritten,
        query: &[f32],
        vectors: &MmapStorage,
    ) -> Result<()> {
        for row in &mut candidates.rows {
            if rewritten.holds(row.id) {
                candidates.rewritten.insert(row.id);
                let stored = self.stored_score(query, row.id, vectors)?;
                row.score = stored.unwrap_or(row.score);
            }
        }
        Ok(())
    }

    /// Adds to `candidates` those of `ids` that `vectors` holds, scored on it.
    fn add_rows(
        &self,
        candidates: &mut Merged,
        ids: &[u64],
        query: &[f32],
        vectors: &MmapStorage,
    ) -> Result<()> {
        for &id in ids {
            if let Some(score) = self.stored_score(query, id, vectors)? {
                candidates.rewritten.insert(id);
                candidates.rows.push(ScoredResult::new(id, score));
            }
        }
        Ok(())
    }

    /// The score of the vector `vectors` holds for `id`, in the form the
    /// index stores it ([`crate::index::hnsw::HnswIndex::score_as_stored`]):
    /// the score the index's search gives the row once it is indexed. `None`
    /// when it holds none, or one of another dimension than `query`.
    ///
    /// # Errors
    ///
    /// That of a vector that is there and cannot be read.
    pub(super) fn stored_score(
        &self,
        query: &[f32],
        id: u64,
        vectors: &MmapStorage,
    ) -> Result<Option<f32>> {
        let index = &self.storage.index;
        let score = |vector: &[f32]| {
            (vector.len() == query.len()).then(|| index.score_as_stored(query, vector))
        };
        let Some(stored) = vector_ref_of(vectors, id)? else {
            return Ok(None);
        };
        Ok(score(stored.as_slice()?))
    }

    /// Whether what the index says of `id` may not be what storage holds:
    /// it was unindexed at `snapshot`, or written since. Asked once the index
    /// was read, for rows scored on their stored vector before.
    ///
    /// LOCK ORDER: vector_storage(2), read, released.
    pub(super) fn unsettled_since(&self, snapshot: &PendingSnapshot) -> impl Fn(u64) -> bool {
        let rewritten = {
            let vectors = self.storage.vector_storage.read();
            self.rewritten_since(snapshot.seen(), &vectors)
        };
        let snapshot = snapshot.clone();
        move |id| snapshot.holds(id) || rewritten.holds(id)
    }
}
