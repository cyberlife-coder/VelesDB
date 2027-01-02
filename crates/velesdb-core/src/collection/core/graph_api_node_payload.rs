//! Node-payload writes for graph collections — one durability barrier per
//! call, whether the call carries one node or ten thousand (#2153).
//!
//! [`Collection::store_node_payload`] used to own the whole procedure, and
//! `AnyCollection::upsert`'s graph arm reached it in a loop. Under the default
//! [`DurabilityMode::Fsync`](crate::storage::DurabilityMode::Fsync) that cost
//! one `flush` + `sync_all` **per node**, plus an auto-snapshot check and two
//! `label_index` acquisitions each, while `Vector` and `Metadata` went through
//! `crud.rs` and paid one barrier for the whole batch. Same shape as the
//! `store_batch_async` defect fixed in #2151, one layer up.
//!
//! Rather than grow a second procedure beside the first, the single-node entry
//! point is now a batch of one. `PayloadStorage::store` and
//! `LogPayloadStorage::store_batch` both funnel into `write_all` —
//! same records, same append (`storage::append_log`), same
//! `maybe_auto_snapshot` — so a one-element batch writes byte-identical WAL and
//! pays exactly the barrier the single-node contract already promised. One
//! procedure means the label index, the property indexes and the mirror
//! invalidation cannot drift between the two paths, which is the failure mode a
//! parallel batch implementation would have introduced.

use rustc_hash::FxHashMap;
use serde_json::Value;

use super::row_reads::old_payloads;
use super::size::{HasVector, RowStores};
use crate::collection::graph::GraphSchema;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::Report;
use crate::error::Result;
use crate::expiry::{check_expiry, keeps_expiry};

use super::graph_property_index_wiring::extract_labels;

