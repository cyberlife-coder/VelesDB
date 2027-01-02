//! The vectors of a segment's documents, by id.
//!
//! The posting lists answer which documents hold a term. This answers what
//! a document holds: to return its vector, and to remove it without a look
//! at the lists of the other terms. It costs 8 bytes per weight, next to the
//! 16 of its posting.

use rustc_hash::FxHashMap;

#[cfg(feature = "persistence")]
use super::types::PostingEntry;
use super::types::SparseVector;

/// A document's `(term, weight)` pairs, terms ascending.
type Terms = Box<[(u32, f32)]>;

/// The vector of each document of a segment.
#[derive(Default)]
pub(super) struct Documents(FxHashMap<u64, Terms>);

impl Documents {
    /// The documents `postings` name, each with the terms of the lists that
    /// name it.
    #[cfg(feature = "persistence")]
    pub(super) fn of_postings(postings: &FxHashMap<u32, (Vec<PostingEntry>, f32)>) -> Self {
        let mut term_ids: Vec<u32> = postings.keys().copied().collect();
        term_ids.sort_unstable();
        let lists = || {
            term_ids
                .iter()
                .filter_map(|term_id| Some((*term_id, &postings.get(term_id)?.0)))
        };
        // Counted first: each vector is allocated once, at its size.
        let mut sizes: FxHashMap<u64, usize> = FxHashMap::default();
        for entry in lists().flat_map(|(_, entries)| entries) {
            *sizes.entry(entry.doc_id).or_default() += 1;
        }
        let mut docs: FxHashMap<u64, Vec<(u32, f32)>> = sizes
            .into_iter()
            .map(|(id, size)| (id, Vec::with_capacity(size)))
            .collect();
        for (term_id, entries) in lists() {
            for entry in entries {
                docs.entry(entry.doc_id)
                    .or_default()
                    .push((term_id, entry.weight));
            }
        }
        let boxed = |(id, terms): (u64, Vec<_>)| (id, terms.into_boxed_slice());
        Self(docs.into_iter().map(boxed).collect())
    }

    pub(super) fn insert(&mut self, id: u64, vector: &SparseVector) {
        let pairs = vector
            .indices
            .iter()
            .copied()
            .zip(vector.values.iter().copied());
        self.0.insert(id, pairs.collect());
    }

    /// Takes out the terms of `id`, `None` where it is not held.
    pub(super) fn remove(&mut self, id: u64) -> Option<Terms> {
        self.0.remove(&id)
    }

    pub(super) fn contains(&self, id: u64) -> bool {
        self.0.contains_key(&id)
    }

    /// The vector of `id`.
    pub(super) fn vector_of(&self, id: u64) -> Option<SparseVector> {
        let (indices, values) = self.0.get(&id)?.iter().copied().unzip();
        Some(SparseVector { indices, values })
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}
