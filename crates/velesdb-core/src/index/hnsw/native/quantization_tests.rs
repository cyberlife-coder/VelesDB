//! Tests for `quantization` module - Scalar quantization for HNSW.

#![allow(clippy::similar_names)] // q_min, q_max, q_mid are intentionally similar

use super::quantization::{QuantizedVectorStore, ScalarQuantizer};
use std::sync::Arc;

// =========================================================================
// TDD Tests: ScalarQuantizer training
// =========================================================================

#[test]
fn test_train_computes_correct_min_max() {
    let v1 = vec![0.0, 10.0, -5.0];
    let v2 = vec![5.0, 20.0, 5.0];
    let v3 = vec![2.5, 15.0, 0.0];

    let quantizer = ScalarQuantizer::train(&[&v1, &v2, &v3]).expect("test: valid training data");

    assert_eq!(quantizer.dimension, 3);
    assert!((quantizer.min_vals[0] - 0.0).abs() < 1e-6);
    assert!((quantizer.min_vals[1] - 10.0).abs() < 1e-6);
    assert!((quantizer.min_vals[2] - (-5.0)).abs() < 1e-6);

    // One scale: 255 / the widest range, which is 10.
    for scale in &quantizer.scales {
        assert!((scale - 255.0 / 10.0).abs() < 1e-4);
    }
}

#[test]
fn test_train_handles_constant_dimension() {
    let v1 = vec![1.0, 5.0, 5.0]; // dim 1 and 2 are constant
    let v2 = vec![2.0, 5.0, 5.0];

    let quantizer = ScalarQuantizer::train(&[&v1, &v2]).expect("test: valid training data");

    // A constant dimension has the scale of the others, and the code 0.
    for scale in &quantizer.scales {
        assert!((scale - 255.0).abs() < 1e-4);
    }
    assert_eq!(quantizer.quantize(&v2).data, vec![255, 0, 0]);
}

/// Of a thousand values, the lowest and the highest are left out of the range.
#[test]
fn test_train_leaves_out_a_thousandth_at_each_end() {
    let mut rows: Vec<Vec<f32>> = (0..1_000_u16).map(|i| vec![f32::from(i)]).collect();
    rows[500][0] = -1e6;
    rows[700][0] = 1e6;
    let rows: Vec<&[f32]> = rows.iter().map(Vec::as_slice).collect();

    let whole = ScalarQuantizer::train(&rows).expect("test: valid training data");
    assert!(whole.min_vals[0].abs() < 1e-6);
    assert!((whole.scales[0] - 255.0 / 999.0).abs() < 1e-6);

    let fewer = ScalarQuantizer::train(&rows[..999]).expect("test: valid training data");
    assert!(
        fewer.min_vals[0] < -1e5,
        "under a thousand, every value counts"
    );
}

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
    // Single training vector => every dimension is constant (min == max),
    // so train() takes the scale=1.0 fallback. quantize() must then map the
    // constant value to 0 (val - min == 0), never to garbage/255.
    let v = vec![0.0, 100.0];
    let quantizer = ScalarQuantizer::train(&[&v]).expect("test: valid training data");
    assert!((quantizer.scales[0] - 1.0).abs() < 1e-6);
    assert!((quantizer.scales[1] - 1.0).abs() < 1e-6);
    let qvec = quantizer.quantize(&[0.0, 100.0]);
    assert_eq!(qvec.data, vec![0, 0], "constant dims must quantize to 0");
}

#[test]
fn test_quantize_range_maps_correctly() {
    let v1 = vec![0.0, 0.0];
    let v2 = vec![10.0, 100.0];
    let quantizer = ScalarQuantizer::train(&[&v1, &v2]).expect("test: valid training data");

    // Test min values -> 0
    let q_min = quantizer.quantize(&[0.0, 0.0]);
    assert_eq!(q_min.data[0], 0);
    assert_eq!(q_min.data[1], 0);

    // The widest dimension reaches 255, the other the same part of its width.
    assert_eq!(quantizer.quantize(&[10.0, 100.0]).data, vec![26, 255]);
    assert_eq!(quantizer.quantize(&[5.0, 50.0]).data, vec![13, 128]);
}

