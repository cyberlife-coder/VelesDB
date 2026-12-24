//! What the predicates of a JOIN's WHERE that hold on the joined rows read:
//! their leaves decided by a set of rows — a text `MATCH`, a side's hits; a
//! graph pattern, nodes of the FROM side — bound to it, then their evaluation.
//! Which predicates those are is velesql's (`velesql::join_where`).

use crate::collection::search::query::text_match::TextHits;
use crate::velesql::condition_tree::any_subtree;
use crate::velesql::join_where::JoinSides;
use crate::velesql::text_match::map_leaves;
use crate::velesql::{Condition, SelectStatement};
use crate::{Result, SearchResult};

use super::Database;

impl Database {
    /// The `filters` a JOIN's joined rows pass, each leaf decided by a set of
    /// rows bound to it (`velesql::text_match::id_membership`) on the id of its side, which a
    /// joined row carries under the side's alias (`velesql::merge_side`): a
    /// text `MATCH` to the BM25 hits of the side its column names
    /// ([`JoinSides`], `Collection::text_match_membership`), each side's hits
    /// for a query read once; a graph pattern, which tests the FROM side's own
    /// graph, to the nodes it starts at. A row's own id says neither: it is
    /// the joined point's when no base row matched it. `select` carries the
    /// original FROM and JOIN declarations.
    ///
    /// # Errors
    ///
    /// When a joined table is no collection, a `MATCH` qualifier names no
    /// side, or a pattern cannot be walked.
    pub(super) fn bind_joined_memberships(
        &self,
        base_collection: &crate::collection::Collection,
        select: &SelectStatement,
        filters: Vec<Condition>,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Vec<Condition>> {
        let by_set =
            |leaf: &Condition| matches!(leaf, Condition::Match(_) | Condition::GraphMatch(_));
        if !filters.iter().any(|filter| any_subtree(filter, &by_set)) {
            return Ok(filters);
        }
        let sides = JoinSides::of(select);
        let mut collections = vec![base_collection.clone()];
        for join in &select.joins {
            collections.push(self.resolve_collection(&join.table)?);
        }
        let mut hits: Vec<TextHits> = collections.iter().map(|_| TextHits::default()).collect();
        let id_of = |side: usize| format!("{}.id", sides.name(side));
        let mut membership = |leaf: &Condition| {
            Ok(match leaf {
                Condition::Match(text) => {
                    let side = sides.side_of(text)?;
                    collections[side].text_match_membership(text, id_of(side), &mut hits[side])
                }
                Condition::GraphMatch(pattern) => {
                    let (id, names) = (id_of(JoinSides::BASE), &select.from_alias);
                    base_collection.graph_match_membership(pattern, id, params, names)?
                }
                other => other.clone(),
            })
        };
        let bind = |filter: &Condition| map_leaves(filter, &mut membership);
        filters.iter().map(bind).collect()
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
