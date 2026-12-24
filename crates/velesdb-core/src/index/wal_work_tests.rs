//! What a replay costs: the bytes it decodes and hashes and the entries it
//! walks are a few times the log's length at most, whatever an earlier
//! version left in it. Counted, not timed (`replay::work`): the log of an
//! 8.2.0 collection that took minutes to open was not torn at all.

use std::path::Path;

use super::replay::work;
use crate::collection::graph::{edge_wal, ConcurrentEdgeStore, GraphEdge};
use crate::index::bm25_persistence_wal;
use crate::index::sparse::persistence::wal_replay as sparse_replay;
use crate::index::sparse::SparseInvertedIndex;
use crate::index::wal_appender::WalAppender;

/// How many times its length a log's replay may cost: read to be judged,
/// read again to be applied, a search of twice the length, and one byte
/// counted for each entry walked and each run of entries asked for.
const TIMES: usize = 6;

/// How long the logs are, about.
const LEN: usize = 2 << 20;

/// `body` as 8.2.0 framed it.
fn legacy(body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len()).expect("test: small");
    [&len.to_le_bytes(), body].concat()
}

/// The entry of `opcode` and `id`.
fn of_id(opcode: u8, id: u64) -> Vec<u8> {
    legacy(&[&[opcode][..], &id.to_le_bytes()].concat())
}

/// The upsert of `id` with `pairs`.
fn upsert(id: u64, pairs: &[[u8; 8]]) -> Vec<u8> {
    let count = u32::try_from(pairs.len()).expect("test: small");
    let head = [&[1][..], &id.to_le_bytes(), &count.to_le_bytes()].concat();
    legacy(&[head, pairs.concat()].concat())
}

/// The add of the edge `id`, `text` its property.
fn edge(id: u64, text: &str) -> Vec<u8> {
    let properties = [("t".to_owned(), serde_json::json!(text))].into();
    let edge = GraphEdge::new(id, id, 1, "X").expect("test: an edge");
    let json = serde_json::to_vec(&edge.with_properties(properties)).expect("test: json");
    legacy(&[&[1][..], &json].concat())
}

/// The add of the text of `id`.
fn text(id: u64, text: &str) -> Vec<u8> {
    let len = u32::try_from(text.len()).expect("test: small");
    let head = [&[1][..], &id.to_le_bytes(), &len.to_le_bytes()].concat();
    legacy(&[&head, text.as_bytes()].concat())
}

