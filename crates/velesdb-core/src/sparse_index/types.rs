//! Core sparse vector types: `SparseVector`, `PostingEntry`, and `ScoredDoc`.

use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::Cow;
use std::cmp::Ordering;

/// The canonical name used to identify the default (unnamed) sparse index.
///
/// When a point's `sparse_vectors` map has an entry keyed by `""`, it is
/// stored under this index. Queries that omit the `USING` clause also resolve
/// to this name. Using this constant avoids magic empty-string literals
/// scattered across the codebase.
pub const DEFAULT_SPARSE_INDEX_NAME: &str = "";

/// A sparse vector represented as sorted parallel arrays of indices and values.
///
/// Invariants maintained at construction:
/// - `indices` is sorted in ascending order with no duplicates.
/// - Every corresponding `values` entry is nonzero.
/// - `indices.len() == values.len()`.
///
/// `SparseVector::new` and `try_from_parallel` establish them, and
/// deserialization runs `try_from_parallel`: unpaired arrays and non-finite
/// weights are refused, unsorted or repeated indices and zero weights are
/// normalized as `new` normalizes them. The fields stay public, so a value
/// built field by field may break them: a collection stores it, and searches
/// with it, in that same form, and refuses what `try_from_parallel` refuses.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SparseVector {
    /// Sorted unique dimension indices (ascending).
    pub indices: Vec<u32>,
    /// Weights corresponding to each index. Never zero.
    pub values: Vec<f32>,
}

/// The serialized shape of a [`SparseVector`], before it is checked.
#[derive(Deserialize)]
struct SparseVectorParts {
    indices: Vec<u32>,
    values: Vec<f32>,
}

impl<'de> Deserialize<'de> for SparseVector {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let parts = SparseVectorParts::deserialize(deserializer)?;
        Self::try_from_parallel(&parts.indices, &parts.values).map_err(serde::de::Error::custom)
    }
}

impl SparseVector {
    /// Constructs a `SparseVector` from unsorted `(index, weight)` pairs.
    ///
    /// - Sorts by index.
    /// - Merges duplicate indices by summing their weights.
    /// - Filters entries whose final weight is effectively zero.
    #[must_use]
    pub fn new(mut pairs: Vec<(u32, f32)>) -> Self {
        if pairs.is_empty() {
            return Self {
                indices: Vec::new(),
                values: Vec::new(),
            };
        }

        // Sort by index
        pairs.sort_unstable_by_key(|&(idx, _)| idx);

        let mut indices = Vec::with_capacity(pairs.len());
        let mut values = Vec::with_capacity(pairs.len());

        let mut current_idx = pairs[0].0;
        let mut current_val = pairs[0].1;

        for &(idx, val) in &pairs[1..] {
            if idx == current_idx {
                current_val += val;
            } else {
                // Flush previous.
                // Discard entries with exactly zero weight. We use strict zero comparison
                // rather than an epsilon threshold to avoid discarding legitimately small
                // non-zero weights (e.g., sub-unit TF-IDF or SPLADE scores).
                if current_val != 0.0 {
                    indices.push(current_idx);
                    values.push(current_val);
                }
                current_idx = idx;
                current_val = val;
            }
        }
        // Flush last
        if current_val != 0.0 {
            indices.push(current_idx);
            values.push(current_val);
        }

        Self { indices, values }
    }

    /// Constructs a `SparseVector` from parallel `indices` and `values`, the
    /// shape every binding and request body carries: the one check of that
    /// shape, so every surface refuses the same input with the same error.
    ///
    /// The pairs are then normalized as by [`Self::new`] (sorted, repeated
    /// indices summed, zero weights dropped).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::InvalidVector`] when the two arrays
    /// differ in length, or when a weight — after repeated indices are
    /// summed — is not finite.
    pub fn try_from_parallel(indices: &[u32], values: &[f32]) -> crate::error::Result<Self> {
        crate::validation::validate_sparse_parts_are_paired(indices, values)?;
        let vector = Self::new(
            indices
                .iter()
                .copied()
                .zip(values.iter().copied())
                .collect(),
        );
        crate::validation::validate_sparse_vector_is_finite(&vector)?;
        Ok(vector)
    }

