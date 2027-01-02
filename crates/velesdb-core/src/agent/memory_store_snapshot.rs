//! A memory store written down, and written back: its rows, those a TTL
//! expired and no sweep removed yet included, and the relations between them.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::agent::error::AgentMemoryError;
use crate::collection::graph::GraphEdge;
use crate::collection::Collection;
use crate::expiry::drop_what_is_no_expiry;
use crate::Point;

use super::{attach_expiry, collection_result, MemoryStore};

/// What a snapshot holds of one memory. The first ones were a bare array of
/// points, without the edges, and are still read.
#[derive(serde::Serialize, serde::Deserialize)]
struct MemorySnapshot {
    points: Vec<Point>,
    #[serde(default)]
    edges: Vec<GraphEdge>,
}

impl MemorySnapshot {
    fn parse(data: &[u8]) -> Result<Self, AgentMemoryError> {
        serde_json::from_slice(data)
            .or_else(|_| {
                serde_json::from_slice::<Vec<Point>>(data).map(|points| Self {
                    points,
                    edges: Vec::new(),
                })
            })
            .map_err(|e| AgentMemoryError::IoError(e.to_string()))
    }

    /// Leaves out the relations of a row that is not in the snapshot.
    fn drop_dangling_edges(&mut self) {
        let ids: FxHashSet<u64> = self.points.iter().map(|point| point.id).collect();
        self.edges
            .retain(|edge| ids.contains(&edge.source()) && ids.contains(&edge.target()));
    }

    /// Refuses what `collection` would refuse when it is written.
    fn check(&self, collection: &Collection) -> crate::Result<()> {
        collection.check_replacing_rows(&self.points)?;
        self.edges
            .iter()
            .try_for_each(GraphEdge::ensure_persistable)
    }
}

/// A section of a snapshot its collection takes, to be written.
pub(in crate::agent) struct Section {
    collection: Collection,
    snapshot: MemorySnapshot,
}

impl Section {
    /// Makes the memory what the section holds, and nothing else. Its entries
    /// are written first, in one write, and the others removed then. The
    /// caller holds the turn of a restore (`EventMoves::restoring`).
    ///
    /// # Errors
    ///
    /// `CollectionError` when the disk fails. Writing the section again
    /// finishes what it left.
    pub(in crate::agent) fn write(self) -> Result<(), AgentMemoryError> {
        collection_result(replace_all(&self.collection, self.snapshot))
    }
}

impl MemoryStore {
    /// The bytes [`Self::restore`] takes.
    ///
    /// # Errors
    ///
    /// Those of [`Self::to_serialize`] and [`rows_of`]; `RestoreUnderWay`.
    pub(in crate::agent) fn serialize(&self) -> Result<Vec<u8>, AgentMemoryError> {
        let rows = self.to_serialize()?;
        let _still = self.moves().still()?;
        rows_of(&rows)
    }

    /// The collection, for a snapshot of it the gate allows.
    pub(in crate::agent) fn to_serialize(&self) -> Result<Collection, AgentMemoryError> {
        self.select("memory serialization")
    }

    /// Makes the memory what `data` holds ([`Self::section`],
    /// [`Section::write`]).
    ///
    /// # Errors
    ///
    /// Theirs; `RestoreUnderWay`.
    pub(in crate::agent) fn restore(&self, data: &[u8]) -> Result<(), AgentMemoryError> {
        let section = self.section(data, &FxHashMap::default())?;
        let _restoring = self.moves().restoring()?;
        section.map_or(Ok(()), Section::write)
    }

    /// What `data` holds, to be written; `None` for no data. A memory of
    /// `expiries` gets the expiry given there.
    ///
    /// # Errors
    ///
    /// `IoError` for bytes that are no snapshot, `CollectionError` for an
    /// entry the collection refuses.
    pub(in crate::agent) fn section(
        &self,
        data: &[u8],
        expiries: &FxHashMap<u64, u64>,
    ) -> Result<Option<Section>, AgentMemoryError> {
        if data.is_empty() {
            return Ok(None);
        }
        let mut snapshot = MemorySnapshot::parse(data)?;
        for point in &mut snapshot.points {
            if let Some(payload) = point.payload.as_mut() {
                drop_what_is_no_expiry(payload);
                attach_expiry(payload, expiries.get(&point.id).copied());
            }
        }
        snapshot.drop_dangling_edges();
        let collection = self.collection()?;
        collection_result(snapshot.check(&collection))?;
        Ok(Some(Section {
            collection,
            snapshot,
        }))
    }
}

/// The bytes of a section: the rows of `collection` and the relations between
/// them.
///
/// # Errors
///
/// `CollectionError` for a payload that cannot be read: the snapshot would
/// hold its memory without it.
pub(in crate::agent) fn rows_of(collection: &Collection) -> Result<Vec<u8>, AgentMemoryError> {
    let points = collection_result(collection.try_get_raw(&collection.all_ids()))?;
    let points = points.into_iter().flatten().collect();
    let edges = collection.get_all_edges();
    let mut snapshot = MemorySnapshot { points, edges };
    snapshot.drop_dangling_edges();
    serde_json::to_vec(&snapshot).map_err(|e| AgentMemoryError::IoError(e.to_string()))
}

/// Makes the rows and the edges of `collection` those of `snapshot`.
fn replace_all(collection: &Collection, snapshot: MemorySnapshot) -> crate::Result<()> {
    let MemorySnapshot { points, edges } = snapshot;
    collection.replace_rows(&points)?;
    restore_edges(collection, edges)
}

/// Makes `edges` the edges of `collection`: one that is there as it should be
/// is not written again. One whose end another view removed since the rows were
/// written goes with it.
fn restore_edges(collection: &Collection, edges: Vec<GraphEdge>) -> crate::Result<()> {
    let mut missing: FxHashMap<u64, GraphEdge> =
        edges.into_iter().map(|edge| (edge.id(), edge)).collect();
    for stored in collection.get_all_edges() {
        if missing.get(&stored.id()) == Some(&stored) {
            missing.remove(&stored.id());
        } else {
            collection.try_remove_edge(stored.id())?;
        }
    }
    let missing = missing.into_values().collect();
    collection.add_edges_between_nodes(missing).map(drop)
}
