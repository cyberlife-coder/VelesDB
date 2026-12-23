//! What the predicates of a JOIN's WHERE that hold on the joined rows read:
//! their text `MATCH` leaves bound to a side's hits, then their evaluation.
//! Which predicates those are is velesql's (`velesql::join_where`).

use crate::collection::search::query::text_match::TextHits;
use crate::velesql::join_where::JoinSides;
use crate::{Result, SearchResult};

use super::Database;

impl Database {
    /// The `filters` a JOIN's joined rows pass, each text `MATCH` bound to
    /// the BM25 hits of the side its column names ([`JoinSides`]) on that
    /// side's id, which a joined row carries under the side's alias
    /// (`velesql::merge_side`) — through the one membership routine every
    /// binding of a `MATCH` writes (`Collection::text_match_membership`),
    /// each side's hits for a query read once. `select` carries the original
    /// FROM and JOIN declarations.
    ///
    /// # Errors
    ///
    /// When a joined table is no collection, or a `MATCH` qualifier names
    /// no side.
    pub(super) fn bind_post_join_text_matches(
        &self,
        base_collection: &crate::collection::Collection,
        select: &crate::velesql::SelectStatement,
        filters: Vec<crate::velesql::Condition>,
    ) -> Result<Vec<crate::velesql::Condition>> {
        use crate::velesql::text_match;
        if !filters.iter().any(text_match::holds_text_match) {
            return Ok(filters);
        }
        let sides = JoinSides::of(select);
        let mut collections = vec![base_collection.clone()];
        for join in &select.joins {
            collections.push(self.resolve_collection(&join.table)?);
        }
        let mut hits: Vec<TextHits> = collections.iter().map(|_| TextHits::default()).collect();
        let mut membership = |leaf: &crate::velesql::MatchCondition| {
            let side = sides.side_of(leaf)?;
            let column = format!("{}.id", sides.name(side));
            Ok(collections[side].text_match_membership(leaf, column, &mut hits[side]))
        };
        filters
            .iter()
            .map(|filter| text_match::bind_text_matches(filter, None, &mut membership))
            .collect()
    }

    /// Applies post-join filters to merged results.
    ///
    /// Post-join filters are cross-source predicates that reference columns
    /// from both the base collection and joined tables. They can only be
    /// evaluated after the JOIN has merged payloads from both sides.
    pub(super) fn apply_post_join_filters(
        base_collection: &crate::collection::Collection,
        mut results: Vec<SearchResult>,
        post_join_filters: &[crate::velesql::Condition],
        params: &std::collections::HashMap<String, serde_json::Value>,
        from_aliases: &[String],
    ) -> Result<Vec<SearchResult>> {
        for filter in post_join_filters {
            results = base_collection.apply_where_condition_to_results(
                results,
                filter,
                params,
                from_aliases,
            )?;
        }
        Ok(results)
    }
}
