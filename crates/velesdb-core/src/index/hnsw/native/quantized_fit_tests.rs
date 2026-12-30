//! What the codes of a quantized graph are fitted to: the rows it holds.

use super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::graph::NativeHnsw;
use super::super::quantization::ScalarQuantizer;
use super::super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
#[cfg(feature = "persistence")]
use super::super::rabitq_precision::RaBitQCodec;
use super::super::sq8_precision::Sq8Codec;
use crate::distance::DistanceMetric;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

type Backend<C> = QuantizedPrecisionHnsw<CachedSimdDistance, C>;

const DIMENSION: usize = 32;

fn empty_graph(metric: DistanceMetric) -> NativeHnsw<CachedSimdDistance> {
    let engine = CachedSimdDistance::new_prenormalized(metric, DIMENSION);
    NativeHnsw::new(engine, 16, 100, 4_000)
}

/// `count` rows of independent coordinates, each within its dimension's width.
fn rows_within(widths: &[f32], count: usize) -> Vec<Vec<f32>> {
    let mut draw = StdRng::seed_from_u64(7);
    let mut within = |width: &f32| width * (draw.random::<f32>() - 0.5);
    (0..count)
        .map(|_| widths.iter().map(&mut within).collect())
        .collect()
}

/// Of the ten best rows beside every fiftieth of `rows`, the share `search` finds.
/// Node `n` is row `n`.
fn found_by<C: TraversalCodec>(
    graph: &Backend<C>,
    rows: &[Vec<f32>],
    search: impl Fn(&[f32]) -> Vec<(usize, f32)>,
) -> f64 {
    let engine = &graph.inner.distance;
    let queries: Vec<&Vec<f32>> = rows.iter().step_by(50).collect();
    let found_beside = |query: &&Vec<f32>| {
        let distances = rows.iter().map(|row| engine.distance(query, row));
        let mut all: Vec<(f32, usize)> = distances.zip(0..).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let found = search(query);
        let is_found = |best: &&(f32, usize)| found.iter().any(|(node, _)| *node == best.1);
        all[..10].iter().filter(is_found).count()
    };
    let found: usize = queries.iter().map(found_beside).sum();
    #[allow(clippy::cast_precision_loss)]
    let share = found as f64 / (10 * queries.len()) as f64;
    share
}

/// [`found_by`] a search by codes, `ef_search` wide.
fn found_at<C: TraversalCodec>(ef_search: usize, graph: &Backend<C>, rows: &[Vec<f32>]) -> f64 {
    let ratio = C::DEFAULT_OVERSAMPLING;
    found_by(graph, rows, |query| {
        graph.search_bounded(query, 10, ef_search, ratio, 0)
    })
}

/// [`found_at`] an ordinary width.
fn found_by_codes<C: TraversalCodec>(graph: &Backend<C>, rows: &[Vec<f32>]) -> f64 {
    found_at(100, graph, rows)
}

/// The graph `rows` make, inserted in order.
fn filled<C: TraversalCodec>(metric: DistanceMetric, rows: &[Vec<f32>]) -> Backend<C> {
    let graph = Backend::<C>::from_inner(empty_graph(metric), DIMENSION);
    for row in rows {
        graph.insert(row).expect("test: inserted");
    }
    assert!(graph.is_quantizer_trained());
    graph
}

/// Rows whose centre moves by its own width every hundred rows.
fn drifting_rows(count: usize) -> Vec<Vec<f32>> {
    let moved = |(at, row): (usize, Vec<f32>)| {
        #[allow(clippy::cast_precision_loss)]
        let by = at as f32 * 0.01;
        row.iter().map(|x| x + by).collect()
    };
    let still = rows_within(&[1.0; DIMENSION], count);
    still.into_iter().enumerate().map(moved).collect()
}

/// A dimension counts in the codes for what it counts in the distance, however
/// wide the others are.
#[test]
fn sq8_ranks_rows_whose_dimensions_differ_in_width() {
    let widths: Vec<f32> = (0..DIMENSION).map(|d| [0.1, 1.0, 10.0][d % 3]).collect();
    let rows = rows_within(&widths, 2_000);
    let found = found_by_codes(&filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows), &rows);
    assert!(found >= 0.95, "found {found}");
}

