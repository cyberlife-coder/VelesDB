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

/// Makes `row` 300 times wider.
fn widen(row: &mut [f32]) {
    for value in row {
        *value *= 300.0;
    }
}

/// Asserts that a graph of `rows` finds by its codes what it finds by its vectors.
fn assert_ranked(shape: &str, rows: &[Vec<f32>]) {
    let graph = filled::<Sq8Codec>(DistanceMetric::Euclidean, rows);
    let by_codes = found_by_codes(&graph, rows);
    let by_vectors = found_by(&graph, rows, |query| graph.inner.search(query, 10, 100));
    let least = by_vectors - 0.02;
    assert!(by_codes >= least, "{shape}: {by_codes} of {by_vectors}");
}

/// One value of a few rows, far out in one dimension, does not blur the others.
#[test]
fn sq8_ranks_rows_beside_far_values_of_one_dimension() {
    for one_in in [1_000, 200, 50] {
        let mut rows = rows_within(&[1.0; DIMENSION], 3_000);
        for row in rows.iter_mut().skip(7).step_by(one_in) {
            row[3] = 10_000.0;
        }
        assert_ranked(&format!("one row in {one_in}"), &rows);
    }
}

/// The first thousand rows are far wider than the next ones.
#[test]
fn sq8_ranks_narrow_rows_after_wide_ones() {
    let mut rows = rows_within(&[1.0; DIMENSION], 4_000);
    for row in &mut rows[..1_000] {
        widen(row);
    }
    assert_ranked("wide first", &rows);
}

/// Rows of two sources in turn, one of them far wider: a sample at a regular distance
/// would hold rows of that one only.
#[test]
fn sq8_ranks_rows_of_two_sources_in_turn() {
    let mut rows = rows_within(&[1.0; DIMENSION], 4_000);
    for row in rows.iter_mut().step_by(4) {
        widen(row);
    }
    assert_ranked("one row in four is wide", &rows);
}

/// Most rows are too wide for the codes to tell the others apart: a search beside one
/// of those goes by the vectors.
#[test]
fn sq8_ranks_the_narrow_rows_of_a_wide_graph() {
    let mut rows = rows_within(&[1.0; DIMENSION], 3_000);
    for (at, row) in rows.iter_mut().enumerate() {
        // The rows searched beside stay narrow.
        if at % 5 != 0 {
            widen(row);
        }
    }
    assert_ranked("four rows in five are wide", &rows);
}

/// `count` rows in ten groups, nearer to each other in a group than the codes tell apart.
fn tight_groups(count: usize) -> Vec<Vec<f32>> {
    let centres = rows_within(&[1.0; DIMENSION], 10);
    let apart = rows_within(&[0.01; DIMENSION], count);
    let beside = |(at, row): (usize, &Vec<f32>)| -> Vec<f32> {
        row.iter()
            .zip(&centres[at % 10])
            .map(|(x, c)| x + c)
            .collect()
    };
    apart.iter().enumerate().map(beside).collect()
}

/// Which of a tight group are the nearest is for the vectors to say.
#[test]
fn sq8_ranks_rows_of_tight_groups() {
    assert_ranked("groups of 300", &tight_groups(3_000));
}

/// Codes that leave most searches in doubt are left aside, and only those.
#[test]
fn sq8_leaves_its_codes_aside_when_they_tell_no_row_apart() {
    for (rows, aside) in [
        (tight_groups(3_000), true),
        (rows_within(&[1.0; DIMENSION], 3_000), false),
    ] {
        let graph = filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows);
        // Too few rows for the codes to serve: they have not been tried.
        assert!(!graph.are_codes_aside.load(Ordering::Relaxed));
        graph.try_codes();
        assert_eq!(graph.are_codes_aside.load(Ordering::Relaxed), aside);
    }
}

/// The codes are tried when the graph is large enough for them to serve, and when they
/// are made for one that is.
#[test]
fn sq8_tries_its_codes_from_the_size_they_serve_at() {
    let least = Sq8Codec::DEFAULT_MIN_INDEX_SIZE;
    let engine = CachedSimdDistance::new(DistanceMetric::Euclidean, DIMENSION);
    let graph = NativeHnsw::new(engine, 4, 16, least);
    let graph = Backend::<Sq8Codec>::from_inner(graph, DIMENSION);
    let rows = tight_groups(least);
    for row in &rows[..least - 1] {
        graph.insert(row).expect("test: inserted");
    }
    assert!(!graph.are_codes_aside.load(Ordering::Relaxed));
    graph.insert(&rows[least - 1]).expect("test: inserted");
    assert!(graph.are_codes_aside.load(Ordering::Relaxed));

    let quantizer = graph.trained_quantizer().expect("test: trained");
    graph.are_codes_aside.store(false, Ordering::Relaxed);
    assert!(graph.install_trained_sq8(quantizer).expect("test: coded"));
    assert!(graph.are_codes_aside.load(Ordering::Relaxed));
}

