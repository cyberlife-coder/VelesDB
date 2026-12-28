//! What the walk down the upper layers reaches, on layers linked by hand.

use super::super::super::distance::CachedSimdDistance;
use super::super::super::layer::{Layer, NodeId};
use super::super::layers::Layers;
use super::super::NativeHnsw;
use super::{WALK_ENTRIES, WALK_WIDTH};
use crate::distance::DistanceMetric;
use std::sync::atomic::Ordering;

/// Layers over `count` nodes whose one upper layer links each node to the next.
fn chain(count: usize) -> Layers {
    let upper = Layer::at_level(1, count);
    link_in_a_chain(&upper, count);
    Layers::new(vec![Layer::new_base(count), upper])
}

fn link_in_a_chain(layer: &Layer, count: usize) {
    for node in 1..count {
        layer.set_neighbors(node - 1, vec![node]);
    }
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
    let worse = WALK_WIDTH - 1;
    let graph = chained(
        DistanceMetric::DotProduct,
        &worse_and_worse_then_the_best(worse),
    );
    let entries = graph.descend(&[1.0], 0);
    let expected: Vec<NodeId> = [worse].into_iter().chain(0..WALK_ENTRIES - 1).collect();
    assert_eq!(entries.as_slice(), expected);
}

/// It stops all the same: a layer is not searched whole.
#[test]
fn an_inner_product_descent_ends_at_its_width() {
    let worse = WALK_WIDTH + 1;
    let graph = chained(
        DistanceMetric::DotProduct,
        &worse_and_worse_then_the_best(worse),
    );
    let expected: Vec<NodeId> = (0..WALK_ENTRIES).collect();
    assert_eq!(graph.descend(&[1.0], 0).as_slice(), expected);
}

/// Under a distance in space one node goes down, the nearest.
#[test]
fn another_descent_keeps_one_row() {
    let graph = chained(DistanceMetric::Euclidean, &[5.0, 4.0, 3.0, 9.0, 1.0]);
    assert_eq!(graph.descend(&[0.0], 0).as_slice(), [2]);
}

/// Rows along one axis, whose product with a query along the other is zero, then
/// a row beside that query. They come nearer and nearer to the origin, but for one,
/// farther than them all, that a walk meets before it is full.
fn at_right_angles_then_beside_the_query() -> Vec<[f32; 2]> {
    let steps = 2 * WALK_WIDTH;
    let mut rows: Vec<_> = (0..steps).map(|i| [(steps - i) as f32, 0.0]).collect();
    rows[WALK_WIDTH / 2] = [2.0 * steps as f32, 0.0];
    rows.push([0.0, 1.5]);
    rows
}

/// No product says which way a group at right angles lies: the walk by nearness
/// in space goes there, past a farther row, through the upper layers and through
/// the base one.
#[test]
fn an_inner_product_search_enters_by_the_rows_near_the_query_too() {
    let rows = at_right_angles_then_beside_the_query();
    let rows: Vec<&[f32]> = rows.iter().map(<[f32; 2]>::as_slice).collect();
    let last = rows.len() - 1;
    let graph = graph_of(DistanceMetric::DotProduct, &rows);
    let query = [0.0, 1.0];
    assert!(!graph.descend(&query, 0).contains(&last), "by the products");

    let from_above = graph.base_entry_points(&query, 1).expect("not empty");
    assert!(from_above.contains(&last), "{from_above:?}");

    graph.with_layers_read(|layers| link_in_a_chain(&layers[0], rows.len()));
    graph.max_layer.store(0, Ordering::Relaxed);
    let in_base = graph.base_entry_points(&query, 1).expect("not empty");
    let nearest = (0..WALK_ENTRIES).map(|i| last - i);
    let expected: Vec<NodeId> = [0].into_iter().chain(nearest).collect();
    assert_eq!(in_base.as_slice(), expected);
}
