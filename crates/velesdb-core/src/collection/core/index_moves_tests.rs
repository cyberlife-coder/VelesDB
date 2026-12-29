//! A row being rewritten stays in the secondary indexes a read asks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;

use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::index::JsonValue;
use crate::point::Point;

/// A collection whose row 1 has the price 10, indexed.
fn priced() -> (Collection, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("test: dir");
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    collection.create_index("price").expect("test: index");
    price(&collection, 10);
    (collection, dir)
}

fn price(collection: &Collection, price: u64) {
    let row = Point::new(1, vec![0.0, 0.0], Some(json!({ "price": price })));
    collection.upsert(vec![row]).expect("test: upsert");
}

/// A write moves its row from one value to another under the payload write
/// guard. The values of an `OR` are read one after another: read during the
/// move, they could miss the row under both.
#[test]
fn a_bitmap_is_read_between_two_writes() {
    type Build = fn(&Collection, &Filter) -> Option<roaring::RoaringBitmap>;
    let builds: [Build; 2] = [
        Collection::build_prefilter_bitmap,
        Collection::ordered_range_bitmap,
    ];
    let (collection, _dir) = priced();
    let either = Filter::new(Condition::Or {
        conditions: vec![Condition::eq("price", 10), Condition::eq("price", 11)],
    });
    for build in builds {
        let (built, bitmap) = mpsc::channel();
        let writing = collection.storage.payload_storage.write();
        std::thread::scope(|scope| {
            let (collection, either) = (&collection, &either);
            scope.spawn(move || built.send(build(collection, either)));
            let early = bitmap.recv_timeout(Duration::from_millis(100));
            drop(writing);
            assert!(early.is_err(), "a bitmap was read during a write");
            let ids = bitmap.recv().expect("test: a bitmap").expect("an index");
            assert!(ids.contains(1));
        });
    }
}

/// A row rewritten with the value it had is under that value at every
/// moment.
#[test]
fn a_value_written_again_never_leaves_the_index() {
    let (collection, _dir) = priced();
    let key = JsonValue::from_json(&json!(10)).expect("test: key");
    let stop = AtomicBool::new(false);
    let missing = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut missing = 0;
            while !stop.load(Ordering::Relaxed) {
                missing += usize::from(collection.secondary_index_lookup("price", &key).is_none());
            }
            missing
        });
        for _ in 0..5_000 {
            price(&collection, 10);
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().expect("test: reader")
    });
    assert_eq!(missing, 0);
}
