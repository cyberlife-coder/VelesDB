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
    /// A row that holds a NaN has no code.
    fn encode_push((): &(), row: &[f32], store: &mut Vec<u32>) -> crate::error::Result<()> {
        if row.iter().any(|x| x.is_nan()) {
            return Err(crate::error::Error::Internal("test: no code".to_string()));
        }
        store.push(0);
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

/// The nodes have moved when a row turns out to have no code: whoever names rows
/// by node needs the move all the same, or answers the vectors of other rows.
#[test]
fn a_reorder_that_codes_no_row_still_says_where_the_nodes_went() {
    let count = 1_200;
    let engine = CachedSimdDistance::new(DistanceMetric::Euclidean, 1);
    let hnsw =
        QuantizedPrecisionHnsw::<_, Table>::new(engine, 1, 16, 100, count).expect("test: an index");
    // Not in the order of their numbers, so that a walk renumbers them.
    let rows: Vec<f32> = (0..count).map(|i| (i * 7 % count) as f32).collect();
    for row in &rows {
        hnsw.insert(&[*row]).expect("test: inserted");
    }
    let last = count - 1;
    if let Some(row) = hnsw
        .inner
        .vectors
        .write()
        .as_mut()
        .and_then(|all| all.get_mut(last))
    {
        row[0] = f32::NAN;
    }
    *hnsw.codes.write() = Some(super::super::quantized_fit::Encoded {
        quantizer: Arc::new(()),
        store: vec![0; count],
    });

    let moved = hnsw.reorder_for_locality().expect("test: the nodes moved");

    let moved = moved.expect("PREMISE: nodes are renumbered");
    assert!(
        hnsw.codes.read().is_none(),
        "no code stands for another row"
    );
    let vectors = hnsw.inner.vectors.read();
    let vector = |node| {
        vectors
            .as_ref()
            .and_then(|all| all.get(node))
            .map(|row| row[0])
    };
    for (old, new) in moved.into_iter().enumerate().take(last) {
        assert_eq!(vector(new), Some(rows[old]), "row {old}");
    }
}
