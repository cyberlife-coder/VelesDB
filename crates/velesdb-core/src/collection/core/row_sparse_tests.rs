//! What the sparse vectors of a write cost, and what they leave stored.

use std::collections::BTreeMap;
use std::path::Path;

use crate::collection::types::Collection;
use crate::index::sparse::persistence::wal_path_for_name;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::io_counters::count_wal_io;
use crate::point::Point;
use crate::sparse_index::visits;
use crate::DistanceMetric;

const NAMES: [&str; 3] = ["", "body", "title"];
const ROWS: u64 = 20;

/// Row `id`, with a vector of two terms in each index of `names`.
fn row(id: u64, names: &[&str]) -> Point {
    let sparse = names
        .iter()
        .map(|name| {
            let vector = SparseVector::new(vec![(7, 1.0), (9, 0.5)]);
            ((*name).to_owned(), vector)
        })
        .collect::<BTreeMap<_, _>>();
    Point::with_sparse(id, vec![1.0, 0.0], None, Some(sparse))
}

fn rows(names: &[&str]) -> Vec<Point> {
    (1..=ROWS).map(|id| row(id, names)).collect()
}

fn vectors(path: &Path) -> Collection {
    Collection::create(path.to_path_buf(), 2, DistanceMetric::Cosine).expect("test: create")
}

/// The syncs `write` makes of each index's log. It runs once per index, as
/// one log is watched at a time.
fn syncs(path: &Path, write: impl Fn()) -> [u32; 3] {
    NAMES.map(|name| {
        let ((), counts) = count_wal_io(&wal_path_for_name(path, name), &write);
        counts.syncs
    })
}

/// A write syncs the log of each index it stores in once, however many rows
/// it has and however it is sent.
#[test]
fn a_write_syncs_each_sparse_log_once() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());

    let bulk = || {
        docs.upsert_bulk(&rows(&NAMES)).expect("test: bulk");
    };
    assert_eq!(syncs(dir.path(), bulk), [1, 1, 1], "upsert_bulk");
    let upsert = || docs.upsert(rows(&NAMES)).expect("test: upsert");
    assert_eq!(syncs(dir.path(), upsert), [1, 1, 1], "upsert");
}

/// Rows that leave an index are taken off the list of a term in one visit,
/// whether the write stores them without it or deletes them.
#[test]
fn rows_leaving_an_index_leave_it_together() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());
    docs.upsert_bulk(&rows(&NAMES)).expect("test: bulk");

    let visited = visits::of(|| {
        docs.upsert_bulk(&rows(&[""])).expect("test: bulk");
    });
    // Two terms in each of the three indexes: one replaced, two left.
    assert_eq!(visited, 6);
    for point in docs.get(&[1, ROWS]).iter().flatten() {
        let named = point.sparse_vectors.as_ref().expect("test: one is kept");
        assert_eq!(named.keys().collect::<Vec<_>>(), [""]);
    }

    let ids: Vec<u64> = (1..=ROWS).collect();
    let visited = visits::of(|| docs.delete(&ids).expect("test: delete"));
    assert_eq!(visited, 2, "the two terms of the index that is left");
}

/// The side of a join read whole is kept in memory, and no row of an answer
/// carries a sparse vector.
#[test]
fn the_rows_of_a_join_side_carry_no_sparse_vector() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());
    docs.upsert_bulk(&rows(&NAMES)).expect("test: bulk");

    let side = docs.rows_where(None);
    assert_eq!(side.len() as u64, ROWS);
    assert!(side.iter().all(|row| row.sparse_vectors.is_none()));
}
