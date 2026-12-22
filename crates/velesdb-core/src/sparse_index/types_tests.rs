use super::*;

#[test]
fn test_sparse_vector_sort_merge_dedup() {
    // (3,1.0),(1,2.0),(3,0.5) -> sorted: 1->2.0, 3->1.5
    let sv = SparseVector::new(vec![(3, 1.0), (1, 2.0), (3, 0.5)]);
    assert_eq!(sv.indices, vec![1, 3]);
    assert_eq!(sv.values, vec![2.0, 1.5]);
}

#[test]
fn test_sparse_vector_zero_filtered() {
    // (1,0.0),(2,1.0) -> only 2->1.0
    let sv = SparseVector::new(vec![(1, 0.0), (2, 1.0)]);
    assert_eq!(sv.indices, vec![2]);
    assert_eq!(sv.values, vec![1.0]);
}

#[test]
fn test_sparse_vector_negatives_allowed() {
    let sv = SparseVector::new(vec![(5, -0.3), (2, 1.0)]);
    assert_eq!(sv.indices, vec![2, 5]);
    assert_eq!(sv.values, vec![1.0, -0.3]);
}

#[test]
fn test_sparse_vector_empty_input() {
    let sv = SparseVector::new(vec![]);
    assert!(sv.is_empty());
    assert_eq!(sv.nnz(), 0);
}

#[test]
fn test_sparse_vector_from_sorted_unchecked() {
    let sv = SparseVector::from_sorted_unchecked(vec![1, 3, 5], vec![0.5, 1.0, 2.0]);
    assert_eq!(sv.indices, vec![1, 3, 5]);
    assert_eq!(sv.values, vec![0.5, 1.0, 2.0]);
}

#[test]
fn test_sparse_vector_nnz() {
    let sv = SparseVector::new(vec![(1, 1.0), (2, 2.0), (3, 3.0)]);
    assert_eq!(sv.nnz(), 3);
}

#[test]
fn test_sparse_vector_dot_product() {
    let a = SparseVector::new(vec![(1, 2.0), (3, 1.0)]);
    let b = SparseVector::new(vec![(1, 0.5), (2, 1.0), (3, 3.0)]);
    let result = a.dot(&b);
    assert!((result - 4.0).abs() < f32::EPSILON);
}

#[test]
fn test_sparse_vector_dot_disjoint() {
    let a = SparseVector::new(vec![(1, 1.0), (2, 2.0)]);
    let b = SparseVector::new(vec![(3, 3.0), (4, 4.0)]);
    assert!((a.dot(&b)).abs() < f32::EPSILON);
}

#[test]
fn test_sparse_vector_dot_empty() {
    let a = SparseVector::new(vec![(1, 1.0)]);
    let b = SparseVector::new(vec![]);
    assert!((a.dot(&b)).abs() < f32::EPSILON);
}

#[test]
fn test_posting_entry_size() {
    // PostingEntry is #[repr(C)] with u64 (8 bytes) + f32 (4 bytes) + 4 bytes alignment
    // padding = 16 bytes total. The on-disk packed layout uses 12 bytes (POSTING_DISK_SIZE).
    assert_eq!(std::mem::size_of::<PostingEntry>(), 16);
}

#[test]
fn test_scored_doc_ordering() {
    let high = ScoredDoc {
        score: 5.0,
        doc_id: 1,
    };
    let low = ScoredDoc {
        score: 2.0,
        doc_id: 2,
    };
    assert!(high > low);
}

#[test]
fn test_scored_doc_tiebreak_by_doc_id() {
    let a = ScoredDoc {
        score: 3.0,
        doc_id: 1,
    };
    let b = ScoredDoc {
        score: 3.0,
        doc_id: 2,
    };
    assert!(a > b); // Same score: the lower doc_id ranks first
}

/// A NaN score ranks below every number, whatever its sign bit, and `-0.0`
/// ties with `0.0`: the order `distance::rank_scores` gives every ranking.
#[test]
fn test_scored_doc_nan_ranks_last_and_signed_zeros_tie() {
    let doc = |score: f32, doc_id: u64| ScoredDoc { score, doc_id };
    for nan in [f32::NAN, -f32::NAN] {
        assert!(doc(nan, 1) < doc(f32::NEG_INFINITY, 2), "{nan}");
    }
    assert!(doc(-0.0, 1) > doc(0.0, 2));
    assert!(doc(-0.0, 1) == doc(0.0, 1));
}

#[test]
fn test_sparse_vector_merge_cancellation() {
    // Duplicate indices that sum to zero should be filtered
    let sv = SparseVector::new(vec![(1, 1.0), (1, -1.0), (2, 3.0)]);
    assert_eq!(sv.indices, vec![2]);
    assert_eq!(sv.values, vec![3.0]);
}

