//! What the walk down the upper layers reaches, on layers linked by hand.

use super::super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::super::layer::{Layer, NodeId};
use super::super::layers::Layers;
use super::super::NativeHnsw;
use super::{BY_PRODUCT, IN_SPACE, MAX_PROBES};
use crate::distance::DistanceMetric;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::ops::Range;
use std::sync::atomic::Ordering;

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

/// How many of 500 best rows searches miss, among 2,000 of `dimension`
/// coordinates inserted in the order they drift, over the draws `seeds`.
fn missed_among_drifting_rows(
    metric: DistanceMetric,
    dimension: usize,
    links: usize,
    seeds: Range<u64>,
) -> Vec<usize> {
    let missed = |seed| {
        let mut draw = StdRng::seed_from_u64(seed);
        let mut at = vec![0.0; dimension];
        let mut row = || {
            at = beside(&mut draw, &at, 0.6);
            beside(&mut draw, &at, 1.0)
        };
        let rows: Vec<Vec<f32>> = (0..2_000).map(|_| row()).collect();
        let graph = NativeHnsw::new(
            CachedSimdDistance::new(metric, dimension),
            links,
            60,
            rows.len(),
        );
        for row in &rows {
            graph.insert(row).expect("test: inserted");
        }
        let missed = |row: &Vec<f32>| {
            let query = beside(&mut draw, row, 1.0);
            let mut all: Vec<NodeId> = (0..rows.len()).collect();
            let distance = |&node: &NodeId| graph.distance.distance(&query, &rows[node]);
            all.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
            let found = graph.search(&query, 10, 60);
            10 - found
                .iter()
                .filter(|(node, _)| all[..10].contains(node))
                .count()
        };
        rows.iter().step_by(40).map(missed).sum()
    };
    seeds.map(missed).collect()
}

/// Rows inserted in the order they drift are found: a walk down that keeps one
/// row stops in another region than theirs, at insertion or in a search.
#[test]
fn rows_inserted_in_the_order_they_drift_are_found() {
    let missed = missed_among_drifting_rows(DistanceMetric::Euclidean, 16, 6, 0..8);
    assert!(missed.iter().sum::<usize>() <= 20, "by draw: {missed:?}");
}

/// Under `DotProduct` they need the wide walk by the products, and the several
/// rows it enters the next layer by.
#[test]
fn drifting_rows_are_found_by_an_inner_product_search() {
    let missed = missed_among_drifting_rows(DistanceMetric::DotProduct, 32, 4, 0..10);
    assert!(missed.iter().sum::<usize>() <= 90, "by draw: {missed:?}");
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
