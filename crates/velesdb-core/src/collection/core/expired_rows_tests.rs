use serde_json::json;

use super::*;
use crate::storage::presence::fault::payloads_read;
use crate::storage::PayloadStorage;
use crate::test_fixtures::fixtures::{make_point_with_payload, setup_collection};

/// Rows `0..n`, those of `expired` expired, the others in 1,000 years.
fn rows(n: u64, expired: impl Fn(u64) -> bool) -> (tempfile::TempDir, Collection) {
    let (dir, collection) = setup_collection(4);
    let later = now_unix_secs() + 31_536_000_000;
    let points = (0..n).map(|id| {
        let expiry = if expired(id) { 1_000 } else { later };
        let payload = json!({ EXPIRES_AT_KEY: expiry });
        make_point_with_payload(id, vec![1.0, 0.0, 0.0, 0.0], payload)
    });
    collection.upsert(points).expect("test: rows");
    collection
        .index_in_memory(&[EXPIRES_AT_KEY])
        .expect("test: an index");
    (dir, collection)
}

#[test]
fn a_sweep_removes_the_expired_rows_only() {
    // More than one write removes.
    let (_dir, collection) = rows(3_000, |id| id % 2 == 0);
    assert_eq!(collection.live_size().expect("test"), 1_500);
    assert_eq!(collection.delete_expired().expect("test"), 1_500);
    let left: Vec<u64> = (0..3_000).filter(|id| id % 2 == 1).collect();
    assert_eq!(collection.stored_ids(), left);
    assert_eq!(collection.live_size().expect("test"), 1_500);
    assert_eq!(collection.delete_expired().expect("test"), 0);
}

/// Asked before every relation read and by every sweep: with nothing expired,
/// no row is read for it.
#[test]
fn asking_for_expired_rows_reads_none_when_there_is_none() {
    let (_dir, collection) = rows(500, |_| false);
    let ids: Vec<u64> = (0..500).collect();
    let before = payloads_read();
    assert!(collection.expired_among(&ids).expect("test").is_empty());
    assert_eq!(collection.delete_expired().expect("test"), 0);
    assert_eq!(collection.live_size().expect("test"), 500);
    assert_eq!(payloads_read(), before);
}

#[test]
fn the_expired_among_some_rows_are_theirs() {
    let (_dir, collection) = rows(20, |id| id < 10);
    let expired = collection.expired_among(&[3, 12, 9, 99]).expect("test");
    assert_eq!(expired, FxHashSet::from_iter([3, 9]));
}

#[test]
fn a_collection_without_an_index_counts_its_live_rows() {
    let (_dir, collection) = rows(20, |id| id < 10);
    assert!(collection.drop_secondary_index(EXPIRES_AT_KEY));
    assert_eq!(collection.live_size().expect("test"), 10);
    assert!(collection.has_secondary_index(EXPIRES_AT_KEY));
}

#[test]
fn an_expiry_that_is_no_number_is_refused_by_every_write() {
    let (_dir, collection) = rows(1, |_| false);
    let text = || json!({ EXPIRES_AT_KEY: "tomorrow" });
    let point = || make_point_with_payload(7, vec![1.0, 0.0, 0.0, 0.0], text());
    let fields = serde_json::Map::from_iter([(EXPIRES_AT_KEY.to_string(), "tomorrow".into())]);
    let vector = [1.0, 0.0, 0.0, 0.0];
    let refused = [
        collection.upsert([point()]).is_err(),
        collection.upsert_bulk(&[point()]).is_err(),
        collection.insert_row(7, &vector, text()).is_err(),
        collection.upsert_over(7, &vector, &|_| text()).is_err(),
        collection
            .set_row_fields(&RowSelection::one(0), &fields)
            .is_err(),
        collection.store_node_payload(7, &text()).is_err(),
    ];
    assert_eq!(refused, [true; 6]);
    assert_eq!(collection.stored_ids(), [0]);
}

/// An earlier version stored an expiry that is no number. The row still takes
/// every change that leaves it alone, and one that mends it.
#[test]
fn a_row_keeps_an_expiry_that_is_no_number_while_its_fields_change() {
    let (_dir, collection) = rows(1, |_| false);
    let old = json!({ EXPIRES_AT_KEY: "never", "n": 1 });
    let mut payloads = collection.storage.payload_storage.write();
    payloads.store(0, &old).expect("test: an old row");
    drop(payloads);
    let row = RowSelection::one(0);
    let set = |field: &str, value: serde_json::Value| {
        let fields = serde_json::Map::from_iter([(field.to_string(), value)]);
        collection.set_row_fields(&row, &fields)
    };
    let payload = || {
        collection
            .get(&[0])
            .expect("test: read")
            .pop()
            .flatten()
            .and_then(|row| row.payload)
    };

    assert!(set("n", json!(2)).expect("test: another field"));
    let changed = json!({ EXPIRES_AT_KEY: "never", "n": 2 });
    assert_eq!(payload(), Some(changed));
    let seen = collection.see_row(0).expect("test").expect("test: row 0");
    let replaced = json!({ EXPIRES_AT_KEY: "never", "n": 3 });
    assert!(collection.replace_seen(seen, replaced).expect("test"));

    set(EXPIRES_AT_KEY, json!("later")).expect_err("test: another text");
    let seen = collection.see_row(0).expect("test").expect("test: row 0");
    let worse = json!({ EXPIRES_AT_KEY: true });
    assert!(collection.replace_seen(seen, worse).is_err());
    let soon = now_unix_secs() + 1_000;
    assert!(set(EXPIRES_AT_KEY, json!(soon)).expect("test: mended"));
    set(EXPIRES_AT_KEY, json!("never")).expect_err("test: a text again");
    assert_eq!(payload(), Some(json!({ EXPIRES_AT_KEY: soon, "n": 3 })));
}

/// The payload of an id without a vector is no row of a vector collection,
/// expired or not.
#[test]
fn a_payload_without_a_vector_is_no_row_to_sweep() {
    let (_dir, collection) = rows(4, |id| id == 0);
    let stray = json!({ EXPIRES_AT_KEY: 1_000 });
    collection.store_node_payload(9, &stray).expect("test");
    assert_eq!(collection.live_size().expect("test"), 3);
    assert_eq!(collection.delete_expired().expect("test"), 1);
    assert_eq!(collection.stored_ids(), [1, 2, 3, 9]);
}

/// A reader writes nothing: the indexes it built for itself are not among
/// those the collection names, whoever saves that list next.
#[test]
fn an_index_in_memory_is_not_saved() {
    let (_dir, collection) = rows(2, |_| false);
    collection.create_index("kind").expect("test: an index");
    let named = collection.config().indexed_fields;
    assert_eq!(named.iter().collect::<Vec<_>>(), ["kind"]);
    let config = std::fs::read_to_string(collection.storage.path.join("config.json"));
    let config = config.expect("test: a config");
    assert!(config.contains("kind") && !config.contains(EXPIRES_AT_KEY));
}