// --- Deserialization goes through the validating constructor ---

#[test]
fn deserializing_unpaired_arrays_is_refused() {
    let err = serde_json::from_str::<SparseVector>(r#"{"indices": [1, 2, 3], "values": [0.5]}"#)
        .expect_err("three indices, one value");
    assert!(
        err.to_string()
            .contains("sparse vector has 3 indices but 1 values"),
        "{err}"
    );
}

#[test]
fn deserializing_normalizes_as_the_constructor_does() {
    // Unsorted, a repeated index and a zero weight: the shape `new` sorts,
    // sums and drops.
    let sv: SparseVector = serde_json::from_str(
        r#"{"indices": [9, 3, 5, 5, 7], "values": [1.0, 2.0, 0.25, 0.5, 0.0]}"#,
    )
    .expect("valid pairs");
    assert_eq!(sv.indices, vec![3, 5, 9]);
    assert_eq!(sv.values, vec![2.0, 0.75, 1.0]);
}

#[test]
fn a_serialized_vector_reads_back_unchanged() {
    let sv = SparseVector::new(vec![(4, 0.5), (1, -2.0)]);
    let json = serde_json::to_string(&sv).expect("serialize");
    let back: SparseVector = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back, sv);
}

#[test]
fn deserializing_an_infinite_weight_is_refused() {
    // JSON cannot carry an infinite f32, so this goes through postcard, a
    // binary format core already uses, which carries the value as given.
    #[derive(serde::Serialize)]
    struct Parts {
        indices: Vec<u32>,
        values: Vec<f32>,
    }
    let bytes = |weight: f32| {
        postcard::to_allocvec(&Parts {
            indices: vec![1],
            values: vec![weight],
        })
        .expect("serialize")
    };
    let finite: SparseVector = postcard::from_bytes(&bytes(0.5)).expect("a finite weight");
    assert_eq!(finite.values, vec![0.5]);
    assert!(
        postcard::from_bytes::<SparseVector>(&bytes(f32::INFINITY)).is_err(),
        "an infinite weight is refused"
    );
}

#[test]
fn a_deserialized_point_carries_a_normalized_sparse_vector() {
    // The input `Collection::upsert` used to store as given: a repeated
    // index, an unsorted pair and a zero weight.
    let point: crate::Point = serde_json::from_str(
        r#"{"id": 1, "vector": [1.0],
            "sparse_vector": {"indices": [5, 5, 9, 3], "values": [1.0, 1.0, 0.0, 2.0]}}"#,
    )
    .expect("a valid point");
    let sparse = point.sparse_vectors.expect("a sparse vector");
    assert_eq!(sparse[""].indices, vec![3, 5]);
    assert_eq!(sparse[""].values, vec![2.0, 2.0]);
}

#[test]
fn the_normal_form_of_a_normal_vector_is_the_vector_itself() {
    let vector = SparseVector::new(vec![(3, 1.0), (7, -2.0)]);
    let normal = vector.normal_form().expect("test: finite and paired");
    assert!(matches!(normal, std::borrow::Cow::Borrowed(_)), "no copy");
    assert_eq!(*normal, vector);
}

#[test]
fn the_normal_form_is_the_one_new_builds() {
    for (indices, values) in [
        (vec![5, 5], vec![1.0, 2.0]),
        (vec![9, 3], vec![1.0, 2.0]),
        (vec![3, 9], vec![0.0, 2.0]),
        (vec![3], vec![-0.0]),
        (vec![4, 4], vec![1.0, -1.0]),
    ] {
        let pairs = indices.iter().copied().zip(values.iter().copied());
        let expected = SparseVector::new(pairs.collect());
        let built_by_hand = SparseVector { indices, values };
        let normal = built_by_hand.normal_form().expect("test: valid parts");
        assert_eq!(*normal, expected, "{built_by_hand:?}");
    }
}

#[test]
fn a_vector_with_no_normal_form_is_refused() {
    for (indices, values) in [
        (vec![1, 2], vec![1.0]),
        (vec![1], vec![1.0, 2.0]),
        (vec![1], vec![f32::NAN]),
        (vec![1, 2], vec![1.0, f32::INFINITY]),
        (vec![2, 1], vec![1.0, f32::NEG_INFINITY]),
        (vec![5, 5], vec![f32::MAX, f32::MAX]),
    ] {
        let vector = SparseVector { indices, values };
        let err = vector.normal_form().expect_err("test: no normal form");
        assert_eq!(err.code(), "VELES-005", "{vector:?}");
    }
}
