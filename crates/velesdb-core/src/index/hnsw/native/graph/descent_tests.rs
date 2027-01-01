//! What the walk down the upper layers reaches, on layers linked by hand.

use super::super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::super::layer::{Layer, NodeId};
use super::super::layers::Layers;
use super::super::NativeHnsw;
use super::{BY_PRODUCT, IN_SPACE, MAX_PROBES};
use crate::distance::DistanceMetric;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Layers over `count` nodes whose one upper layer links each node to the next.
fn chain(count: usize) -> Layers {
    let upper = Layer::at_level(1, count);
    for node in 1..count {
        upper.set_neighbors(node - 1, vec![node]);
    }
    Layers::new(vec![Layer::new_base(count), upper])
}

/// A graph of 1-d rows, the one upper layer a chain entered by its first.
pub(in crate::index::hnsw::native) fn chained(
    metric: DistanceMetric,
    rows: &[f32],
) -> NativeHnsw<CachedSimdDistance> {
    let rows: Vec<&[f32]> = rows.iter().map(std::slice::from_ref).collect();
    graph_of(metric, &rows)
}

/// A graph of `rows`, the one upper layer a chain entered by its first.
fn graph_of(metric: DistanceMetric, rows: &[&[f32]]) -> NativeHnsw<CachedSimdDistance> {
    let engine = CachedSimdDistance::new(metric, rows[0].len());
    let mut graph = NativeHnsw::new(engine, 16, 100, rows.len());
    graph.allocate_batch(rows).expect("test: place");
    graph.count.store(rows.len(), Ordering::Relaxed);
    graph.layers = chain(rows.len());
    graph.entry_point.store(0, Ordering::Release);
    graph.max_layer.store(1, Ordering::Relaxed);
    graph
}

/// Rows each worse than the one before, then the best behind them all.
pub(in crate::index::hnsw::native) fn worse_and_worse_then_the_best(worse: usize) -> Vec<f32> {
    let falling = (0..worse).map(|i| 5.0 - i as f32 * 0.01);
    falling.chain([100.0]).collect()
}

/// Under `DotProduct` the walk goes past rows worse than the one it stands on,
/// and hands the next layer the best it met, the best first.
#[test]
fn an_inner_product_descent_passes_worse_rows() {
    let worse = BY_PRODUCT.width - 1;
    let graph = chained(
        DistanceMetric::DotProduct,
        &worse_and_worse_then_the_best(worse),
    );
    let entries = graph.descend(&[1.0], 0);
    let expected: Vec<NodeId> = [worse]
        .into_iter()
        .chain(0..BY_PRODUCT.entries - 1)
        .collect();
    assert_eq!(entries.as_slice(), expected);
}

/// It stops all the same: a layer is not searched whole.
#[test]
fn an_inner_product_descent_ends_at_its_width() {
    let worse = BY_PRODUCT.width + 1;
    let graph = chained(
        DistanceMetric::DotProduct,
        &worse_and_worse_then_the_best(worse),
    );
    let expected: Vec<NodeId> = (0..BY_PRODUCT.entries).collect();
    assert_eq!(graph.descend(&[1.0], 0).as_slice(), expected);
}

/// Under a distance in space it passes farther rows too, a narrower walk of
/// them, and an insertion goes down as a search does.
#[test]
fn a_descent_in_space_passes_farther_rows() {
    for (farther, last_is_reached) in [(IN_SPACE.width - 1, true), (IN_SPACE.width + 1, false)] {
        let going_away = (0..farther).map(|i| 2.0 + i as f32 * 0.01);
        let rows: Vec<f32> = going_away.chain([1.0]).collect();
        let graph = chained(DistanceMetric::Euclidean, &rows);

        let entries = graph.descend(&[0.0], 0);

        assert_eq!(entries.len(), IN_SPACE.entries);
        assert_eq!(entries[0] == farther, last_is_reached, "{entries:?}");
        assert_eq!(graph.entry_above(&[0.0], 0, 0), entries[0]);
    }
}

/// Under `DotProduct` an insertion goes down by nearness in space, where a search
/// goes by the products first.
#[test]
fn an_inner_product_insertion_goes_down_by_nearness_in_space() {
    let graph = chained(DistanceMetric::DotProduct, &[5.0, 4.0, 3.0, 9.0, 1.0]);
    assert_eq!(graph.descend(&[1.0], 0)[0], 3);
    assert_eq!(graph.entry_above(&[1.0], 0, 0), 4);
}

/// Rows along one axis, whose product with a query along the other is zero, then
/// a row beside that query. They come nearer and nearer to the origin, but for one,
/// farther than them all, that a walk meets before it is full.
fn at_right_angles_then_beside_the_query() -> Vec<[f32; 2]> {
    let steps = 2 * BY_PRODUCT.width;
    let mut rows: Vec<_> = (0..steps).map(|i| [(steps - i) as f32, 0.0]).collect();
    rows[IN_SPACE.width / 2] = [2.0 * steps as f32, 0.0];
    rows.push([0.0, 1.5]);
    rows
}

/// No product says which way a group at right angles lies: the walk by nearness
/// in space goes there, past a farther row, and the base layer is entered by the
/// nearest rows it met too.
#[test]
fn an_inner_product_search_enters_by_the_rows_near_the_query_too() {
    let rows = at_right_angles_then_beside_the_query();
    let rows: Vec<&[f32]> = rows.iter().map(<[f32; 2]>::as_slice).collect();
    let last = rows.len() - 1;
    let graph = graph_of(DistanceMetric::DotProduct, &rows);
    let query = [0.0, 1.0];
    assert!(!graph.descend(&query, 0).contains(&last), "by the products");

    let entries = graph.base_entry_points(&query, 1).expect("not empty");
    let nearest: Vec<NodeId> = (0..IN_SPACE.entries).map(|i| last - i).collect();
    assert_eq!(entries[BY_PRODUCT.entries..], nearest);
}

