//! Introspection executor for `VelesQL` v3.4.
//!
//! Handles SHOW COLLECTIONS, DESCRIBE COLLECTION, and EXPLAIN by
//! delegating to existing [`Database`] APIs.

use crate::collection::AnyCollection;
use crate::velesql::IntrospectionStatement;
use crate::{Result, SearchResult};

use super::read_authorization::GateDecisions;
use super::Database;

impl Database {
    /// Dispatches an introspection statement to the appropriate executor.
    ///
    /// `decisions` is the enclosing statement's gate memo (issue #2588): an
    /// `EXPLAIN`'s inner query is decided at the gate like any read, so its
    /// plan build here replays those answers rather than consulting the
    /// observer a second time.
    ///
    /// # Errors
    ///
    /// Returns an error if the target collection does not exist (DESCRIBE)
    /// or if the inner query is invalid (EXPLAIN).
    pub(super) fn execute_introspection(
        &self,
        stmt: &IntrospectionStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        match stmt {
            IntrospectionStatement::ShowCollections => Ok(self.show_collections()),
            IntrospectionStatement::DescribeCollection(desc) => {
                self.execute_describe_collection(&desc.name)
            }
            IntrospectionStatement::Explain(inner_query) => {
                self.execute_explain_introspection(inner_query, params, decisions)
            }
        }
    }

    /// Executes `SHOW COLLECTIONS` -- lists all collections with their types
    /// ([`crate::velesql::show_collections_rows`]).
    fn show_collections(&self) -> Vec<SearchResult> {
        let held = self.list_collections().into_iter().filter_map(|name| {
            let kind = kind_of(&self.collection_if_open(&name)?);
            Some((name, kind))
        });
        crate::velesql::show_collections_rows(held)
            .into_iter()
            .map(|(id, row)| SearchResult::new(crate::Point::metadata_only(id, row), 0.0))
            .collect()
    }

    /// Executes `DESCRIBE COLLECTION <name>` -- returns collection metadata.
    ///
    /// # Errors
    ///
    /// Returns `CollectionNotFound` if the collection does not exist.
    fn execute_describe_collection(&self, name: &str) -> Result<Vec<SearchResult>> {
        let payload = build_describe_payload(name, &self.find_collection(name)?);
        let result = SearchResult::new(crate::Point::metadata_only(0, payload), 0.0);
        Ok(vec![result])
    }

    /// Executes `EXPLAIN <query>` -- returns the query plan as a result.
    ///
    /// # Errors
    ///
    /// What [`Database::explain_query`] returns: the inner query is invalid
    /// or refused, or names a collection that does not exist.
    fn execute_explain_introspection(
        &self,
        inner_query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        let plan = self.explain_query_ctx(inner_query, params, decisions)?;
        let plan_json = serde_json::to_value(&plan)
            .unwrap_or_else(|_| serde_json::json!({"error": "failed to serialize plan"}));

        let mut payload = serde_json::Map::new();
        payload.insert("plan".to_string(), plan_json);
        payload.insert(
            "tree".to_string(),
            serde_json::Value::String(plan.to_tree()),
        );

        let result = SearchResult::new(
            crate::Point::metadata_only(0, serde_json::Value::Object(payload)),
            0.0,
        );
        Ok(vec![result])
    }
}

/// The type of a collection as `SHOW COLLECTIONS` and `DESCRIBE` name it.
fn kind_of(collection: &AnyCollection) -> &'static str {
    match collection {
        AnyCollection::Vector(_) => "vector",
        AnyCollection::Graph(_) => "graph",
        AnyCollection::Metadata(_) => "metadata",
    }
}

/// The row `DESCRIBE` answers for `collection`: its name, its type, its number
/// of points, and the dimension and metric of a vector one.
fn build_describe_payload(name: &str, collection: &AnyCollection) -> serde_json::Value {
    let mut payload = serde_json::json!({ "name": name, "type": kind_of(collection) });
    if let AnyCollection::Vector(vector) = collection {
        payload["dimension"] = vector.dimension().into();
        payload["metric"] = format!("{:?}", vector.metric()).into();
    }
    payload["point_count"] = collection.point_count().into();
    payload
}