/// One dimension, a date for one, varies a thousand times more than the others: a step
/// of it is as wide as they are.
#[test]
fn sq8_ranks_rows_spread_along_one_dimension() {
    let mut widths = [1.0; DIMENSION];
    widths[0] = 1_000.0;
    assert_ranked("one wide dimension", &rows_within(&widths, 4_000));
}

/// One dimension moves on, the others stay.
#[test]
fn sq8_ranks_rows_that_drift_in_one_dimension() {
    let mut rows = rows_within(&[1.0; DIMENSION], 4_000);
    for (row, moved) in rows.iter_mut().zip(drifting_rows(4_000)) {
        row[5] = moved[5];
    }
    assert_ranked("one dimension drifts", &rows);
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
/// a bounded number of times: once per quarter of growth.
#[test]
fn sq8_codes_rows_again_only_when_they_leave_the_range() {
    assert_eq!(fits_over(&rows_within(&[1.0; DIMENSION], 4_000)), 1);
    let looks = std::iter::successors(Some(1_000), |rows| Some(rows + rows / 4));
    let at_most = looks.take_while(|rows| *rows <= 4_000).count();
    let fits = fits_over(&drifting_rows(4_000));
    assert!(
        (2..=at_most).contains(&fits),
        "{fits} fits, {at_most} looks"
    );
}

/// The quantizer is held against the rows once more at each quarter of growth.
#[test]
fn the_rows_are_looked_at_again_at_each_quarter_of_growth() {
    let rows = rows_within(&[1.0; DIMENSION], 1_250);
    let graph = filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows[..1_249]);
    assert_eq!(graph.next_look.load(Ordering::Relaxed), 1_250);
    graph.insert(&rows[1_249]).expect("test: inserted");
    assert_eq!(graph.next_look.load(Ordering::Relaxed), 1_562);
}

#[test]
fn a_graph_is_looked_at_when_its_codes_begin_to_serve() {
    for (rows, next) in [
        (500, 1_000),
        (1_000, 1_250),
        (9_000, 10_000),
        (10_000, 12_500),
    ] {
        assert_eq!(super::look_after(rows, 10_000), next, "after {rows}");
    }
    assert_eq!(super::look_after(0, 0), 1_000);
}

/// One row in four comes from a source of its own: so does one in four of the sample,
/// where rows at a regular distance would all be of one source.
#[test]
fn a_sample_holds_each_source_in_proportion() {
    let mut rows = rows_within(&[1.0; DIMENSION], 4_000);
    for row in rows.iter_mut().step_by(4) {
        widen(row);
    }
    let sample = filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows).sample(super::SAMPLE);
    let wide = sample
        .iter()
        .filter(|row| row.iter().any(|x| x.abs() > 1.0));
    let wide = wide.count();
    assert_eq!(sample.len(), 1_000);
    assert!((200..=300).contains(&wide), "{wide} of 1,000");
}

/// The quantizer in use once `installed` is, on a graph of `rows`.
fn used_after_install(installed: &Arc<ScalarQuantizer>, rows: &[Vec<f32>]) -> Arc<ScalarQuantizer> {
    let inner = empty_graph(DistanceMetric::Euclidean);
    for row in rows {
        inner.insert(row).expect("test: inserted");
    }
    let graph = Backend::<Sq8Codec>::from_inner(inner, DIMENSION);
    let is_installed = graph.install_trained_sq8(Arc::clone(installed));
    assert!(is_installed.expect("test: coded"));
    graph.trained_quantizer().expect("test: trained")
}