/// A few rows far from all the others do not set the scale.
#[test]
fn sq8_ranks_rows_beside_a_few_far_ones() {
    let mut rows = rows_within(&[1.0; DIMENSION], 2_000);
    for far in [401, 1_303] {
        rows[far].iter_mut().for_each(|x| *x *= 1_000.0);
    }
    let found = found_by_codes(&filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows), &rows);
    assert!(found >= 0.95, "found {found}");
}

/// A graph loaded with fewer rows than the training asks for, then grown, finds
/// what a graph grown at once does: every row has its own code.
fn check_rows_loaded_untrained<C: TraversalCodec>() {
    let rows = rows_within(&[1.0; DIMENSION], 2_000);
    let loaded = empty_graph(DistanceMetric::Euclidean);
    for row in &rows[..500] {
        loaded.insert(row).expect("test: inserted");
    }
    let graph = Backend::<C>::from_inner(loaded, DIMENSION);
    for row in &rows[500..] {
        graph.insert(row).expect("test: inserted");
    }

    assert!(graph.is_quantizer_trained());
    let at_once = filled::<C>(DistanceMetric::Euclidean, &rows);
    let (found, expected) = (
        found_by_codes(&graph, &rows),
        found_by_codes(&at_once, &rows),
    );
    assert!(found >= expected - 0.05, "found {found} of {expected}");
}

#[test]
fn sq8_codes_the_rows_loaded_before_its_training() {
    check_rows_loaded_untrained::<Sq8Codec>();
}

#[test]
#[cfg(feature = "persistence")]
fn rabitq_codes_the_rows_loaded_before_its_training() {
    check_rows_loaded_untrained::<RaBitQCodec>();
}

/// Rows that leave the range of the first thousand are told apart.
#[test]
fn sq8_follows_rows_that_leave_the_first_range() {
    let rows = drifting_rows(4_000);
    let found = found_by_codes(&filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows), &rows);
    assert!(found >= 0.95, "found {found}");
}

/// How many quantizers a graph went through while `rows` were inserted.
fn fits_over(rows: &[Vec<f32>]) -> usize {
    let graph = Backend::<Sq8Codec>::from_inner(empty_graph(DistanceMetric::Euclidean), DIMENSION);
    let mut last: Option<Arc<ScalarQuantizer>> = None;
    let mut fits = 0;
    for row in rows {
        graph.insert(row).expect("test: inserted");
        let now = graph.trained_quantizer();
        let same = match (&last, &now) {
            (Some(last), Some(now)) => Arc::ptr_eq(last, now),
            (last, now) => last.is_none() && now.is_none(),
        };
        fits += usize::from(!same);
        last = now;
    }
    fits
}

/// Rows that stay in the range are coded once; the worst drift codes them again
/// a bounded number of times: once per sixty-fourth of growth.
#[test]
fn sq8_codes_rows_again_only_when_they_leave_the_range() {
    assert_eq!(fits_over(&rows_within(&[1.0; DIMENSION], 4_000)), 1);
    let looks = std::iter::successors(Some(1_000), |rows| Some(rows + rows / 64));
    let at_most = looks.take_while(|rows| *rows <= 4_000).count();
    let fits = fits_over(&drifting_rows(4_000));
    assert!(
        (2..=at_most).contains(&fits),
        "{fits} fits, {at_most} looks"
    );
}

/// A quantizer with a scale per dimension, as saved before 9.0.0, is replaced by
/// one trained on the rows; with no row, there is none to use.
#[test]
fn sq8_replaces_a_quantizer_with_a_scale_per_dimension() {
    let mut old = ScalarQuantizer::train(&[&[0.0; DIMENSION], &[1.0; DIMENSION]]).expect("test");
    old.scales[3] *= 2.0;
    let old = Arc::new(old);
    let empty = Backend::<Sq8Codec>::from_inner(empty_graph(DistanceMetric::Euclidean), DIMENSION);
    assert!(!empty
        .install_trained_sq8(Arc::clone(&old))
        .expect("test: no row"));
    assert!(!empty.is_quantizer_trained());

    empty.insert(&[0.5; DIMENSION]).expect("test: inserted");
    assert!(empty
        .install_trained_sq8(Arc::clone(&old))
        .expect("test: one row"));
    let used = empty.trained_quantizer().expect("test: trained");
    assert!(used.has_one_scale());
}

