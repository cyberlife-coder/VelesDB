//! Graph edge WAL: append + replay for crash-durable edge mutations.
//!
//! Graph edges persist primarily via the whole-file `edge_store.bin`
//! snapshot written during `flush_secondary_indexes`. Between flushes,
//! `add_edge` / `remove_edge` / `remove_node_edges` mutations would be
//! lost on a crash. This WAL captures those mutations so they can be
//! replayed on the next collection open, on top of the loaded snapshot.
//!
//! The design mirrors the BM25 index WAL (`index/bm25_persistence_wal.rs`):
//! a separate per-collection `edges.wal` file, length-prefixed entries,
//! WAL-append-BEFORE-apply ordering, fsync per append, replay-on-open
//! AFTER loading the snapshot, and truncate-after-snapshot during flush.
//!
//! ## On-disk entry layout (length-prefixed, little-endian)
//!
//! ```text
//! Add:        [u32 body_len | 1<<31][u8 0x01][json(GraphEdge) bytes][u32 crc32]
//! Remove:     [u32 body_len | 1<<31][u8 0x02][u64 edge_id][u32 crc32]
//! RemoveNode: [u32 body_len | 1<<31][u8 0x03][u64 node_id][u32 crc32]
//! ```
//!
//! `body_len` is the byte count of the body, between the 4-byte prefix and
//! the CRC; the CRC covers the prefix and the body (`wal_framing::frame`).
//! A frame without the high bit is one an earlier version wrote, without a
//! CRC, and is read by the rule of the version that wrote it. What is a
//! torn entry, and what fails the open, is said once for the three WALs
//! (`wal_framing::replay_frames`, `STORAGE_FORMAT` "Torn tail vs mid-stream
//! corruption").
//!
//! ## Crash-safety ordering
//!
//! Callers MUST invoke `wal_append_*` BEFORE applying the corresponding
//! in-memory mutation. If the process crashes between the two, replay
//! reconstructs the mutation on next open. The WAL is fsynced on every
//! append. After a successful snapshot the WAL drops the entries the
//! snapshot holds ([`wal_keep_after`]), so the next open replays only those
//! appended since.
//!
//! ## One append at a time, and all of it or none
//!
//! Every function here that touches the file takes the collection's edge
//! WAL append lock, held (`WalTail`, `index/wal_appender.rs`): an append
//! that fails — at the write, the flush or the fsync — is cut back off the
//! file before its error is returned (`WalTail::append`), so nothing of a
//! change the caller was told had failed is replayed, and no fragment of
//! it sits in front of the next acknowledged entry.
//!
//! ## What an open cannot read
//!
//! The torn tail a crash during an append leaves, and the torn entries
//! 8.2.0 left with others behind them, are taken out of the file once they
//! are kept in `edges.wal.unreadable-<ms>` (`WalTail::keep_what_was_read`),
//! so that the next append is not written behind bytes no replay reads.

use std::io::BufWriter;
use std::path::{Path, PathBuf};

use crate::collection::graph::{ConcurrentEdgeStore, GraphEdge};
use crate::error::{Error, Result};
use crate::index::wal_appender::WalTail;
use crate::index::wal_framing::{self, WalEntries};

/// Error-message context prefix for shared framing helpers.
const CTX: &str = "Edge WAL";

const WAL_OP_ADD: u8 = 0x01;
const WAL_OP_REMOVE: u8 = 0x02;
const WAL_OP_REMOVE_NODE: u8 = 0x03;

/// WAL filename under a collection directory.
const EDGE_WAL_FILENAME: &str = "edges.wal";

/// Body length for a Remove / RemoveNode entry: `op(1)` + `id(8)`.
const ID_ENTRY_BODY_LEN: usize = 1 + 8;

/// Returns the absolute path to the edge WAL file under `dir`.
#[must_use]
pub(crate) fn wal_path_for_edges(dir: &Path) -> PathBuf {
    dir.join(EDGE_WAL_FILENAME)
}

// ---------------------------------------------------------------------------
// Append operations
// ---------------------------------------------------------------------------

/// Appends an `add_edge(edge)` mutation to the edge WAL.
///
/// Callers MUST invoke this BEFORE applying the mutation in-memory
/// (WAL-before-apply crash-safety ordering).
///
/// # Errors
///
/// Returns [`Error::Index`] if the edge cannot be serialized or the WAL
/// file cannot be opened / written / fsynced; the file is then as it was
/// (`WalTail::append`).
pub(crate) fn wal_append_add(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    edge: &GraphEdge,
) -> Result<()> {
    tail.append_to(wal_path, CTX, |w| write_add_entry(w, edge))
        .map(|_| ())
}

