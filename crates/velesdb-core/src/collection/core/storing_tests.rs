//! Two writes of one row: the index ends with the vector storage holds,
//! whichever write reaches it last.

use crate::collection::core::write_hooks::pause_after_row_write;
use crate::collection::streaming::AsyncIndexBuilderConfig;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;

type Write = (&'static str, fn(&Collection, f32));

/// Every write that stores a vector, then indexes it: the row 1 at `at`.
const WRITES: [Write; 3] = [
    ("upsert", |c, at| {
        c.upsert(vec![point(at)]).expect("test: upsert");
    }),
    ("upsert_bulk", |c, at| {
        c.upsert_bulk(&[point(at)]).expect("test: bulk");
    }),
    ("upsert_bulk_from_raw", |c, at| {
        c.upsert_bulk_from_raw(&[at, 0.0], &[1], 2, None)
            .expect("test: raw");
    }),
];

fn point(at: f32) -> Point {
    Point::new(1, vec![at, 0.0], None)
}

fn collection(dir: &tempfile::TempDir, queued: bool) -> Collection {
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    if queued {
        let config = AsyncIndexBuilderConfig::default();
        collection
            .apply_advanced_config(None, None, Some(Some(config)))
            .expect("test: async builder");
    }
    collection
}

/// What the index alone answers for the row 1 at the origin.
fn indexed(collection: &Collection) -> Vec<(u64, f32)> {
    let quality = crate::SearchQuality::Balanced;
    let index = &collection.storage.index;
    let rows = index.search_with_quality(&[0.0, 0.0], 5, quality);
    let rows = rows.expect("test: index search");
    rows.into_iter().map(|row| (row.id, row.score)).collect()
}

#[test]
fn the_index_ends_with_the_vector_stored_last() {
    for (name, write) in WRITES {
        for queued in [false, true] {
            let dir = tempfile::tempdir().expect("test: directory");
            let collection = collection(&dir, queued);
            let other = collection.clone();
            let paused = pause_after_row_write(move || write(&other, 2.0));
            write(&collection, 1.0);
            drop(paused);
            collection.flush_full().expect("test: flush");

            assert_eq!(indexed(&collection), [(1, 2.0)], "{name}, queued: {queued}");
        }
    }
}

#[test]
fn the_index_holds_no_row_deleted_before_its_write_indexed_it() {
    for (name, write) in WRITES {
        for queued in [false, true] {
            let dir = tempfile::tempdir().expect("test: directory");
            let collection = collection(&dir, queued);
            let other = collection.clone();
            let paused = pause_after_row_write(move || {
                other.delete(&[1]).expect("test: delete");
            });
            write(&collection, 1.0);
            drop(paused);
            collection.flush_full().expect("test: flush");

            assert_eq!(indexed(&collection), [], "{name}, queued: {queued}");
            assert_eq!(collection.storage.index.len(), 0, "{name}, {queued}");
        }
    }
}