    /// This vector as [`Self::try_from_parallel`] builds it from its two
    /// arrays: what a collection stores and searches with, so a value built
    /// field by field scores the same before and after its WAL is replayed.
    /// Borrowed when it already is in that form.
    ///
    /// # Errors
    ///
    /// As [`Self::try_from_parallel`].
    pub(crate) fn normal_form(&self) -> crate::error::Result<Cow<'_, Self>> {
        if !self.is_normal() {
            return Self::try_from_parallel(&self.indices, &self.values).map(Cow::Owned);
        }
        crate::validation::validate_sparse_vector_is_finite(self)?;
        Ok(Cow::Borrowed(self))
    }

    /// Whether the invariants of the type hold: paired arrays, indices
    /// strictly ascending, no zero weight.
    pub(super) fn is_normal(&self) -> bool {
        self.indices.len() == self.values.len()
            && self.indices.windows(2).all(|pair| pair[0] < pair[1])
            && self.values.iter().all(|&weight| weight != 0.0)
    }

    /// Constructs a `SparseVector` from pre-sorted, unique, nonzero arrays.
    ///
    /// # Safety (debug-only)
    ///
    /// In debug builds, asserts that `indices` is sorted with no duplicates
    /// and that `indices.len() == values.len()`.
    #[must_use]
    pub fn from_sorted_unchecked(indices: Vec<u32>, values: Vec<f32>) -> Self {
        debug_assert_eq!(
            indices.len(),
            values.len(),
            "indices and values must have equal length"
        );
        debug_assert!(
            indices.windows(2).all(|w| w[0] < w[1]),
            "indices must be sorted and unique"
        );
        Self { indices, values }
    }

    /// Returns the number of nonzero entries.
    #[must_use]
    pub fn nnz(&self) -> usize {
        self.indices.len()
    }

    /// Returns `true` if this sparse vector has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Computes the dot product with another sparse vector using merge-join.
    ///
    /// Runs in O(n + m) where n and m are the nonzero counts of each vector.
    #[must_use]
    pub fn dot(&self, other: &Self) -> f32 {
        let mut i = 0;
        let mut j = 0;
        let mut sum = 0.0_f32;

        while i < self.indices.len() && j < other.indices.len() {
            match self.indices[i].cmp(&other.indices[j]) {
                Ordering::Less => i += 1,
                Ordering::Greater => j += 1,
                Ordering::Equal => {
                    sum += self.values[i] * other.values[j];
                    i += 1;
                    j += 1;
                }
            }
        }

        sum
    }
}

/// A single entry in a posting list: document ID and its weight for that term.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PostingEntry {
    /// Document (point) identifier.
    pub doc_id: u64,
    /// Term weight for this document.
    pub weight: f32,
}

/// A scored document result from sparse search.
#[derive(Debug, Clone)]
pub struct ScoredDoc {
    /// Relevance score (higher is better).
    pub score: f32,
    /// Document (point) identifier.
    pub doc_id: u64,
}

impl PartialEq for ScoredDoc {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for ScoredDoc {}

impl PartialOrd for ScoredDoc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The rank order, the better greater: a higher score, a NaN below every
/// number whatever its sign bit and `-0.0` equal to `0.0`
/// (`distance::score_order_key`); between equal scores the lower
/// `doc_id`, the tie order of every sparse search and of fusion
/// (`crate::fusion::sort_fused_results`). Sorting descending ranks best
/// first.
impl Ord for ScoredDoc {
    fn cmp(&self, other: &Self) -> Ordering {
        crate::distance::score_order_key(self.score)
            .cmp(&crate::distance::score_order_key(other.score))
            .then_with(|| other.doc_id.cmp(&self.doc_id))
    }
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