/// Appends multiple `add_edge` mutations to the edge WAL with a single
/// open + fsync. Used by the batch insert path. All of them are in the
/// file, or none.
///
/// # Errors
///
/// Returns [`Error::Index`] if any edge cannot be serialized or the WAL
/// file cannot be opened / written / fsynced; the file is then as it was.
pub(crate) fn wal_append_add_batch(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    edges: &[GraphEdge],
) -> Result<()> {
    if edges.is_empty() {
        return Ok(());
    }
    tail.append_to(wal_path, CTX, |w| {
        edges.iter().try_for_each(|edge| write_add_entry(w, edge))
    })
    .map(|_| ())
}

/// Serializes `edge` and writes it as an ADD entry's frame.
///
/// The body uses JSON (`serde_json`) rather than postcard: `GraphEdge`
/// properties are `serde_json::Value`, whose `Deserialize` relies on
/// `deserialize_any`, which postcard (a non-self-describing format) does
/// not support, so a postcard body with properties could not be decoded.
/// JSON is self-describing, so `Value` decodes from it, within the depth
/// `GraphEdge::ensure_persistable` enforces before the append.
fn write_add_entry(w: &mut BufWriter<std::fs::File>, edge: &GraphEdge) -> Result<()> {
    let edge_bytes = serde_json::to_vec(edge)
        .map_err(|e| Error::Index(format!("Edge WAL: serialize edge: {e}")))?;
    let mut body = Vec::with_capacity(add_entry_body_len(edge_bytes.len())? as usize);
    body.push(WAL_OP_ADD);
    body.extend_from_slice(&edge_bytes);
    write_frame(w, &body)
}

/// Writes `body` as one frame (`wal_framing::frame`).
fn write_frame(w: &mut BufWriter<std::fs::File>, body: &[u8]) -> Result<()> {
    let framed = wal_framing::frame(body).map_err(|why| Error::Index(format!("{CTX}: {why}")))?;
    wal_framing::wal_write(w, &framed, CTX)
}

/// Computes the `u32` body length for an ADD entry = `op(1)` + edge bytes.
/// Fails if the sum overflows `u32`.
fn add_entry_body_len(edge_len: usize) -> Result<u32> {
    let total = edge_len
        .checked_add(1)
        .ok_or_else(|| Error::Index("Edge WAL: add entry length overflow".to_string()))?;
    u32::try_from(total)
        .map_err(|_| Error::Index(format!("Edge WAL: add entry too large ({total} bytes)")))
}

/// Appends a `remove_edge(edge_id)` mutation to the edge WAL.
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file cannot be opened / written;
/// the file is then as it was.
pub(crate) fn wal_append_remove(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    edge_id: u64,
) -> Result<()> {
    append_id_entries(tail, wal_path, WAL_OP_REMOVE, &[edge_id]).map(drop)
}

/// Appends a `remove_node_edges(node_id)` mutation per id of `node_ids` to
/// the edge WAL, as one append with one durability barrier: all of them
/// are in the file, or none. A delete's cascade is this one append, so it
/// is never refused half way. Returns where the append began, for the
/// delete to take it back ([`wal_take_back`]) when its rows' removal then
/// fails.
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file cannot be opened / written;
/// the file is then as it was.
pub(crate) fn wal_append_remove_nodes(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    node_ids: &[u64],
) -> Result<u64> {
    append_id_entries(tail, wal_path, WAL_OP_REMOVE_NODE, node_ids)
}

/// Takes back off the edge WAL the append that began at `start` — a
/// delete's cascade whose rows' removal then failed — under the lock held
/// since that append (`WalTail::take_back`): `true` when the file is back
/// there, durably; one that cannot be cut refuses appends until it is.
pub(crate) fn wal_take_back(tail: &mut WalTail<'_>, wal_path: &Path, start: u64) -> bool {
    tail.take_back(wal_path, start, CTX)
}

/// Shared writer for the two single-`u64` opcodes (Remove / RemoveNode):
/// one entry per id, all in one append. Returns where the append began;
/// for no id, the WAL's length, nothing appended.
fn append_id_entries(tail: &mut WalTail<'_>, wal_path: &Path, op: u8, ids: &[u64]) -> Result<u64> {
    if ids.is_empty() {
        return tail.acknowledged_len(wal_path, CTX);
    }
    tail.append_to(wal_path, CTX, |w| {
        ids.iter().try_for_each(|id| {
            let mut body = Vec::with_capacity(ID_ENTRY_BODY_LEN);
            body.push(op);
            body.extend_from_slice(&id.to_le_bytes());
            write_frame(w, &body)
        })
    })
}

/// Drops from the edge WAL the entries before `covered` — the length of
/// its acknowledged entries read under `tail` when the edge snapshot that
/// now holds them was copied — and keeps those appended since: what a
/// flush does once it wrote that snapshot without holding the lock
/// (`WalTail::keep_after`). A WAL with nothing past `covered` is emptied in
/// place (`wal_framing::wal_truncate`).
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL cannot be read, emptied or replaced.
pub(crate) fn wal_keep_after(tail: &mut WalTail<'_>, wal_path: &Path, covered: u64) -> Result<()> {
    tail.keep_after(wal_path, covered, &[], CTX)
}

