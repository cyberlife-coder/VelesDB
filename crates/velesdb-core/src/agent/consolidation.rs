//! Consolidation: an old event leaves the episodic memory and becomes a fact.

use super::error::AgentMemoryError;
use super::memory::AgentMemory;
use super::memory_store::collection_result;
use super::semantic_memory::{store_free, take_back, FreeIds, NewFact};
use crate::collection::{Collection, SeenRow, Untold};
use crate::expiry::expiry_of;

/// Outcome of one consolidation pass.
pub(super) struct ConsolidationOutcome {
    /// Number of episodes migrated to semantic memory this cycle.
    pub consolidated: usize,
    /// `true` when more old episodes remained than the per-cycle cap allowed.
    pub truncated: bool,
}

/// An event as it was read, and what the fact made of it holds.
struct OldEvent {
    id: u64,
    row: SeenRow,
    description: String,
    embedding: Vec<f32>,
}

impl AgentMemory {
    /// Migrates episodic events older than `cutoff_timestamp` into semantic
    /// memory, capped at `eviction_config.max_entries_per_cycle` per call.
    ///
    /// The episodic id is *not* reused verbatim as the semantic id: the fact
    /// goes to a free id when that one is taken, so consolidation never
    /// clobbers an existing fact even when the two subsystems share a numeric
    /// id.
    pub(super) fn consolidate_old_episodes(
        &self,
        cutoff_timestamp: i64,
    ) -> Result<ConsolidationOutcome, AgentMemoryError> {
        let cap = self.eviction_config.max_entries_per_cycle;
        // Fetch one past the cap so we can tell whether more old events remain
        // than this cycle will process (the "truncated" signal).
        let old_events = self
            .episodic()
            .older_than_unchecked(cutoff_timestamp, cap.saturating_add(1))?;
        let truncated = old_events.len() > cap;
        let (mut consolidated, mut free) = (0, FreeIds::default());
        for (id, _, _) in old_events.into_iter().take(cap) {
            consolidated += usize::from(self.consolidate(id, &mut free)?);
        }
        Ok(ConsolidationOutcome {
            consolidated,
            truncated,
        })
    }

    /// Makes a fact of event `id`, with the event's expiry if it has one, and
    /// says whether it did. An event another write changed or removed
    /// meanwhile, or that a restore is replacing, is left to the next cycle.
    fn consolidate(&self, id: u64, free: &mut FreeIds) -> Result<bool, AgentMemoryError> {
        let facts = self.semantic().store.collection()?;
        let events = self.episodic().store.collection()?;
        let Some(event) = self.old_event(&events, id)? else {
            return Ok(false);
        };
        let mut untold = Vec::new();
        let moved = {
            let Some(_moving) = self.episodic().store.moves().moving() else {
                return Ok(false);
            };
            move_event(&facts, &events, event, free, &mut untold)
        };
        untold.into_iter().for_each(Untold::tell);
        collection_result(moved)
    }

    /// Event `id`. Its row is read before the description and the embedding:
    /// when it is still the same at the end, so were they.
    fn old_event(
        &self,
        events: &Collection,
        id: u64,
    ) -> Result<Option<OldEvent>, AgentMemoryError> {
        let Some(row) = collection_result(events.see_row(id))? else {
            return Ok(None);
        };
        let read = self.episodic().get_with_embedding(id)?;
        Ok(read.map(|(description, _, embedding)| OldEvent {
            id,
            row,
            description,
            embedding,
        }))
    }
}

/// Stores the fact that `event` becomes and removes the event, and says
/// whether it did. The fact is taken back when the event stays: it changed
/// meanwhile, or its removal failed. What the two collections have to tell the
/// observer goes to `untold`, a failure included.
fn move_event(
    facts: &Collection,
    events: &Collection,
    event: OldEvent,
    free: &mut FreeIds,
    untold: &mut Vec<Untold>,
) -> crate::Result<bool> {
    let fact = NewFact {
        content: &event.description,
        embedding: &event.embedding,
        expires_at: expiry_of(event.row.payload()),
    };
    let (told, fact) = store_free(facts, event.id, &fact, free)?;
    untold.push(told);
    let stays = match events.delete_seen(event.row) {
        Ok((told, removed)) => {
            untold.push(told);
            match removed {
                Ok(false) => Ok(false),
                // Gone, whatever did not follow it: the fact is what is left.
                gone => return gone,
            }
        }
        Err(refused) => Err(refused),
    };
    // The first error is the one to report.
    match take_back(facts, &fact) {
        Ok(told) => {
            untold.extend(told);
            stays
        }
        Err(error) => stays.and(Err(error)),
    }
}