/// A quantizer that suits the rows is used as it is, that of a version that took the
/// whole extent of each dimension included. One a far value has widened is replaced,
/// once there are rows enough to train on.
#[test]
fn sq8_replaces_an_installed_quantizer_that_does_not_suit_the_rows() {
    let rows = rows_within(&[1.0; DIMENSION], 1_200);
    let scales = vec![255.0; DIMENSION];
    let fine = Arc::new(ScalarQuantizer::of_scales(
        vec![-0.5; DIMENSION],
        scales.clone(),
    ));
    assert!(Arc::ptr_eq(&used_after_install(&fine, &rows), &fine));

    let mut widened = scales;
    widened[3] = 0.02;
    let widened = Arc::new(ScalarQuantizer::of_scales(vec![-0.5; DIMENSION], widened));
    assert!(!Arc::ptr_eq(&used_after_install(&widened, &rows), &widened));
    let few = used_after_install(&widened, &rows[..500]);
    assert!(Arc::ptr_eq(&few, &widened));
}

/// An installed quantizer the rows have already left is replaced at once.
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

/// A thread that calls `act` on `graph` while what `lock` takes is held, and what it had
/// done before that was given back.
fn beside_a_lock<'a, G, R>(
    graph: &'a Backend<Sq8Codec>,
    lock: impl FnOnce(&'a Backend<Sq8Codec>) -> G,
    act: impl FnOnce() + Send,
    seen: impl Fn(&Backend<Sq8Codec>) -> R,
) -> R {
    let held = lock(graph);
    std::thread::scope(|threads| {
        let acting = threads.spawn(act);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let seen = seen(graph);
        drop(held);
        acting.join().expect("test: no panic");
        seen
    })
}

/// No row enters the graph while the others are coded: it would have no code, and the
/// next ones that of another.
#[test]
fn sq8_inserts_no_row_while_the_others_are_coded() {
    let rows = rows_within(&[1.0; DIMENSION], 1_001);
    let graph = filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows[..1_000]);
    let insert = || {
        graph.insert(&rows[1_000]).expect("test: inserted");
    };
    assert_eq!(
        beside_a_lock(
            &graph,
            |graph| graph.install_gate.write(),
            insert,
            Backend::len
        ),
        1_000
    );
    assert_eq!(graph.len(), 1_001);
}

/// The nodes keep their numbers while a search reads the codes by them.
#[test]
fn sq8_renumbers_no_node_under_a_search() {
    let rows = rows_within(&[1.0; DIMENSION], 1_500);
    let graph = filled::<Sq8Codec>(DistanceMetric::Euclidean, &rows);
    let order = |graph: &Backend<Sq8Codec>| -> Vec<Vec<f32>> {
        let vectors = graph.inner.vectors.read();
        let vector = |node| vectors.as_ref().and_then(|rows| rows.get(node));
        (0..rows.len())
            .filter_map(|node| vector(node).map(<[f32]>::to_vec))
            .collect()
    };
    let reorder = || {
        let moved = graph.reorder_for_locality().expect("test: reordered");
        assert!(moved.is_some(), "PREMISE: nodes are renumbered");
    };
    assert_eq!(
        beside_a_lock(&graph, |graph| graph.codes.read(), reorder, order),
        rows
    );
    assert_ne!(order(&graph), rows);
}

/// A graph no quantizer can be trained on is searched by its vectors, and the training
/// is tried again at twice the size only.
#[test]
fn sq8_waits_before_it_trains_again_after_a_failure() {
    let mut rows = rows_within(&[1.0; DIMENSION], 1_100);
    rows[5][3] = f32::NAN;
    let graph = Backend::<Sq8Codec>::from_inner(empty_graph(DistanceMetric::Euclidean), DIMENSION);
    for row in &rows[..1_000] {
        graph.insert(row).expect("test: inserted");
    }
    assert!(!graph.is_quantizer_trained());
    assert_eq!(graph.next_look.load(Ordering::Relaxed), 2_000);
    for row in &rows[1_000..] {
        graph.insert(row).expect("test: inserted");
    }
    assert_eq!(graph.next_look.load(Ordering::Relaxed), 2_000);
    assert_eq!(graph.search(&rows[1_050], 1, 50)[0].0, 1_050);
}

/// A wider search finds more: what it reached is ranked by the vectors, and not
/// only the first few by codes that cannot tell them apart.
#[test]
#[cfg(feature = "persistence")]
fn rabitq_finds_more_when_it_searches_wider() {
    let rows = rows_within(&[1.0; DIMENSION], 2_000);
    let graph = filled::<RaBitQCodec>(DistanceMetric::Euclidean, &rows);
    let (narrow, wide) = (found_at(16, &graph, &rows), found_at(800, &graph, &rows));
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
