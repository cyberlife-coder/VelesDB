//! Tests for `quantization` module - Scalar quantization for HNSW.

#![allow(clippy::similar_names)] // q_min, q_max, q_mid are intentionally similar

use super::quantization::{QuantizedVectorStore, ScalarQuantizer};
use std::sync::Arc;

// =========================================================================
// TDD Tests: ScalarQuantizer training
// =========================================================================

#[test]
fn test_train_returns_error_on_empty() {
    let result = ScalarQuantizer::train(&[]);
    assert!(result.is_err(), "train(&[]) should return Err");
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("empty vectors"),
        "unexpected error: {err_msg}"
    );
}

// =========================================================================
// TDD Tests: Quantization and dequantization
// =========================================================================

#[test]
fn test_quantize_constant_dimension_yields_zero() {
    let v = vec![0.0, 100.0];
    let quantizer = ScalarQuantizer::train(&[&v]).expect("test: valid training data");
    assert_eq!(
        quantizer.quantize(&v).data,
        vec![0, 0],
        "constant dims must quantize to 0"
    );
}

/// Codes that start at 0 and go by one, and by ten.
fn by_one_and_ten() -> ScalarQuantizer {
    ScalarQuantizer::of_scales(vec![0.0, -10.0], vec![1.0, 0.1])
}

#[test]
fn test_quantize_counts_steps_from_the_start_of_the_range() {
    let quantizer = by_one_and_ten();
    assert_eq!(quantizer.quantize(&[0.0, -10.0]).data, vec![0, 0]);
    assert_eq!(quantizer.quantize(&[7.4, 94.0]).data, vec![7, 10]);
    assert_eq!(quantizer.quantize(&[255.0, 2_540.0]).data, vec![255, 255]);
}

#[test]
fn test_quantize_clamps_out_of_range() {
    let quantizer = by_one_and_ten();
    assert_eq!(quantizer.quantize(&[-5.0, -900.0]).data, vec![0, 0]);
    assert_eq!(quantizer.quantize(&[256.0, 1e30]).data, vec![255, 255]);
}

#[test]
fn test_dequantize_recovers_approximate_values() {
    let v1 = vec![0.0, -10.0, 100.0];
    let v2 = vec![10.0, 10.0, 200.0];
    let quantizer = ScalarQuantizer::train(&[&v1, &v2]).expect("test: valid training data");

    let original = vec![5.0, 0.0, 150.0];
    let qvec = quantizer.quantize(&original);
    let recovered = quantizer.dequantize(&qvec);

    // Should be approximately equal (quantization error < 1% of range)
    for (i, (&orig, &rec)) in original.iter().zip(recovered.iter()).enumerate() {
        let range = v2[i] - v1[i];
        let error = (orig - rec).abs();
        let relative_error = error / range;
        assert!(
            relative_error < 0.01,
            "Dim {i}: orig={orig}, rec={rec}, error={relative_error:.4}"
        );
    }
}

// =========================================================================
// TDD Tests: Distance computation
// =========================================================================

#[test]
fn test_distance_l2_asymmetric_close_to_exact() {
    let v1 = vec![0.0; 128];
    let v2 = vec![10.0; 128];
    let quantizer = ScalarQuantizer::train(&[&v1, &v2]).expect("test: valid training data");

    let query = vec![3.0; 128];
    let candidate = vec![7.0; 128];

    let quantized_candidate = quantizer.quantize(&candidate);
    let approx_dist = quantizer.distance_l2_asymmetric(&query, &quantized_candidate);

    // Exact L2 distance
    let exact_dist: f32 = query
        .iter()
        .zip(candidate.iter())
        .map(|(a, b)| (a - b).powi(2))
        .sum::<f32>()
        .sqrt();

    // Asymmetric distance should be within 5% of exact
    let relative_error = (approx_dist - exact_dist).abs() / exact_dist;
    assert!(
        relative_error < 0.05,
        "approx={approx_dist}, exact={exact_dist}, error={relative_error:.4}"
    );
}

