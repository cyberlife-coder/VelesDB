//! The strategy a graph-anchored `NEAR` records for `EXPLAIN ANALYZE`
//! (`executed_filter_strategy`): few anchors are scored exactly, more go
//! through the index as a bitmap, and each says which it was.

use std::collections::HashSet;
use std::sync::Arc;

use super::ANCHORED_EXACT_SCORE_MAX;
use crate::collection::search::query::QuerySearchOptions;
use crate::collection::Collection;
use crate::guardrails::ExecutedStrategyCell;
use crate::velesql::FilterStrategy;
use crate::{DistanceMetric, Point};

/// The strategy an anchored read of `anchors` ids records, its rows checked.
/// Points 1..=8 exist; an anchor past them holds no point.
fn recorded(anchors: usize) -> Option<FilterStrategy> {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    let points = (1..=8_u8).map(|id| Point::new(u64::from(id), vec![1.0, f32::from(id)], None));
    collection.upsert(points).expect("test: upsert");
    let probe = Arc::new(ExecutedStrategyCell::default());
    let options = QuerySearchOptions {
        executed_strategy_probe: Some(probe.clone()),
        ..QuerySearchOptions::default()
    };
    let anchors: HashSet<u64> = (1..).take(anchors).collect();
    let hits = collection
        .search_near_with_anchor_ids(&[1.0, 1.0], &anchors, None, 3, &options)
        .expect("test: anchored read");
    assert_eq!(hits.len(), 3);
    probe.get()
}

#[test]
fn few_anchors_are_recorded_as_an_exact_prefilter() {
    assert_eq!(recorded(4), Some(FilterStrategy::PreFilterExact));
}

#[test]
fn anchors_past_the_exact_bound_are_recorded_as_a_bitmap_prefilter() {
    let strategy = recorded(ANCHORED_EXACT_SCORE_MAX + 1);
    assert_eq!(strategy, Some(FilterStrategy::PreFilter));
}