/// An installed quantizer the rows have already left is replaced at the next look.
#[test]
fn sq8_holds_an_installed_quantizer_against_every_row() {
    let rows = drifting_rows(2_100);
    let graph = filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows[..2_000]);
    let first: Vec<&[f32]> = rows[..1_000].iter().map(Vec::as_slice).collect();
    let stale = ScalarQuantizer::train(&first).expect("test: trained");
    assert!(graph
        .install_trained_sq8(Arc::new(stale))
        .expect("test: installed"));

    for row in &rows[2_000..] {
        graph.insert(row).expect("test: inserted");
    }
    let found = found_by_codes(&graph, &rows);
    assert!(found >= 0.95, "found {found}");
}

/// Insertions from several threads while the range moves: every row keeps its own
/// code through the fits.
#[test]
fn sq8_keeps_codes_aligned_when_fitted_under_concurrent_insertions() {
    let rows = drifting_rows(3_000);
    let graph = Backend::<Sq8Codec>::from_inner(empty_graph(DistanceMetric::Euclidean), DIMENSION);
    let next = AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                while let Some(row) = rows.get(next.fetch_add(1, Ordering::Relaxed)) {
                    graph.insert(row).expect("test: inserted");
                    assert!(!graph.search_bounded(row, 1, 50, 4, 0).is_empty());
                }
            });
        }
    });

    assert_eq!(graph.len(), rows.len());
    let quantizer = graph.trained_quantizer().expect("test: trained");
    for node in 0..rows.len() {
        let code_of = |row: &[f32]| quantizer.quantize(row).data;
        let expected = graph
            .inner
            .vectors
            .read()
            .as_ref()
            .and_then(|rows| rows.get(node))
            .map(code_of);
        let code = graph
            .codes
            .read()
            .as_ref()
            .and_then(|codes| codes.store.get(node));
        assert_eq!(code.map(|code| code.data), expected, "node {node}");
    }
}

/// A wider search finds more: what it reached is ranked by the vectors, and not
/// only the first few by codes that cannot tell them apart.
#[test]
#[cfg(feature = "persistence")]
fn rabitq_finds_more_when_it_searches_wider() {
    let rows = rows_within(&[1.0; DIMENSION], 2_000);
    let graph = filled::<RaBitQCodec>(DistanceMetric::Euclidean, &rows);
    let (narrow, wide) = (found_at(64, &graph, &rows), found_at(800, &graph, &rows));
    assert!(narrow < 0.9 && wide >= 0.99, "{narrow} then {wide}");
}

/// Rows of unit length that end up close to each other, in a range the first ones
/// set: many have codes one or two apart. A wide search by them still finds what
/// one by the vectors does.
#[test]
fn sq8_finds_what_the_vectors_do_among_rows_its_codes_confuse() {
    let (noise, way) = (
        rows_within(&[1.0; DIMENSION], 4_000),
        rows_within(&[1.0; DIMENSION], 1),
    );
    let unit = |(at, row): (usize, &Vec<f32>)| {
        #[allow(clippy::cast_precision_loss)]
        let far = at as f32 / 200.0;
        let moved: Vec<f32> = row
            .iter()
            .zip(&way[0])
            .map(|(x, w)| 0.3 * x + w * far)
            .collect();
        let norm = moved.iter().map(|x| x * x).sum::<f32>().sqrt();
        moved.iter().map(|x| x / norm).collect()
    };
    let rows: Vec<Vec<f32>> = noise.iter().enumerate().map(unit).collect();
    let graph = filled::<Sq8Codec>(DistanceMetric::Cosine, &rows);

    let by_codes = found_at(1_000, &graph, &rows);
    let by_vectors = found_by(&graph, &rows, |query| graph.inner.search(query, 10, 1_000));
    assert!(by_codes >= by_vectors - 0.01, "{by_codes} of {by_vectors}");
}
