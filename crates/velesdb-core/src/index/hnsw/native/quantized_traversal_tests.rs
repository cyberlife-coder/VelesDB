//! The walk over codes, on layers linked by hand and a codec that reads each
//! node's distance in a table.

use super::super::distance::{CachedSimdDistance, DistanceEngine};
use super::super::graph::descent_tests::{chained, worse_and_worse_then_the_best};
use super::super::graph::NativeHnsw;
use super::{Codes, LayerSearch, NodeId, QuantizedPrecisionHnsw, TraversalCodec};
use crate::distance::DistanceMetric;
use std::sync::Arc;

struct Table;

impl TraversalCodec for Table {
    type Quantizer = ();
    type Store = Vec<u32>;
    type Prepared = ();
    type Dist = u32;

    const MAX_DIST: u32 = u32::MAX;
    const DEFAULT_OVERSAMPLING: usize = 1;
    const DEFAULT_MIN_INDEX_SIZE: usize = 0;
    const ENCODES_PREPARED: bool = false;

    fn supports_metric(_: DistanceMetric) -> bool {
        true
    }
    fn can_train() -> bool {
        false
    }
    fn train(_: &[Vec<f32>]) -> crate::error::Result<()> {
        Ok(())
    }
    fn new_store(_: &Arc<()>, _: usize, _: usize) -> Vec<u32> {
        Vec::new()
    }
    fn encode_push((): &(), _: &[f32], _: &mut Vec<u32>) -> crate::error::Result<()> {
        Ok(())
    }
    fn prepare((): &(), _: &Self::Store, _: &[f32], _: &[f32]) -> Option<()> {
        Some(())
    }
    fn distance((): &(), store: &Vec<u32>, (): &(), node: NodeId) -> Option<u32> {
        store.get(node).copied()
    }
}

/// The nodes the base layer of `graph`, which has no link, is entered by for the
/// query `[1.0]`, by their distance in `codes`.
fn entered_by(graph: NativeHnsw<CachedSimdDistance>, codes: &[u32]) -> Vec<NodeId> {
    let engine = CachedSimdDistance::new(graph.distance.metric(), 1);
    let count = codes.len();
    let mut hnsw =
        QuantizedPrecisionHnsw::<_, Table>::new(engine, 1, 16, 100, count).expect("test: an index");
    hnsw.inner = graph;
    let codes = Codes {
        quantizer: &(),
        store: &codes.to_vec(),
        query: &(),
    };
    let found = hnsw.search_layer_quantized(&[1.0], &codes, count);
    found.into_iter().map(|found| found.node).collect()
}

/// The base layer is entered where the exact search enters it, wherever the codes
/// would lead.
#[test]
fn a_search_by_codes_enters_where_the_exact_one_does() {
    for metric in [DistanceMetric::DotProduct, DistanceMetric::Euclidean] {
        let graph = chained(metric, &worse_and_worse_then_the_best(10));
        let exact = graph.base_entry_points(&[1.0], 1).expect("not empty");
        let codes: Vec<u32> = (0..11).map(|node| 20 - node).collect();

        let entered = entered_by(graph, &codes);

        let mut expected = exact.to_vec();
        expected.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(entered, expected, "{metric:?}: the best by its code first");
    }
}

/// How many nodes a search `width` wide expands when the first three it sees are its
/// best and lead to worse ones only.
fn expanded(width: usize, patience: usize) -> usize {
    let codes = Codes::<Table> {
        quantizer: &(),
        store: &vec![1, 2, 3, 9, 9, 9, 9],
        query: &(),
    };
    let mut search = LayerSearch::new(&codes, (width, patience), 7);
    search.see([0, 1, 2].into_iter());
    let mut expanded = 0;
    while let Some(node) = search.next() {
        search.see((node + 3..7).take(1));
        expanded += 1;
    }
    expanded
}

/// A search with its page full stops once as many nodes in a row as it has patience for
/// led to none better. One whose page is not full goes on.
#[test]
fn a_search_by_codes_stops_when_it_finds_no_better() {
    for (width, patience, nodes) in [(3, 0, 3), (3, 1, 1), (3, 2, 2), (3, 9, 3), (9, 1, 7)] {
        assert_eq!(expanded(width, patience), nodes, "{width} wide, {patience}");
    }
}
