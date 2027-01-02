//! A memory store written down, and written back: its rows, those a TTL
//! expired and no sweep removed yet included, and the relations between them.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::agent::error::AgentMemoryError;
use crate::collection::graph::GraphEdge;
use crate::collection::Collection;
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
}

impl MemoryStore {
    /// The bytes [`Self::restore`] takes.
    ///
    /// # Errors
    ///
    /// The refusal of the read gate, and `CollectionError` for a payload that
    /// cannot be read: the snapshot would hold its memory without it.
    pub(in crate::agent) fn serialize(&self) -> Result<Vec<u8>, AgentMemoryError> {
        let collection = self.select("memory serialization")?;
        let points = collection_result(collection.try_get_raw(&collection.all_ids()))?;
        let points: Vec<Point> = points.into_iter().flatten().collect();
        let ids: FxHashSet<u64> = points.iter().map(|point| point.id).collect();
        let mut edges = collection.get_all_edges();
        edges.retain(|edge| ids.contains(&edge.source()) && ids.contains(&edge.target()));
        serde_json::to_vec(&MemorySnapshot { points, edges })
            .map_err(|e| AgentMemoryError::IoError(e.to_string()))
    }

    /// Makes the memory what `data` holds, and nothing else; no data changes
    /// nothing. A memory of `expiries` gets the expiry given there.
    ///
    /// The memories of the snapshot are written first, in one write, and the
    /// others removed then: refused, it leaves the memory as it was.
    ///
    /// # Errors
    ///
    /// `IoError` for bytes that are no snapshot, `CollectionError` for a
    /// write the collection refuses.
    pub(in crate::agent) fn restore(
        &self,
        data: &[u8],
        expiries: &FxHashMap<u64, u64>,
    ) -> Result<(), AgentMemoryError> {
        if data.is_empty() {
            return Ok(());
        }
        let mut snapshot = MemorySnapshot::parse(data)?;
        for point in &mut snapshot.points {
            if let Some(payload) = point.payload.as_mut() {
                attach_expiry(payload, expiries.get(&point.id).copied());
            }
        }
        let collection = self.collection()?;
        collection_result(replace_all(&collection, snapshot))
    }
}

/// Makes the rows and the edges of `collection` those of `snapshot`.
fn replace_all(collection: &Collection, snapshot: MemorySnapshot) -> crate::Result<()> {
    let MemorySnapshot { points, edges } = snapshot;
    let kept: FxHashSet<u64> = points.iter().map(|point| point.id).collect();
    collection.upsert(points)?;
    // Every stored id, a payload without a row included.
    let mut others = collection.stored_ids();
    others.retain(|id| !kept.contains(id));
    if !others.is_empty() {
        collection.delete(&others)?;
    }
    restore_edges(collection, edges)
}

/// Makes `edges` the edges of `collection`: one that is there as it should be
/// is not written again.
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
    collection.add_edges_batch(missing).map(drop)
}
