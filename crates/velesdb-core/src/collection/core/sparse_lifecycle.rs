//! Sparse-index discovery during collection open.
//!
//! An index that is on disk is loaded or the open says why not: it is never
//! skipped, since the collection would then write a new index of that name
//! over its files. What the open does with an index that does not load is
//! decided by the fault (`index::sparse::load_fault`):
//!
//! - its bytes do not decode: every file of the index is moved aside and
//!   kept, the fact logged as an error, and the collection opens without
//!   the index;
//! - a file of it is missing, or the load itself failed: the open fails and
//!   nothing is moved or changed.
//!
//! A move aside that an earlier open began and did not finish left a
//! marker; the open finishes that move before it loads the index.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::error::Result;
use crate::index::sparse::load_fault::LoadFault;
use crate::index::sparse::persistence_wal::appender_in;
use crate::index::sparse::{persistence, SparseInvertedIndex};
use crate::sparse_index::DEFAULT_SPARSE_INDEX_NAME;

/// Loads every sparse index of the collection directory `path`: the
/// default one and each named one a file of the directory tells of.
///
/// # Errors
///
/// Returns an error when the directory cannot be listed, when an index has
/// a file missing or could not be loaded, and when an index that does not
/// decode could not be moved aside (module documentation).
pub(super) fn load_named_sparse_indexes(
    path: &Path,
) -> Result<BTreeMap<String, SparseInvertedIndex>> {
    let mut names = discover_named_indexes(path)?;
    names.insert(DEFAULT_SPARSE_INDEX_NAME.to_string());
    let mut indexes = BTreeMap::new();
    for name in names {
        if let Some(index) = load_one(path, &name)? {
            indexes.insert(name, index);
        }
    }
    Ok(indexes)
}

/// Loads the index `name`, or moves it aside when its bytes do not decode.
fn load_one(path: &Path, name: &str) -> Result<Option<SparseInvertedIndex>> {
    if let Some(moved) = persistence::finish_interrupted_move(path, name)? {
        tracing::error!(
            index = %name,
            moved = ?moved,
            "the move aside of a sparse index that cannot be decoded was interrupted: \
             it is finished, and the collection opens without the index"
        );
    }
    // Bound first: the appender's guard is released before the move aside.
    let loaded = persistence::load_for_open(&mut appender_in(path).lock(), path, name);
    let error = match loaded {
        Ok(loaded) => return Ok(loaded),
        Err(LoadFault::Failed(error) | LoadFault::Missing(error)) => return Err(error),
        Err(LoadFault::Undecodable(error)) => error,
    };
    let moved = persistence::move_index_aside(path, name)?;
    tracing::error!(
        index = %name,
        %error,
        moved = ?moved,
        "a sparse index cannot be decoded: its files are moved aside and kept, \
         and the collection opens without the index"
    );
    Ok(None)
}

fn discover_named_indexes(path: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(path)? {
        if let Some(name) = sparse_name(&entry?.file_name().to_string_lossy()) {
            names.insert(name);
        }
    }
    Ok(names)
}

/// The name of the sparse index the file `file_name` belongs to, if it is
/// one that says an index of that name is there: its snapshot manifest,
/// its metadata, its WAL, or the marker of a move aside that did not
/// finish. An index that was written and never flushed has a WAL and
/// nothing else.
///
/// A name no index can have (`validate_sparse_index_name`) is the name of
/// no index: no writer made the file.
fn sparse_name(file_name: &str) -> Option<String> {
    let suffix = file_name.strip_prefix("sparse-")?;
    [".snapshot", ".meta", ".wal", ".moving-aside"]
        .iter()
        .find_map(|extension| suffix.strip_suffix(extension))
        .filter(|name| !name.is_empty())
        .filter(|name| crate::validation::validate_sparse_index_name(name).is_ok())
        .map(str::to_string)
}

#[cfg(test)]
#[path = "sparse_lifecycle_tests.rs"]
mod tests;
