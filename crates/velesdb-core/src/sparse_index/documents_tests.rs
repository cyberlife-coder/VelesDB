//! What the index says of a document: its vector as it was inserted, in
//! every segment, and what removing it costs.

use std::collections::BTreeMap;

use super::inverted_index::FREEZE_THRESHOLD;
use super::visits;
use super::{SparseInvertedIndex, SparseVector};

fn vector(pairs: &[(u32, f32)]) -> SparseVector {
    SparseVector::new(pairs.to_vec())
}

/// Inserts one-term documents from `start` until the mutable segment froze.
fn freeze(index: &SparseInvertedIndex, start: u64) {
    let filler: Vec<(u64, SparseVector)> = (start..)
        .take(FREEZE_THRESHOLD)
        .map(|id| (id, vector(&[(9, 1.0)])))
        .collect();
    index.insert_batch_chunk(&filler);
}

#[test]
fn a_document_reads_as_it_was_last_inserted_in_every_segment() {
    let index = SparseInvertedIndex::new();
    let (first, second) = (
        vector(&[(1, 0.5), (7, -2.0)]),
        vector(&[(7, 3.0), (8, 1.0)]),
    );
    index.insert(5, &first);
    assert_eq!(index.vector_of(5), Some(first.clone()), "not frozen");

    freeze(&index, 1_000);
    assert_eq!(index.vector_of(5), Some(first), "frozen");

    index.insert(5, &second);
    assert_eq!(index.vector_of(5), Some(second.clone()), "replaced since");
    freeze(&index, 100_000);
    assert_eq!(index.vector_of(5), Some(second), "in the second segment");

    index.delete(5);
    assert_eq!(index.vector_of(5), None, "deleted");
    assert_eq!(index.vector_of(6), None, "never held");
}

#[test]
fn a_vector_built_field_by_field_is_held_in_its_normal_form() {
    let index = SparseInvertedIndex::new();
    let built = SparseVector {
        indices: vec![4, 1, 4, 2],
        values: vec![1.0, 2.0, 0.5, 0.0],
    };
    index.insert(3, &built);
    assert_eq!(index.vector_of(3), Some(vector(&[(1, 2.0), (4, 1.5)])));
    let weights: Vec<f32> = index.get_all_postings(4).iter().map(|e| e.weight).collect();
    assert_eq!(weights, [1.5]);
}

#[test]
fn a_removal_visits_the_lists_of_its_documents_only() {
    let index = SparseInvertedIndex::new();
    for id in 0..500_u64 {
        let own = u32::try_from(id).expect("test: a small id") * 2 + 10;
        index.insert(id, &vector(&[(1, 1.0), (own, 1.0), (own + 1, 1.0)]));
    }
    assert_eq!(visits::of(|| index.delete(250)), 3, "one document");
    let replaced = vector(&[(1, 2.0)]);
    assert_eq!(
        visits::of(|| index.insert(251, &replaced)),
        3,
        "a replacement"
    );
    assert_eq!(visits::of(|| index.delete(250)), 0, "one it does not hold");
}

/// The postings of `index`, by document.
fn by_document(index: &SparseInvertedIndex) -> BTreeMap<u64, Vec<(u32, f32)>> {
    let mut docs: BTreeMap<u64, Vec<(u32, f32)>> = BTreeMap::new();
    for term in index.all_term_ids() {
        let entries = index.get_all_postings(term);
        assert!(
            entries
                .windows(2)
                .all(|pair| pair[0].doc_id < pair[1].doc_id),
            "the list of {term} is not in order"
        );
        for entry in entries {
            docs.entry(entry.doc_id)
                .or_default()
                .push((term, entry.weight));
        }
    }
    docs
}

/// Batches of documents old and new, in any order, some twice, then deletes:
/// the lists and the vectors say the same thing as a map would.
#[test]
fn the_lists_and_the_vectors_agree_after_any_writes() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut draw = |below: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % below
    };
    let index = SparseInvertedIndex::new();
    let mut model: BTreeMap<u64, Vec<(u32, f32)>> = BTreeMap::new();
    for _ in 0..300 {
        let batch: Vec<(u64, SparseVector)> = (0..draw(8))
            .map(|_| {
                let pairs = (0..draw(6))
                    .map(|_| {
                        let (term, weight) = (draw(12), draw(9) + 1);
                        (
                            u32::try_from(term).expect("test: a small term"),
                            f32::from(u8::try_from(weight).expect("test: a small weight")),
                        )
                    })
                    .collect();
                (draw(60), SparseVector::new(pairs))
            })
            .collect();
        index.insert_batch_chunk(&batch);
        for (id, vector) in batch {
            model.remove(&id);
            if !vector.is_empty() {
                let pairs = vector.indices.into_iter().zip(vector.values);
                model.insert(id, pairs.collect());
            }
        }
        let gone = draw(60);
        index.delete(gone);
        model.remove(&gone);
    }
    assert!(model.len() > 20, "the writes left documents");
    assert_eq!(by_document(&index), model);
    assert_eq!(index.doc_count(), model.len() as u64);
    for (id, pairs) in &model {
        assert_eq!(index.vector_of(*id), Some(SparseVector::new(pairs.clone())));
    }
}