impl Collection {
    /// Stores a JSON payload for a graph node.
    ///
    /// Also maintains the label index: if the payload contains a `_labels`
    /// array, each label is indexed for O(1) lookup in `find_start_nodes()`.
    /// On update (existing node), old labels are removed before new ones
    /// are inserted.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub fn store_node_payload(&self, node_id: u64, payload: &Value) -> Result<()> {
        self.store_node_payloads(&[(node_id, payload)])
    }

    /// Stores JSON payloads for many graph nodes under **one** durability
    /// barrier, maintaining the same indexes [`Self::store_node_payload`] does.
    ///
    /// Duplicate ids resolve last-wins. That is load-bearing rather than a
    /// nicety: the un-index step below reads each node's *old* payload, and a
    /// repeated id would otherwise have the second occurrence read state the
    /// first had already replaced, leaving the first payload's label and
    /// property entries indexed against a node that no longer carries them.
    ///
    /// On a vector collection, whose rows are its vectors, a payload stored
    /// here for an id without a vector is an edge endpoint (`add_edge`
    /// requires a vector or a payload at both ends) and no row: no `SELECT`,
    /// count or enumeration reads it.
    ///
    /// # Errors
    ///
    /// Returns an error if any payload exceeds the size limit, if any label is
    /// undeclared under a strict schema, or if the write or its barrier fails.
    /// Every payload is validated before anything is written, so a rejected
    /// batch commits nothing — the prefix before the offending entry is not
    /// left behind, which is what the per-node loop did.
    pub fn store_node_payloads(&self, entries: &[(u64, &Value)]) -> Result<()> {
        self.run_write(|| self.write_node_payloads(entries))
    }

    /// The write of [`Self::store_node_payloads`].
    fn write_node_payloads(&self, entries: &[(u64, &Value)]) -> Result<(Report, ())> {
        if entries.is_empty() {
            return Ok((Report::Upserted(0), ()));
        }

        let deduped = dedup_last_wins(entries);
        self.validate_node_payload_batch(&deduped)?;
        self.write_node_payloads_as_rows(&deduped)?;
        // Bumps the write generation so any cached plan for this collection
        // is invalidated on the next query (CACHE-01). Once for the batch,
        // not once per node. A refused write did it as it was taken back.
        self.invalidate_stats_and_bump_generation();
        Ok((Report::Upserted(entries.len()), ()))
    }

    /// The write half of [`Self::store_node_payloads`], for a batch its
    /// caller has validated ([`Self::validate_node_payload_batch`]): a row
    /// write of its ids ([`Self::write_rows_whole`]) storing them
    /// ([`Self::store_node_payloads_in`]), then the histograms
    /// ([`Self::finish_node_payloads`]).
    fn write_node_payloads_as_rows(&self, entries: &[(u64, &Value)]) -> Result<()> {
        let empty = empty_payload();
        let ids = node_ids(entries, &[]);
        let written = self.write_rows_whole(
            &ids,
            || false,
            |stores| {
                let written = stores.payloads(|has_vector, storage| {
                    self.store_node_payloads_in(has_vector, storage, entries, &[], &empty)
                })?;
                self.change_node_text(stores, &written);
                Ok(written)
            },
        )?;
        self.finish_node_payloads(&written);
        Ok(())
    }

    /// Stores node payloads in `storage`, under a row write's guard — each id
    /// once, the last entry of a repeated id winning — with one barrier and an
    /// `empty` payload for each id of `create_if_absent` that stores no node
    /// (a row carrying no payload, which keeps the one stored: where no node
    /// is stored, an upsert of it creates one; it is decided under the
    /// storage guards, so a node a concurrent write creates is never
    /// overwritten). The payload mirror, then the secondary, label and range
    /// indexes, follow what storage then holds under the storage guard, as
    /// every write maintains them ([`Self::index_payload_writes`]).
    /// `has_vector` says whether an id holds a vector, which makes it a node
    /// as a payload does. BM25 follows ([`Self::change_node_text`]) once every
    /// log of the row write has accepted it.
    ///
    /// The histograms are left to [`Self::finish_node_payloads`], once the
    /// row write released its locks, and the write generation to the caller.
    ///
    /// # Errors
    ///
    /// The store's refusal, with nothing stored.
    pub(super) fn store_node_payloads_in<'v>(
        &self,
        has_vector: HasVector<'_>,
        storage: &mut crate::storage::LogPayloadStorage,
        entries: &[(u64, &'v Value)],
        create_if_absent: &[u64],
        empty: &'v Value,
    ) -> Result<NodePayloads<'v>> {
        let deduped = dedup_last_wins(entries);
        let batch = node_batch(&deduped, create_if_absent, empty, has_vector, storage);
        Ok(NodePayloads {
            write: self.store_node_batch(storage, batch)?,
            given: deduped.len(),
        })
    }

    /// The BM25 change of a node-payload write, under the row write's
    /// `text_wal` guard.
    pub(super) fn change_node_text(&self, stores: &RowStores<'_>, written: &NodePayloads<'_>) {
        let NodeBatchWrite {
            batch,
            old_payloads,
        } = &written.write;
        self.apply_payload_text(&node_writes(batch), old_payloads, |adds, removes| {
            stores.change_text_index(adds, removes);
        });
    }

    /// The end of a node-payload write ([`Self::store_node_payloads_in`]),
    /// once its row write released its locks: the histograms follow the
    /// batch. Returns the ids of `create_if_absent` the write created.
    ///
    /// LOCK ORDER: stats_io_mutex(12), with no other collection lock held.
    pub(super) fn finish_node_payloads(&self, written: &NodePayloads<'_>) -> Vec<u64> {
        let NodeBatchWrite {
            batch,
            old_payloads,
        } = &written.write;
        self.apply_payload_histograms(&node_writes(batch), old_payloads);
        batch[written.given..].iter().map(|&(id, _)| id).collect()
    }

    /// Stores `batch` — each id once — under the one barrier, and brings the
    /// secondary, label and range indexes in line with what storage then
    /// holds, under the guard the caller holds ([`Self::index_payload_writes`]).
    ///
    /// `payload_storage` is held across the whole batch, which the single
    /// write did not do between its store and its property indexing. The
    /// window it closes matters more here: with the guard dropped, another
    /// writer could store and index a newer payload for one of these nodes
    /// before this call reindexes them, and this call would then index the
    /// payload it just superseded. The old payloads are all read before any
    /// index lock is taken: the reads hit the WAL, and holding `label_index`
    /// across N of them would block its readers for the I/O.
    fn store_node_batch<'v>(
        &self,
        storage: &mut crate::storage::LogPayloadStorage,
        batch: Vec<(u64, &'v Value)>,
    ) -> Result<NodeBatchWrite<'v>> {
        let ids = batch.iter().map(|&(node_id, _)| node_id);
        let old_payloads = old_payloads(ids, storage)?;
        // The one barrier. `store_batch` applies the configured durability
        // mode once for the group, where N calls to `store` applied it N times.
        storage.store_batch(&batch)?;
        self.index_payload_writes(node_writes(&batch).into_iter(), &old_payloads);
        Ok(NodeBatchWrite {
            batch,
            old_payloads,
        })
    }

    /// Rejects the batch before any mutation, so a bad entry commits nothing.
    ///
    /// Called before `payload_storage` is acquired, and that is required rather
    /// than tidy: [`Self::payload_rules`] reads `config` (lock
    /// order 1) and `payload_storage` is order 3, so validating after the
    /// storage guard would invert the documented order to 3 -> 1.
    pub(super) fn validate_node_payload_batch(&self, deduped: &[(u64, &Value)]) -> Result<()> {
        let rules = self.payload_rules();
        deduped
            .iter()
            .try_for_each(|&(node_id, payload)| rules.check(node_id, payload))
    }

    /// What a payload written to a row of this collection passes.
    ///
    /// LOCK ORDER: config(1), released.
    pub(super) fn payload_rules(&self) -> PayloadRules {
        PayloadRules {
            max_size: self.runtime_limits().max_payload_size,
            schema: self.non_schemaless_graph_schema(),
        }
    }
}