#[test]
fn test_quantize_clamps_out_of_range() {
    let v1 = vec![0.0];
    let v2 = vec![10.0];
    let quantizer = ScalarQuantizer::train(&[&v1, &v2]).expect("test: valid training data");

    // Value below training min
    let q_low = quantizer.quantize(&[-5.0]);
    assert_eq!(q_low.data[0], 0, "Should clamp to 0");

    // Value above training max
    let q_high = quantizer.quantize(&[20.0]);
    assert_eq!(q_high.data[0], 255, "Should clamp to 255");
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
fn test_distance_l2_quantized_identical_is_zero() {
    let quantizer =
        ScalarQuantizer::train(&[&[0.0, 0.0], &[10.0, 10.0]]).expect("test: valid training data");
    let v = quantizer.quantize(&[5.0, 5.0]);

    let dist = quantizer.distance_l2_quantized(&v, &v);
    assert_eq!(dist, 0, "Distance to self should be 0");
}

#[test]
fn test_distance_l2_quantized_symmetry() {
    let quantizer =
        ScalarQuantizer::train(&[&[0.0, 0.0], &[10.0, 10.0]]).expect("test: valid training data");
    let a = quantizer.quantize(&[2.0, 3.0]);
    let b = quantizer.quantize(&[7.0, 8.0]);

    let dist_ab = quantizer.distance_l2_quantized(&a, &b);
    let dist_ba = quantizer.distance_l2_quantized(&b, &a);

    assert_eq!(dist_ab, dist_ba, "Distance should be symmetric");
}

#[test]
fn test_distance_l2_quantized_matches_scalar_reference_all_lengths() {
    // Parity guard for the chunked kernel (#1965): every length exercises a
    // different main-loop/remainder split, including 0 and non-multiples of 8.
    let quantizer =
        ScalarQuantizer::train(&[&[0.0, 0.0], &[10.0, 10.0]]).expect("test: valid training data");
    for len in 0usize..=40 {
        let a: Vec<u8> = (0..len).map(|i| ((i * 37 + 11) % 251) as u8).collect();
        let b: Vec<u8> = (0..len).map(|i| ((i * 91 + 7) % 251) as u8).collect();
        let expected = a
            .iter()
            .zip(&b)
            .map(|(&x, &y)| {
                let d = i64::from(x) - i64::from(y);
                (d * d) as u64
            })
            .sum::<u64>();
        assert_eq!(
            u64::from(quantizer.distance_l2_quantized_slice(&a, &b)),
            expected,
            "len {len}: chunked kernel must equal the scalar reference"
        );
    }
}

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
    let quantizer = Arc::new(
        ScalarQuantizer::train(&[&[0.0, 0.0], &[10.0, 10.0]]).expect("test: valid training data"),
    );
    let mut store = QuantizedVectorStore::new(quantizer.clone(), 100);

    store.push(&[2.0, 3.0]);
    store.push(&[7.0, 8.0]);

    assert_eq!(store.len(), 2);

    let v0 = store.get(0).expect("Should have index 0");
    let v1 = store.get(1).expect("Should have index 1");

    // [2.0, 3.0] -> round(2.0*25.5)=51, round(3.0*25.5)=round(76.5)=77
    assert_eq!(v0.data, vec![51, 77]);
    // [7.0, 8.0] -> round(7.0*25.5)=179, round(8.0*25.5)=204
    assert_eq!(v1.data, vec![179, 204]);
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

    // Verify it's the expected quantized value (~127)
    assert!((i32::from(slice[0]) - 127).abs() <= 1);
    assert!((i32::from(slice[1]) - 127).abs() <= 1);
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
