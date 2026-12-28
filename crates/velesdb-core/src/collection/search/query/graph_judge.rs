//! The WHERE of a `NEAR` whose graph predicates its anchors do not decide:
//! one under `OR` or `NOT`, alone or beside a required one.
//!
//! A graph predicate holds for a row by its id alone, so the ids each one
//! binds are computed before the search, and the search judges every row it
//! finds by the whole WHERE as it finds it
//! (`collection/search/live.rs`). A row the WHERE refuses then takes no place
//! on the page: the read goes on until the page is full or every row it can
//! reach is read.

use std::cell::RefCell;
use std::collections::HashMap;

use super::where_eval::GraphMatchEvalCache;
use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::velesql::{Condition, GraphMatchPredicate};

/// A WHERE with graph predicates, ready to judge a search's rows.
pub(super) struct GraphJudge<'a> {
    collection: &'a Collection,
    condition: &'a Condition,
    params: &'a HashMap<String, serde_json::Value>,
    cache: RefCell<&'a mut GraphMatchEvalCache>,
    failure: RefCell<Option<Error>>,
}

impl<'a> GraphJudge<'a> {
    /// The judge of `condition`, every one of its graph `predicates`
    /// evaluated into `cache`: judging a row then walks no graph and takes no
    /// lock, as a search judges its rows under the storage guards.
    ///
    /// # Errors
    ///
    /// What the evaluation of a graph predicate returns.
    pub(super) fn new(
        collection: &'a Collection,
        condition: &'a Condition,
        predicates: &[GraphMatchPredicate],
        params: &'a HashMap<String, serde_json::Value>,
        cache: &'a mut GraphMatchEvalCache,
    ) -> Result<Self> {
        for predicate in predicates {
            cache.get_or_compute(collection, predicate, params, None)?;
        }
        Ok(Self {
            collection,
            condition,
            params,
            cache: RefCell::new(cache),
            failure: RefCell::new(None),
        })
    }

    /// Whether the WHERE holds for the row `id`, a failure to tell kept for
    /// [`Self::settle`].
    pub(super) fn admits(&self, id: u64, payload: Option<&serde_json::Value>) -> bool {
        self.collection
            .evaluate_where_condition_for_record(
                self.condition,
                id,
                payload,
                None,
                self.params,
                &mut self.cache.borrow_mut(),
                None,
            )
            .unwrap_or_else(|failure| {
                self.failure.borrow_mut().get_or_insert(failure);
                false
            })
    }

    /// `rows`, or the failure to judge one of them.
    pub(super) fn settle<T>(self, rows: T) -> Result<T> {
        self.failure.into_inner().map_or(Ok(rows), Err)
    }
}

/// How many ranked rows a search judged by a graph predicate takes as
/// candidates first for a page of `rows`: the read's candidate depth
/// ([`crate::fusion::candidate_depth`]), one depth for every page within the
/// candidate floor, at most 10 000 (never fewer than `rows`).
pub(super) fn judged_depth(rows: usize) -> usize {
    const DEPTH_CAP: usize = 10_000;
    let depth = crate::fusion::candidate_depth(rows, crate::fusion::GRAPH_JUDGED_OVERSAMPLING);
    rows.max(depth.min(DEPTH_CAP))
}