/// What a payload passes before it is stored, read from the collection
/// before the write takes a lock ([`Collection::payload_rules`]): checked
/// under the locks of a write, it takes none.
///
/// `max_vectors_per_collection` is deliberately not among them: it caps the
/// vectors a collection stores (`enforce_vector_count`), and a payload is
/// none.
pub(super) struct PayloadRules {
    max_size: usize,
    /// A graph's schema when it is strict: every `_labels` entry must be
    /// declared in it.
    schema: Option<GraphSchema>,
}

impl PayloadRules {
    /// Refuses a payload over the limits, or one with a label a strict
    /// schema does not declare.
    ///
    /// # Errors
    ///
    /// As [`Collection::enforce_payload_limits`], and
    /// `Error::SchemaValidation` for a label.
    pub(super) fn check(&self, id: u64, payload: &Value) -> Result<()> {
        check_expiry(id, payload)?;
        self.check_kept(id, payload)
    }

    /// [`Self::check`], for the payload a change makes of the one `stored`
    /// in the row: an expiry it leaves as it is passes, whatever it holds.
    ///
    /// # Errors
    ///
    /// As [`Self::check`].
    pub(super) fn check_change(
        &self,
        id: u64,
        stored: Option<&Value>,
        payload: &Value,
    ) -> Result<()> {
        if keeps_expiry(stored, payload) {
            self.check_kept(id, payload)
        } else {
            self.check(id, payload)
        }
    }

    /// [`Self::check`], whatever the expiry.
    fn check_kept(&self, id: u64, payload: &Value) -> Result<()> {
        Collection::enforce_payload_shape(id, payload, self.max_size)?;
        let Some(schema) = &self.schema else {
            return Ok(());
        };
        extract_labels(payload)
            .iter()
            .try_for_each(|label| schema.validate_node_type(label))
    }
}

/// A node-payload write as [`Collection::store_node_payloads_in`] left it
/// under its row write's locks, for [`Collection::finish_node_payloads`].
pub(super) struct NodePayloads<'v> {
    /// What the store wrote.
    write: NodeBatchWrite<'v>,
    /// How many of `write.ids` the entries gave; the rest it created.
    given: usize,
}

/// A node batch as [`Collection::store_node_batch`] wrote it.
struct NodeBatchWrite<'v> {
    /// What the batch wrote, each id once.
    batch: Vec<(u64, &'v Value)>,
    /// Each id's payload before the batch.
    old_payloads: Vec<Option<Value>>,
}

/// Each id of `batch`, with the payload it writes.
fn node_writes<'v>(batch: &[(u64, &'v Value)]) -> Vec<(u64, Option<&'v Value>)> {
    batch
        .iter()
        .map(|&(node_id, payload)| (node_id, Some(payload)))
        .collect()
}

/// An empty JSON object: the payload a node-payload write creates a node
/// with ([`Collection::store_node_payloads_in`]).
pub(super) fn empty_payload() -> Value {
    Value::Object(serde_json::Map::new())
}

/// The ids a node-payload write names: its entries', then `create_if_absent`.
fn node_ids(entries: &[(u64, &Value)], create_if_absent: &[u64]) -> Vec<u64> {
    entries
        .iter()
        .map(|&(node_id, _)| node_id)
        .chain(create_if_absent.iter().copied())
        .collect()
}

/// The batch a node-payload write stores: `deduped`, then an `empty` payload
/// for each id of `create_if_absent` that stores no node — neither a payload
/// nor, as `has_vector` answers on a graph, a vector.
fn node_batch<'v>(
    deduped: &[(u64, &'v Value)],
    create_if_absent: &[u64],
    empty: &'v Value,
    has_vector: HasVector<'_>,
    payloads: &crate::storage::LogPayloadStorage,
) -> Vec<(u64, &'v Value)> {
    let absent = |id: u64| !has_vector(id) && !payloads.contains(id);
    let mut batch = deduped.to_vec();
    batch.extend(
        create_if_absent
            .iter()
            .filter(|&&id| absent(id))
            .map(|&id| (id, empty)),
    );
    batch
}

/// Keeps the last entry for each id, in the order those last entries appear.
///
/// Order is preserved rather than sorted so the WAL records land in the
/// caller's sequence, which keeps a batch's replay indistinguishable from the
/// equivalent run of single writes.
fn dedup_last_wins<'a>(entries: &[(u64, &'a Value)]) -> Vec<(u64, &'a Value)> {
    let mut last_index: FxHashMap<u64, usize> = FxHashMap::default();
    for (index, &(node_id, _)) in entries.iter().enumerate() {
        last_index.insert(node_id, index);
    }
    entries
        .iter()
        .enumerate()
        .filter(|(index, &(node_id, _))| last_index[&node_id] == *index)
        .map(|(_, &entry)| entry)
        .collect()
}

#[cfg(test)]
#[path = "graph_api_node_payload_tests.rs"]
mod tests;
