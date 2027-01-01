//! How many candidates of a search by codes are ranked by their vectors.

use super::super::admitted::{Cut, Sure};
use super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::graph::NativeHnsw;
use super::super::layer::NodeId;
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

/// 2,000 even rows in so many copies each, and the queries that follow them in the
/// same draw.
fn even_rows<C: TraversalCodec>(
    copies: usize,
) -> (QuantizedPrecisionHnsw<Counted, C>, Vec<Vec<f32>>) {
    let engine = Counted {
        engine: CachedSimdDistance::new(DistanceMetric::Euclidean, DIMENSION),
        asked: AtomicUsize::new(0),
    };
    let graph = NativeHnsw::new(engine, 16, 100, 2_000);
    let graph = QuantizedPrecisionHnsw::<_, C>::from_inner(graph, DIMENSION);
    let mut draw = StdRng::seed_from_u64(3);
    let mut row = || -> Vec<f32> { (0..DIMENSION).map(|_| draw.random()).collect() };
    for _ in 0..2_000 / copies {
        let row = row();
        for _ in 0..copies {
            graph.insert(&row).expect("test: inserted");
        }
    }
    assert!(graph.is_quantizer_trained());
    let queries = (0..50).map(|_| row()).collect();
    (graph, queries)
}

/// How many vectors a search `width` wide of the 10 best nodes `admits` lets through
/// reads. The way down the upper layers is among them.
fn vectors_read<C: TraversalCodec>(width: usize, admits: impl Fn(NodeId) -> bool) -> usize {
    read_among(&even_rows::<C>(1), width, admits)
}

fn read_among<C: TraversalCodec>(
    (graph, queries): &(QuantizedPrecisionHnsw<Counted, C>, Vec<Vec<f32>>),
    width: usize,
    admits: impl Fn(NodeId) -> bool,
) -> usize {
    let asked = &graph.inner.distance.asked;
    asked.store(0, Ordering::Relaxed);
    for query in queries {
        let bounds = (C::DEFAULT_OVERSAMPLING, 0);
        let found = graph.search_within(bounds, query, Cut::At(10), Sure::of(10), width, &admits);
        assert_eq!(found.nodes.len(), 10);
        assert!(found.nodes.iter().all(|&(node, _)| admits(node)));
    }
    asked.load(Ordering::Relaxed) / queries.len()
}

/// `sq8` codes bound the distance they stand for: a search stops reading vectors
/// when no one left can be among the best.
#[test]
fn an_sq8_search_reads_no_more_vectors_than_its_codes_leave_in_doubt() {
    let read = vectors_read::<Sq8Codec>(800, |_| true);
    assert!((40..=160).contains(&read), "{read} vectors a search");
}

/// A search for all the rows it is wide for leaves room past the last of them: the codes
/// settle it without a second search by the vectors.
#[test]
fn an_sq8_search_as_wide_as_its_page_goes_by_the_codes() {
    let (graph, queries) = even_rows::<Sq8Codec>(1);
    graph.inner.distance.asked.store(0, Ordering::Relaxed);
    for query in &queries {
        assert_eq!(graph.search_bounded(query, 50, 50, 2, 0).len(), 50);
    }
    let read = graph.inner.distance.asked.load(Ordering::Relaxed) / queries.len();
    assert!((50..=170).contains(&read), "{read} vectors a search");
}

/// A filter leaves fewer nodes than the page asks for. The codes settle the ten best of
/// them, and not the last one: a search that must be sure of it goes by the vectors,
/// unless it is asked again.
#[test]
fn an_sq8_search_short_of_nodes_is_sure_of_those_it_must_be() {
    let (graph, queries) = even_rows::<Sq8Codec>(1);
    let read = |sure| {
        graph.inner.distance.asked.store(0, Ordering::Relaxed);
        for query in &queries {
            let admits = |node| node % 5 == 0;
            let found = graph.search_within((2, 0), query, Cut::At(100), sure, 200, admits);
            assert!((11..100).contains(&found.nodes.len()));
        }
        graph.inner.distance.asked.load(Ordering::Relaxed) / queries.len()
    };
    let (ten, all) = (read(Sure::of(10)), read(Sure::of(100)));
    assert!(all > 4 * ten, "{ten} for ten, {all} for all");
    assert!(read(Sure::of(100).or_asked_again_below(100)) <= ten);
}