// ---------------------------------------------------------------------------
// Replay
// ---------------------------------------------------------------------------

/// A single decoded WAL mutation.
pub(crate) enum ReplayOp {
    /// An edge was (re)added.
    Add(GraphEdge),
    /// An edge was removed by id.
    Remove(u64),
    /// All edges around a node were removed.
    RemoveNode(u64),
}

/// Replays the edge WAL against `store`, returning how many entries it read;
/// none for a WAL that is not there (a database of before the WAL).
///
/// The replay reads the file by the rule of every WAL of a collection
/// ([`wal_framing::replay_frames`]), and takes out of it, kept beside it,
/// what it could not read (`WalTail::keep_what_was_read`): an append made
/// after this open is not written behind it. A whole frame with a CRC that
/// is no entry — an unknown opcode, a body that does not decode — fails the
/// open, naming the file and the offset, with nothing changed: the edges
/// are no index another store can rebuild, and an acknowledged edge change
/// may follow it.
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file exists but cannot be read,
/// holds a whole frame with a CRC that is no entry, or holds what could not
/// be kept and taken out.
pub(crate) fn wal_replay(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    store: &ConcurrentEdgeStore,
) -> Result<u64> {
    let data = match std::fs::read(wal_path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(Error::Index(format!("Edge WAL read: {e}"))),
    };
    let replayed = wal_framing::replay_frames(&data, 0, CTX, &mut EdgeEntries { store })
        .map_err(|corrupt| Error::Index(corrupt.describe(CTX, wal_path)))?;
    tail.keep_what_was_read(wal_path, &data, &replayed, CTX)?;
    Ok(replayed.entries)
}

/// The entries of an edge WAL, replayed into a store.
pub(crate) struct EdgeEntries<'s> {
    pub(crate) store: &'s ConcurrentEdgeStore,
}

impl WalEntries for EdgeEntries<'_> {
    type Entry<'a> = ReplayOp;

    /// An edge is a JSON object.
    fn may_be(len: usize, bytes: &[u8]) -> bool {
        match bytes {
            [WAL_OP_REMOVE | WAL_OP_REMOVE_NODE, ..] => wal_framing::id_entry_len(len),
            [] | [WAL_OP_ADD] | [WAL_OP_ADD, b'{', ..] => true,
            _ => false,
        }
    }

    fn decode(body: &[u8]) -> std::result::Result<ReplayOp, String> {
        decode_entry(body)
    }

    /// An add is JSON, which holds no byte below 0x20: no edge holds the
    /// opcode, or the length, of another.
    fn stands_out(entry: &ReplayOp) -> bool {
        matches!(entry, ReplayOp::Add(_))
    }

    fn apply(&mut self, entry: ReplayOp) {
        match entry {
            ReplayOp::Add(edge) => add_again(self.store, edge),
            ReplayOp::Remove(id) => {
                self.store.remove_edge(id);
            }
            ReplayOp::RemoveNode(id) => self.store.remove_node_edges(id),
        }
    }
}

/// Decodes a whole entry body — its opcode, then what the opcode carries —
/// into a [`ReplayOp`], or says why it is no entry.
fn decode_entry(body: &[u8]) -> std::result::Result<ReplayOp, String> {
    let Some((&op, rest)) = body.split_first() else {
        return Err("an empty body".to_owned());
    };
    match op {
        WAL_OP_ADD => serde_json::from_slice::<GraphEdge>(rest)
            .map(ReplayOp::Add)
            .map_err(|e| format!("an add entry whose edge does not decode: {e}")),
        WAL_OP_REMOVE => wal_framing::id_entry(rest).map(ReplayOp::Remove),
        WAL_OP_REMOVE_NODE => wal_framing::id_entry(rest).map(ReplayOp::RemoveNode),
        unknown => Err(format!("unknown opcode 0x{unknown:02x}")),
    }
}

/// Adds `edge`, in the place of the one that has its id.
///
/// The snapshot may already hold it: the entry then changes nothing. An
/// edge that differs was added after the one the store holds: a write
/// refuses an id that is taken, so the log has the two only when a session
/// of 8.2.0 did not read the first, behind a torn entry.
fn add_again(store: &ConcurrentEdgeStore, edge: GraphEdge) {
    let id = edge.id();
    let added = match store.add_edge(edge.clone()) {
        Err(Error::EdgeExists(_)) if store.get_edge(id).as_ref() != Some(&edge) => {
            store.remove_edge(id);
            store.add_edge(edge)
        }
        Err(Error::EdgeExists(_)) => Ok(()),
        added => added,
    };
    if let Err(e) = added {
        tracing::warn!("Edge WAL replay add failed for edge {id}: {e}");
    }
}
