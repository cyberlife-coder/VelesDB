//! Sparse vector index using inverted index with segment isolation.
//!
//! Re-exports from `crate::sparse_index` (always-compiled module).
//! The persistence sub-module remains here since it depends on mmap/WAL.

#[cfg(feature = "persistence")]
pub(crate) mod load_fault;
#[cfg(all(test, feature = "persistence"))]
mod load_fault_tests;
#[cfg(all(test, feature = "persistence"))]
pub(crate) mod load_hooks;
#[cfg(feature = "persistence")]
pub mod persistence;
#[cfg(test)]
#[cfg(feature = "persistence")]
mod persistence_durability_tests;
#[cfg(feature = "persistence")]
pub(crate) mod persistence_generation;
#[cfg(test)]
#[cfg(feature = "persistence")]
mod persistence_tests;
#[cfg(feature = "persistence")]
pub(crate) mod persistence_unpaired;
#[cfg(feature = "persistence")]
pub(crate) mod persistence_wal;

// Re-export all public types from the always-compiled sparse_index module.
pub use crate::sparse_index::inverted_index;
pub use crate::sparse_index::search;
pub use crate::sparse_index::types;

pub use crate::sparse_index::inverted_index::SparseInvertedIndex;
pub use crate::sparse_index::search::{sparse_search, sparse_search_filtered};
pub use crate::sparse_index::types::{
    PostingEntry, ScoredDoc, SparseVector, DEFAULT_SPARSE_INDEX_NAME,
};