/// A search that reached every node has left none out.
#[test]
fn an_sq8_search_of_every_node_goes_by_the_codes() {
    let (graph, queries) = even_rows::<Sq8Codec>(1);
    graph.inner.distance.asked.store(0, Ordering::Relaxed);
    assert_eq!(
        graph.search_bounded(&queries[0], 2_000, 50, 2, 0).len(),
        2_000
    );
    let read = graph.inner.distance.asked.load(Ordering::Relaxed);
    assert!((2_000..=2_100).contains(&read), "{read} vectors");
}

/// A search narrower than the trials of the codes ask for reads none: its whole walk is
/// by the vectors.
#[test]
fn a_search_too_narrow_for_the_codes_goes_by_the_vectors() {
    let rows = even_rows::<Sq8Codec>(1);
    rows.0.least_widths.set(200, 2_000);
    let by_codes = read_among(&rows, 200, |_| true);
    rows.0.least_widths.set(201, 2_000);
    let by_vectors = read_among(&rows, 200, |_| true);
    assert!(by_vectors > 4 * by_codes, "{by_vectors}, {by_codes}");
    // The graph has twice the rows it had at these trials.
    rows.0.least_widths.set(100, 1_000);
    assert_eq!(read_among(&rows, 200, |_| true), by_codes);
    rows.0.least_widths.set(101, 1_000);
    assert_eq!(read_among(&rows, 200, |_| true), by_vectors);
}

/// No row passes the filter, which leaves every search by the codes in doubt. The one by
/// the vectors that follows is as wide, twice the rows asked for and not `ef_search`.
#[test]
fn a_search_in_doubt_goes_again_as_wide_by_the_vectors() {
    let (graph, queries) = even_rows::<Sq8Codec>(1);
    for query in &queries {
        let again = graph.search_within((2, 0), query, Cut::At(50), Sure::of(50), 64, |_| false);
        let wide = graph.search_by_vectors(query, Cut::At(50), 100, |_| false);
        assert_eq!(again.reached, wide.reached);
    }
}

/// The walk by codes reads the links from the snapshot of the graph, which it first brings
/// up to date with the rows inserted since.
#[test]
fn a_search_by_codes_refreshes_the_snapshot_of_the_links() {
    let (graph, queries) = even_rows::<Sq8Codec>(1);
    assert_eq!(graph.inner.base_csr_stats().builds, 0);
    assert_eq!(graph.search_bounded(&queries[0], 10, 50, 2, 0).len(), 10);
    assert_eq!(graph.inner.base_csr_stats().builds, 1);
}

/// Ten copies of the query are nearer than the codes can measure, and the walk ends
/// far from them: nothing is left in doubt, and the graph is not searched again.
#[test]
fn copies_of_the_query_cost_an_sq8_search_no_second_walk() {
    let (graph, _) = even_rows::<Sq8Codec>(10);
    let vectors = graph.inner.vectors.read();
    let row = |node| vectors.as_ref().and_then(|rows| rows.get(node));
    let queries = (0..50).filter_map(|i| row(40 * i).map(<[f32]>::to_vec));
    let queries = queries.collect();
    drop(vectors);
    let read = read_among(&(graph, queries), 200, |_| true);
    assert!(read <= 160, "{read} vectors a search");
}

/// `RaBitQ` codes give an estimate without a bound: all it found is read, three times
/// as many rows as the search is wide.
#[test]
#[cfg(feature = "persistence")]
fn a_rabitq_search_reads_all_it_found() {
    let read = vectors_read::<RaBitQCodec>(250, |_| true);
    assert!((750..=910).contains(&read), "{read} vectors a search");
}

/// A row the search may not return is not read: half as many are when half are
/// refused.
#[test]
#[cfg(feature = "persistence")]
fn a_refused_row_is_not_ranked_by_its_vector() {
    let read = vectors_read::<RaBitQCodec>(250, |node| node % 2 == 0);
    assert!((300..=560).contains(&read), "{read} vectors a search");
}
