//! The quantizer of an `sq8` collection across a reopen.

use crate::collection::Collection;
use crate::index::hnsw::native::ScalarQuantizer;
use crate::{DistanceMetric, Point, StorageMode};
use std::ops::Range;
use std::path::Path;

fn fill(collection: &Collection, ids: Range<u16>) {
    let point = |id: u16| {
        let row = (0..4).map(|d| f32::from(id * 7 % (13 + d))).collect();
        Point::without_payload(u64::from(id), row)
    };
    let points: Vec<Point> = ids.map(point).collect();
    collection.upsert(points).expect("test: written");
}

/// An `sq8` collection of `rows` rows in `dir`, saved whole.
fn saved(dir: &Path, rows: u16) {
    let mode = StorageMode::SQ8;
    let saved = Collection::create_with_options(dir.into(), 4, DistanceMetric::Euclidean, mode)
        .expect("test: created");
    fill(&saved, 0..rows);
    saved.flush_full().expect("test: saved");
}

fn has_one_scale(quantizer: &ScalarQuantizer) -> bool {
    let first = quantizer.scales[0].to_bits();
    quantizer
        .scales
        .iter()
        .all(|scale| scale.to_bits() == first)
}

/// A quantizer with a scale per dimension, as every version before 9.0.0 saved,
/// is not used: the open trains another, and the next full flush saves it.
#[test]
fn a_quantizer_saved_before_9_is_trained_again() {
    let dir = tempfile::tempdir().expect("test: a directory");
    saved(dir.path(), 1_100);
    let mut old = ScalarQuantizer::train(&[&[0.0; 4], &[9.0; 4]]).expect("test: trained");
    old.scales[2] *= 3.0;
    old.save(dir.path()).expect("test: saved");

    let rows = Collection::open(dir.path().into()).expect("test: open");
    let used = rows.storage.index.sq8_quantizer().expect("test: trained");
    assert!(has_one_scale(&used), "scales {:?}", used.scales);

    rows.flush_full().expect("test: saved");
    let kept = ScalarQuantizer::load(dir.path()).expect("test: read");
    assert!(has_one_scale(&kept.expect("test: a quantizer")));
}

/// A collection reopened before it had enough rows to train a quantizer trains it
/// when it has them, the rows from before the reopen included.
#[test]
fn a_collection_reopened_untrained_is_trained_at_a_thousand_rows() {
    let dir = tempfile::tempdir().expect("test: a directory");
    saved(dir.path(), 600);

    let rows = Collection::open(dir.path().into()).expect("test: open");
    assert!(!rows.is_sq8_quantizer_trained());
    fill(&rows, 600..999);
    assert!(!rows.is_sq8_quantizer_trained());
    fill(&rows, 999..1_000);
    assert!(rows.is_sq8_quantizer_trained());
}
