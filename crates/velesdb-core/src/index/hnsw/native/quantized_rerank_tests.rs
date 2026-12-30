//! How many candidates of a search by codes are ranked by their vectors.

use super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::graph::NativeHnsw;
#[cfg(feature = "persistence")]
use super::super::rabitq_precision::RaBitQCodec;
use super::super::sq8_precision::Sq8Codec;
use super::{QuantizedPrecisionHnsw, TraversalCodec};
use crate::distance::DistanceMetric;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::sync::atomic::{AtomicUsize, Ordering};

const DIMENSION: usize = 32;

/// An engine that counts the distances it is asked.
struct Counted {
    engine: CachedSimdDistance,
    asked: AtomicUsize,
}

impl DistanceEngine for Counted {
    fn distance(&self, a: &[f32], b: &[f32]) -> f32 {
        self.asked.fetch_add(1, Ordering::Relaxed);
        self.engine.distance(a, b)
    }

    fn metric(&self) -> DistanceMetric {
        self.engine.metric()
    }
}

/// How many vectors a search of the 10 best among 2,000 even rows reads, 800 wide.
/// The way down the upper layers is among them.
fn vectors_read<C: TraversalCodec>() -> usize {
    let engine = Counted {
        engine: CachedSimdDistance::new(DistanceMetric::Euclidean, DIMENSION),
        asked: AtomicUsize::new(0),
    };
    let graph = NativeHnsw::new(engine, 16, 100, 2_000);
    let graph = QuantizedPrecisionHnsw::<_, C>::from_inner(graph, DIMENSION);
    let mut draw = StdRng::seed_from_u64(3);
    let mut row = || -> Vec<f32> { (0..DIMENSION).map(|_| draw.random()).collect() };
    for _ in 0..2_000 {
        graph.insert(&row()).expect("test: inserted");
    }
    assert!(graph.is_quantizer_trained());

    let asked = &graph.inner.distance.asked;
    asked.store(0, Ordering::Relaxed);
    for _ in 0..50 {
        let found = graph.search_bounded(&row(), 10, 800, C::DEFAULT_OVERSAMPLING, 0);
        assert_eq!(found.len(), 10);
    }
    asked.load(Ordering::Relaxed) / 50
}

/// `sq8` codes bound the distance they stand for: a search stops reading vectors
/// when no one left can be among the best.
#[test]
fn an_sq8_search_reads_no_more_vectors_than_its_codes_leave_in_doubt() {
    let read = vectors_read::<Sq8Codec>();
    assert!((40..=160).contains(&read), "{read} vectors a search");
}

/// `RaBitQ` codes give an estimate without a bound: all it found is read.
#[test]
#[cfg(feature = "persistence")]
fn a_rabitq_search_reads_all_it_found() {
    let read = vectors_read::<RaBitQCodec>();
    assert!((800..=960).contains(&read), "{read} vectors a search");
}
