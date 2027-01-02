//! Mutable (write-optimized) segment of the sparse inverted index.

use rustc_hash::{FxHashMap, FxHashSet};

use super::documents::Documents;
use super::types::{PostingEntry, SparseVector};

/// The mutable (write-optimized) segment of the inverted index.
#[derive(Default)]
pub(super) struct MutableSegment {
    /// The documents of each term, ascending. No list is empty.
    pub(super) postings: FxHashMap<u32, Vec<PostingEntry>>,
    /// The vector of each document the segment holds: the same pairs as
    /// `postings`, by document.
    pub(super) docs: Documents,
}

impl MutableSegment {
    /// Adds documents the segment does not hold, ids ascending, each once.
    ///
    /// A document past the last one of a list is appended to it. The others
    /// are put in their place once per list, whatever their number.
    pub(super) fn insert_all<'v>(&mut self, docs: impl Iterator<Item = (u64, &'v SparseVector)>) {
        // Where the documents to put in their place start, per term.
        let mut misplaced: FxHashMap<u32, usize> = FxHashMap::default();
        for (doc_id, vector) in docs {
            self.docs.insert(doc_id, vector);
            for (&term_id, &weight) in vector.indices.iter().zip(&vector.values) {
                let entries = self.postings.entry(term_id).or_default();
                if entries.last().is_some_and(|last| last.doc_id > doc_id) {
                    misplaced.entry(term_id).or_insert(entries.len());
                }
                entries.push(PostingEntry { doc_id, weight });
            }
        }
        for (term_id, from) in misplaced {
            if let Some(entries) = self.postings.get_mut(&term_id) {
                put_in_place(entries, from);
            }
        }
    }

    /// Removes the documents of `ids` the segment holds, and returns them.
    /// Only the lists of their own terms are visited.
    pub(super) fn delete_many(&mut self, ids: &FxHashSet<u64>) -> FxHashSet<u64> {
        let mut held = FxHashSet::default();
        let mut removed: Vec<(u32, u64)> = Vec::new();
        for &id in ids {
            if let Some(terms) = self.docs.remove(id) {
                held.insert(id);
                removed.extend(terms.iter().map(|&(term_id, _)| (term_id, id)));
            }
        }
        removed.sort_unstable();
        for of_term in removed.chunk_by(|a, b| a.0 == b.0) {
            self.remove_from_list(of_term);
        }
        held
    }

    /// Removes documents from the list of one term: `removed` holds that term
    /// with each of them, ascending.
    fn remove_from_list(&mut self, removed: &[(u32, u64)]) {
        #[cfg(test)]
        super::visits::count();
        let Some(&(term_id, first)) = removed.first() else {
            return;
        };
        let Some(entries) = self.postings.get_mut(&term_id) else {
            return;
        };
        let mut gone = removed.iter().peekable();
        let before = entries.partition_point(|entry| entry.doc_id < first);
        let mut kept = before;
        for at in before..entries.len() {
            let entry = entries[at];
            if gone.next_if(|&&(_, id)| id == entry.doc_id).is_none() {
                entries[kept] = entry;
                kept += 1;
            }
        }
        entries.truncate(kept);
        if entries.is_empty() {
            self.postings.remove(&term_id);
        }
    }
}

/// Sorts `entries`, whose first `from` are in order, by document. One entry
/// out of place, as the replacement of one document leaves, is moved.
fn put_in_place(entries: &mut [PostingEntry], from: usize) {
    if from + 1 == entries.len() {
        let moved = entries[from].doc_id;
        let place = entries[..from].partition_point(|entry| entry.doc_id < moved);
        entries[place..].rotate_right(1);
    } else {
        // A stable sort merges the runs already in order.
        entries.sort_by_key(|entry| entry.doc_id);
    }
}