/// A row at most half of `by` away from `at` along each axis.
fn beside(draw: &mut StdRng, at: &[f32], by: f32) -> Vec<f32> {
    let step = |x: &f32| x + by * (draw.random::<f32>() - 0.5);
    at.iter().map(step).collect()
}

/// 2,000 rows, each a step away from the one before.
fn drifting(draw: &mut StdRng, dimension: usize) -> Vec<Vec<f32>> {
    let mut at = vec![0.0; dimension];
    let mut row = || {
        at = beside(draw, &at, 0.6);
        beside(draw, &at, 1.0)
    };
    (0..2_000).map(|_| row()).collect()
}

/// 3,000 rows that drift, the last seventh back where the first began.
fn coming_back(draw: &mut StdRng) -> Vec<Vec<f32>> {
    let mut at = beside(draw, &[0.0; 32], 4.0);
    let mut step = || {
        at = beside(draw, &at, 0.4);
        at.clone()
    };
    let mut walked: Vec<Vec<f32>> = (0..3_000).map(|_| step()).collect();
    walked.rotate_left(3_000 / 7);
    walked.iter().map(|at| beside(draw, at, 1.0)).collect()
}

/// A graph of `rows`, inserted in their order.
fn inserted<D: DistanceEngine>(engine: D, links: usize, rows: &[Vec<f32>]) -> NativeHnsw<D> {
    let graph = NativeHnsw::new(engine, links, 60, rows.len());
    for row in rows {
        graph.insert(row).expect("test: inserted");
    }
    graph
}

/// How many of their 500 best rows 50 searches beside `rows` miss.
fn missed(metric: DistanceMetric, links: usize, rows: &[Vec<f32>], draw: &mut StdRng) -> usize {
    let graph = inserted(CachedSimdDistance::new(metric, rows[0].len()), links, rows);
    let missed_beside = |row: &Vec<f32>| {
        let query = beside(draw, row, 1.0);
        let distances = rows.iter().map(|row| graph.distance.distance(&query, row));
        let mut all: Vec<(f32, NodeId)> = distances.zip(0..).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let found = graph.search(&query, 10, 60);
        let is_found = |best: &&(f32, NodeId)| found.iter().any(|(node, _)| *node == best.1);
        10 - all[..10].iter().filter(is_found).count()
    };
    rows.iter()
        .step_by(rows.len() / 50)
        .map(missed_beside)
        .sum()
}

/// Rows inserted in the order they drift are found: a walk down that keeps one
/// row stops in another region than theirs, at insertion or in a search.
#[test]
fn rows_inserted_in_the_order_they_drift_are_found() {
    let by_draw = (0..8).map(|seed| {
        let mut draw = StdRng::seed_from_u64(seed);
        let rows = drifting(&mut draw, 16);
        missed(DistanceMetric::Euclidean, 6, &rows, &mut draw)
    });
    let missed: Vec<usize> = by_draw.collect();
    assert!(missed.iter().sum::<usize>() <= 20, "by draw: {missed:?}");
}

/// Under `DotProduct` they need the wide walk by the products, and the several
/// rows it enters the next layer by.
#[test]
fn drifting_rows_are_found_by_an_inner_product_search() {
    let by_draw = (0..10).map(|seed| {
        let mut draw = StdRng::seed_from_u64(seed);
        let rows = drifting(&mut draw, 32);
        missed(DistanceMetric::DotProduct, 4, &rows, &mut draw)
    });
    let missed: Vec<usize> = by_draw.collect();
    assert!(missed.iter().sum::<usize>() <= 90, "by draw: {missed:?}");
}

/// A small group that comes back after a larger one is found: a walk half as
/// wide, or that enters the next layer by one row, misses more of these draws
/// than the bound allows.
#[test]
fn rows_that_come_back_after_a_larger_group_are_found() {
    let by_draw = (6..10).map(|seed| {
        let mut draw = StdRng::seed_from_u64(seed);
        let rows = coming_back(&mut draw);
        missed(DistanceMetric::Cosine, 6, &rows, &mut draw)
    });
    let missed: Vec<usize> = by_draw.collect();
    assert!(missed.iter().sum::<usize>() <= 14, "by draw: {missed:?}");
}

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

/// What the way down costs a search, over a base layer of 2,000 rows.
#[test]
fn the_walk_down_measures_few_rows() {
    let rows = drifting(&mut StdRng::seed_from_u64(0), 32);
    let engine = Counted {
        engine: CachedSimdDistance::new(DistanceMetric::Euclidean, 32),
        asked: AtomicUsize::new(0),
    };
    let graph = inserted(engine, 16, &rows);
    graph.distance.asked.store(0, Ordering::Relaxed);

    for row in rows.iter().step_by(40) {
        graph.base_entry_points(row, 1).expect("not empty");
    }

    let each = graph.distance.asked.load(Ordering::Relaxed) / 50;
    assert!((1..=50).contains(&each), "{each} distances a search");
}

/// The probes a search asks for enter the base layer with the rows found.
#[test]
fn random_probes_enter_the_base_layer_too() {
    let graph = chained(
        DistanceMetric::Euclidean,
        &worse_and_worse_then_the_best(400),
    );
    let entries = |probes| {
        graph
            .base_entry_points(&[5.0], probes)
            .expect("not empty")
            .len()
    };
    assert_eq!(entries(1), IN_SPACE.entries);
    let most = (0..20).map(|_| entries(4)).max();
    assert_eq!(most, Some(IN_SPACE.entries + MAX_PROBES));
}