// =========================================================================
// TDD Tests: QuantizedVectorStore
// =========================================================================

#[test]
fn test_store_push_and_get() {
    let mut store = QuantizedVectorStore::new(Arc::new(by_one_and_ten()), 100);

    store.push(&[2.0, 10.0]);
    store.push(&[7.0, 20.0]);

    assert_eq!(store.len(), 2);
    assert_eq!(store.get(0).expect("Should have index 0").data, vec![2, 2]);
    assert_eq!(store.get(1).expect("Should have index 1").data, vec![7, 3]);
}

/// A row past the range is compared by its vector, whatever its place, and the others
/// by their codes.
#[test]
fn test_store_keeps_the_vectors_its_codes_do_not_stand_for() {
    let quantizer = ScalarQuantizer::of_scales(vec![0.0; 2], vec![1.0; 2]);
    let mut store = QuantizedVectorStore::new(Arc::new(quantizer), 0);
    let is_far = |row: usize| row.is_multiple_of(50) || row == 63;
    let vector = |row: usize| [3.0, if is_far(row) { 500.0 } else { 40.0 }];
    for row in 0..130 {
        store.push(&vector(row));
    }

    assert_eq!(store.kept(), 4);
    let query = store.query(&[3.0, 40.0]).expect("test: near the range");
    let near = store.distance(&query, 1).expect("test: a row");
    let far = store.distance(&query, 0).expect("test: a row");
    assert!(near < far);
    for row in 0..130 {
        let expected = if is_far(row) { far } else { near };
        assert_eq!(store.distance(&query, row), Some(expected), "row {row}");
    }
    assert_eq!(store.distance(&query, 130), None);
    assert_eq!(store.distance(&query, 1_000), None);
}

#[test]
fn test_store_get_out_of_bounds_returns_none() {
    let quantizer =
        Arc::new(ScalarQuantizer::train(&[&[0.0], &[10.0]]).expect("test: valid training data"));
    let store = QuantizedVectorStore::new(quantizer, 100);

    assert!(store.get(0).is_none());
    assert!(store.get(100).is_none());
}

#[test]
fn test_store_get_slice_zero_copy() {
    let quantizer = Arc::new(
        ScalarQuantizer::train(&[&[0.0, 0.0], &[10.0, 10.0]]).expect("test: valid training data"),
    );
    let mut store = QuantizedVectorStore::new(quantizer.clone(), 100);

    store.push(&[5.0, 5.0]);

    let slice = store.get_slice(0).expect("Should have slice");
    assert_eq!(slice.len(), 2);

    let code = quantizer.quantize(&[5.0, 5.0]);
    assert_eq!(slice, code.data);
}

// =========================================================================
// TDD Tests: High-dimensional vectors (realistic embedding sizes)
// =========================================================================

#[allow(clippy::cast_precision_loss)]
#[test]
fn test_quantize_768d_embedding() {
    // Typical embedding size (BERT, etc.)
    let v1: Vec<f32> = (0..768).map(|i| (i as f32 * 0.01).sin()).collect();
    let v2: Vec<f32> = (0..768).map(|i| (i as f32 * 0.01).cos()).collect();

    let quantizer = ScalarQuantizer::train(&[&v1, &v2]).expect("test: valid training data");
    assert_eq!(quantizer.dimension, 768);

    let qvec = quantizer.quantize(&v1);
    assert_eq!(qvec.data.len(), 768);

    let recovered = quantizer.dequantize(&qvec);
    assert_eq!(recovered.len(), 768);

    // Check reconstruction error is reasonable
    let mse: f32 = v1
        .iter()
        .zip(recovered.iter())
        .map(|(a, b)| (a - b).powi(2))
        .sum::<f32>()
        / 768.0;

    assert!(mse < 0.001, "MSE should be small: {mse}");
}
