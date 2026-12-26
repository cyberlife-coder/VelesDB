//! A fact whose payload is stored and cannot be read is not a fact without
//! one, nor a deleted one: what writes facts down, or away, says so. A walk
//! that answers a reader goes on beside it.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::storage::{FactStore, NativeStore};

const DIM: usize = 2;

/// Makes the last payload that holds `text` one that does not decode, in the
/// payload log of the facts of the store at `store`, which may be open.
pub(crate) fn damage(store: &Path, text: &str) {
    let log = store.join("_semantic_memory").join("payloads.log");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(log)
        .expect("test: log");
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).expect("test: read");
    let at = bytes
        .windows(text.len())
        .rposition(|window| window == text.as_bytes())
        .expect("test: the payload is in the log");
    file.seek(SeekFrom::Start(at as u64)).expect("test: seek");
    file.write_all(b"\x01").expect("test: damage");
}

/// Writes the snapshot a payload log takes of itself as it grows, of a store
/// that is closed: an open then finds every payload without checking the
/// records.
pub(crate) fn take_snapshot(store: &Path) {
    velesdb_core::storage::LogPayloadStorage::new(store.join("_semantic_memory"))
        .and_then(|mut payloads| payloads.create_snapshot())
        .expect("test: snapshot");
}

/// A closed store of facts 1 to 3.
fn three_facts() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let store = NativeStore::open(dir.path(), DIM).expect("test: store");
    for id in 1..=3 {
        store
            .store(id, &format!("fact number {id}"), &[1.0, 0.0])
            .expect("test: fact");
    }
    dir
}

/// The facts that read are exported, and the export does not pass for whole.
#[test]
fn an_export_names_the_fact_it_cannot_read_and_writes_the_others() {
    let dir = three_facts();
    take_snapshot(dir.path());
    damage(dir.path(), "fact number 2");

    let mut out = Vec::new();
    let refused = crate::export::export_jsonl(dir.path(), &mut out, false)
        .expect_err("test: fact 2 cannot be read");

    assert!(refused.to_string().contains("fact 2 "), "{refused}");
    let ids: Vec<u64> = String::from_utf8(out)
        .expect("test: utf8")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("test: json"))
        .filter_map(|line| line["id"].as_u64())
        .collect();
    assert_eq!(ids, [1, 3]);
}

/// An audit pages through the store: one damaged fact does not end it.
#[test]
fn a_listing_goes_on_beside_a_fact_it_cannot_read() {
    let dir = three_facts();
    let store = NativeStore::open(dir.path(), DIM).expect("test: store");
    damage(dir.path(), "fact number 2");

    let (facts, _) = store.list(None, 10).expect("test: list");

    let listed: Vec<_> = facts.iter().map(|f| (f.id, f.content.as_str())).collect();
    assert_eq!(
        listed,
        [(1, "fact number 1"), (2, ""), (3, "fact number 3")]
    );
}

/// Neither walk of a migration answers `null` for a payload it could not read.
#[test]
fn no_walk_enumerates_a_fact_it_cannot_read_as_one_without_a_payload() {
    let dir = three_facts();
    let db = velesdb_core::Database::open(dir.path()).expect("test: open");
    damage(dir.path(), "fact number 2");

    let by_query = crate::migration::enumerate_page(&db, "_semantic_memory", 10, 0);
    let by_cursor = crate::migration::scroll_page(&db, "_semantic_memory", None, 10);

    for walk in [by_query, by_cursor.map(|(facts, _)| facts)] {
        let refused = walk.expect_err("fact 2 cannot be read").to_string();
        assert!(
            refused.contains("fact 2 of `_semantic_memory`"),
            "{refused}"
        );
    }
}

/// The id of a fact that cannot be read is taken: nothing is written over it,
/// and what it holds is not answered to be `null`.
#[test]
fn a_fact_is_not_put_back_over_one_that_cannot_be_read() {
    let dir = three_facts();
    let db = velesdb_core::Database::open(dir.path()).expect("test: open");
    let (facts, _) =
        crate::migration::scroll_page(&db, "_semantic_memory", None, 10).expect("test: facts");
    let fact = facts
        .iter()
        .find(|fact| fact.id == 2)
        .expect("test: fact 2");
    damage(dir.path(), "fact number 2");

    let refused = crate::migration::reinsert(&db, "_semantic_memory", fact, &fact.source_vector)
        .expect_err("fact 2 cannot be read")
        .to_string();

    assert!(
        refused.contains("fact 2 of `_semantic_memory`"),
        "{refused}"
    );
}