/// A number per `n`, spread over 64 bits.
fn spread(n: u64) -> u64 {
    let mixed = (n + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (mixed ^ (mixed >> 31)).wrapping_mul(0xBF58_476D_1CE4_E5B9)
}

/// [`LEN`] bytes of entries, about.
fn many(entry: impl Fn(u64) -> Vec<u8>) -> Vec<Vec<u8>> {
    let mut len = 0;
    let entries = (1..).map(entry);
    entries
        .take_while(|entry| {
            len += entry.len();
            len <= LEN
        })
        .collect()
}

/// A hundred hashed terms, each with a negative weight.
fn a_hundred_terms(id: u64) -> Vec<u8> {
    let pair = |n| {
        let mut pair = spread(id * 100 + n).to_le_bytes();
        pair[7] = 0xBF;
        pair
    };
    upsert(id, &(0..100).map(pair).collect::<Vec<_>>())
}

/// Pairs that are the header of an upsert each, long, and whole by its
/// length: every other one begins inside the one before.
fn nested_headers(id: u64) -> Vec<u8> {
    let header: [[u8; 8]; 3] = [
        [0x00, 0x00, 0x00, 13, 32, 0, 0, 1],
        [0, 0, 0, 0, 0, 0, 0, 0],
        [0, 4, 0, 0, 0, 0, 0, 0],
    ];
    upsert(id, &header.repeat(100))
}

fn chinese(id: u64) -> Vec<u8> {
    let of = |n| 0x4E00 + u32::try_from(spread(id * 300 + n) % 20_000).expect("test: small");
    let text: String = (0..300).filter_map(|n| char::from_u32(of(n))).collect();
    edge(id, &text)
}

/// A text of the bytes of long entries, one inside the other.
fn nested_texts(id: u64) -> Vec<u8> {
    let inside = "\u{0}\u{10}\u{0}\u{0}\u{1}\0\0\0\0\0\0\0\0\u{73}\u{f}\0\0";
    text(id, &inside.repeat(200))
}

/// The entries of a log, whole, then with one of them torn at the start, in
/// the middle and before the last.
fn whole_and_torn(entries: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut logs = vec![entries.concat()];
    for torn in [0, entries.len() / 2, entries.len() - 2] {
        let mut entries = entries.to_vec();
        let held = entries[torn].len() * 2 / 3;
        entries[torn].truncate(held);
        logs.push(entries.concat());
    }
    logs
}

/// Fails when the replay of a log of `entries` by `open` costs more than
/// [`TIMES`] its length.
fn assert_linear(what: &str, entries: &[Vec<u8>], open: impl Fn(&Path)) {
    for (n, log) in whole_and_torn(entries).iter().enumerate() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let wal = dir.path().join("a.wal");
        std::fs::write(&wal, log).expect("test: the log");
        let done = work::of(|| open(&wal));
        assert!(
            done <= TIMES * log.len(),
            "{what}, log {n}: {done} for {} bytes, {} times",
            log.len(),
            done / log.len()
        );
    }
}

fn open_sparse(wal: &Path) {
    sparse_replay(wal, &SparseInvertedIndex::new()).expect("test: opens");
}

fn open_edges(wal: &Path) {
    let store = ConcurrentEdgeStore::new();
    let _ = edge_wal::wal_replay(&mut WalAppender::new().lock(), wal, &store).expect("test: opens");
}

fn open_texts(wal: &Path) {
    let _ =
        bm25_persistence_wal::wal_replay(&mut WalAppender::new().lock(), wal).expect("test: opens");
}

/// Fails when the replay by `open` of a log of `entries`, none torn, costs
/// more than its reading and a quarter.
fn assert_read_once(what: &str, entries: &[Vec<u8>], open: impl Fn(&Path)) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join("a.wal");
    let log = entries.concat();
    std::fs::write(&wal, &log).expect("test: the log");
    let (done, len) = (work::of(|| open(&wal)), log.len());
    assert!(done <= len + len / 4, "{what}: {done} for {len} bytes");
}

/// A log that is not torn is read once, and what 8.2.0 stored is seldom
/// walked for another entry: the cheap facts end the search at nearly every
/// offset, before anything is looked up of it.
#[test]
fn a_whole_log_costs_little_more_than_its_reading() {
    assert_read_once("rows", &many(a_hundred_terms), open_sparse);
    assert_read_once("chinese", &many(chinese), open_edges);
}

#[test]
fn the_replay_of_sparse_rows_costs_their_length() {
    assert_linear("rows", &many(a_hundred_terms), open_sparse);
    assert_linear("headers in pairs", &many(nested_headers), open_sparse);
}

#[test]
fn the_replay_of_edges_costs_their_length() {
    assert_linear("chinese", &many(chinese), open_edges);
}

#[test]
fn the_replay_of_texts_costs_their_length() {
    assert_linear("texts in texts", &many(nested_texts), open_texts);
}

#[test]
fn the_replay_of_removals_costs_their_length() {
    for (what, id) in [("small ids", None), ("spread ids", Some(()))] {
        let of = |n: u64| id.map_or(n, |()| spread(n));
        let removals: Vec<_> = (0..100_000).map(|n| of_id(2, of(n))).collect();
        assert_linear(what, &removals, open_sparse);
        assert_linear(what, &removals, open_edges);
        let behind = [vec![chinese(1)], removals].concat();
        assert_linear(what, &behind, open_edges);
    }
}
