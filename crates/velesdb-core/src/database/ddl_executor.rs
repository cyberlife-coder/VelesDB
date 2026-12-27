//! DDL executor for `VelesQL`.
//!
//! Handles CREATE/DROP COLLECTION, CREATE/DROP INDEX, ANALYZE, TRUNCATE,
//! and ALTER COLLECTION by delegating to existing [`Database`] APIs.
//!
//! DML mutations (INSERT EDGE, DELETE, DELETE EDGE, SELECT EDGES,
//! INSERT NODE) live in the sibling [`dml_executor`](super::dml_executor)
//! module.

use crate::collection::graph::{EdgeType, GraphSchema, NodeType, ValueType};
use crate::collection::Collection;
use crate::velesql::{
    AlterCollectionStatement, AnalyzeStatement, CreateCollectionKind, CreateIndexStatement,
    DdlStatement, DropIndexStatement, GraphSchemaMode, SchemaDefinition, TruncateStatement,
};
use crate::{Error, Result, SearchResult};

use super::read_authorization::GateDecisions;
use super::Database;

impl Database {
    /// Dispatches a DDL statement to the appropriate executor.
    ///
    /// # Errors
    ///
    /// Returns an error if the observer rejects the operation (RBAC)
    /// or if the collection operation itself fails.
    pub(super) fn execute_ddl(
        &self,
        ddl: &DdlStatement,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        self.authorize_ddl(ddl)?;
        match ddl {
            DdlStatement::CreateCollection(stmt) => self.execute_create_collection(stmt),
            DdlStatement::DropCollection(stmt) => self.execute_drop_collection(stmt),
            DdlStatement::CreateIndex(stmt) => self.execute_create_index(stmt),
            DdlStatement::DropIndex(stmt) => self.execute_drop_index(stmt),
            DdlStatement::Analyze(stmt) => self.execute_analyze(stmt),
            DdlStatement::Truncate(stmt) => self.execute_truncate(stmt, decisions),
            DdlStatement::AlterCollection(stmt) => self.execute_alter_collection(stmt),
        }
    }

    /// Asks the observer, when there is one, whether `ddl` may run.
    ///
    /// # Errors
    ///
    /// The observer's refusal.
    fn authorize_ddl(&self, ddl: &DdlStatement) -> Result<()> {
        let Some(observer) = &self.observer else {
            return Ok(());
        };
        let (operation, name) = ddl_operation_info(ddl);
        observer.on_ddl_request(operation, &name)
    }

    /// Executes a CREATE COLLECTION statement.
    ///
    /// Delegates to the appropriate typed creation API based on the
    /// collection kind (Vector, Graph, or Metadata).
    ///
    /// # Errors
    ///
    /// Returns an error if the collection already exists or parameters are invalid.
    fn execute_create_collection(
        &self,
        stmt: &crate::velesql::CreateCollectionStatement,
    ) -> Result<Vec<SearchResult>> {
        match &stmt.kind {
            CreateCollectionKind::Vector(params) => self.create_vector_from_ddl(&stmt.name, params),
            CreateCollectionKind::Graph(params) => self.create_graph_from_ddl(&stmt.name, params),
            CreateCollectionKind::Metadata => {
                self.create_metadata_collection(&stmt.name)?;
                Ok(Vec::new())
            }
        }
    }

    /// Creates a vector collection from DDL parameters.
    fn create_vector_from_ddl(
        &self,
        name: &str,
        params: &crate::velesql::VectorCollectionParams,
    ) -> Result<Vec<SearchResult>> {
        let metric = crate::velesql::resolve_metric(&params.metric)?;
        let storage = crate::velesql::resolve_storage_mode(params.storage.as_deref())?;

        if params.m.is_some() || params.ef_construction.is_some() {
            self.create_vector_collection_with_hnsw(
                name,
                params.dimension,
                metric,
                storage,
                params.m,
                params.ef_construction,
            )?;
        } else {
            self.create_vector_collection_with_options(name, params.dimension, metric, storage)?;
        }
        Ok(Vec::new())
    }

    /// Creates a graph collection from DDL parameters.
    fn create_graph_from_ddl(
        &self,
        name: &str,
        params: &crate::velesql::GraphCollectionParams,
    ) -> Result<Vec<SearchResult>> {
        let schema = build_graph_schema(&params.schema_mode);

        if let Some(dim) = params.dimension {
            let metric_str = params.metric.as_deref().unwrap_or("cosine");
            let metric = crate::velesql::resolve_metric(metric_str)?;
            self.create_graph_collection_with_embeddings(name, schema, dim, metric)?;
        } else {
            self.create_graph_collection(name, schema)?;
        }
        Ok(Vec::new())
    }

    /// Executes a DROP COLLECTION statement.
    ///
    /// When `IF EXISTS` is specified, silently succeeds if the collection
    /// does not exist instead of returning an error.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection does not exist (without IF EXISTS)
    /// or if the deletion itself fails.
    fn execute_drop_collection(
        &self,
        stmt: &crate::velesql::DropCollectionStatement,
    ) -> Result<Vec<SearchResult>> {
        match self.delete_collection(&stmt.name) {
            Ok(()) => Ok(Vec::new()),
            Err(Error::CollectionNotFound(_)) if stmt.if_exists => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// Executes a CREATE INDEX statement.
    ///
    /// Resolves the collection (vector or legacy) and creates a secondary
    /// `BTree` index on the specified payload field.  Index creation is
    /// idempotent -- creating the same index twice is a no-op.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection does not exist.
    fn execute_create_index(&self, stmt: &CreateIndexStatement) -> Result<Vec<SearchResult>> {
        let collection = self.resolve_writable_collection(&stmt.collection)?;
        collection.create_index(&stmt.field)?;
        Ok(Vec::new())
    }

    /// Executes a DROP INDEX statement.
    ///
    /// Resolves the collection and removes the secondary metadata index for
    /// the specified field.  Silently succeeds if no such index existed.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection does not exist.
    fn execute_drop_index(&self, stmt: &DropIndexStatement) -> Result<Vec<SearchResult>> {
        let collection = self.resolve_writable_collection(&stmt.collection)?;
        let _ = collection.drop_secondary_index(&stmt.field);
        Ok(Vec::new())
    }

    /// Executes an ANALYZE statement.
    ///
    /// Delegates to [`Database::analyze_collection`] and returns the
    /// computed statistics as a JSON payload in a single `SearchResult`.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection does not exist or analysis fails.
    fn execute_analyze(&self, stmt: &AnalyzeStatement) -> Result<Vec<SearchResult>> {
        let stats = self.analyze_collection(&stmt.collection)?;
        let stats_json = serde_json::to_value(&stats)
            .unwrap_or_else(|_| serde_json::json!({"error": "failed to serialize stats"}));
        let result = SearchResult::new(crate::Point::metadata_only(0, stats_json), 0.0);
        Ok(vec![result])
    }

    /// Executes a TRUNCATE statement.
    ///
    /// Deletes every id the collection stores, returning a payload with the
    /// count of rows deleted ([`Collection::delete_counted`](crate::collection::Collection::delete_counted)).
    /// Returns success with `deleted_count: 0` if the collection is already
    /// empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection does not exist or deletion fails.
    fn execute_truncate(
        &self,
        stmt: &TruncateStatement,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        let readable = self.readable_unscoped(&stmt.collection, decisions)?;
        // Graph collections have both nodes and edges — handle separately.
        if let Some(gc) = self.get_graph_collection(&stmt.collection) {
            return Self::truncate_graph(&gc, readable);
        }
        // Vector/legacy + metadata.
        let collection = self.resolve_writable_collection(&stmt.collection)?;
        // Every stored id, so nothing is left behind, but only the rows
        // count: what a vector collection stores for an id without a vector
        // is no row of it.
        let ids = collection.stored_ids();
        let count = if ids.is_empty() {
            0
        } else {
            collection.delete_counted(&ids)?
        };
        Ok(truncate_result(crate::velesql::truncate_row(
            readable, count, None,
        )))
    }

    /// Truncates a graph collection: removes all edges then all nodes.
    ///
    /// # Errors
    ///
    /// Returns an error if any edge or node removal fails. Edges and nodes are
    /// held to the SAME policy — before #1749 the edge half swallowed its
    /// failures while the node half propagated them, so a partial TRUNCATE
    /// could report `Ok`.
    ///
    /// TRUNCATE is not atomic and makes no rollback promise: removals that
    /// succeeded before the failure stay applied, and the error says how many
    /// those were. Nodes are deliberately left in place when an edge removal
    /// fails — deleting them anyway is what turns a surviving edge into a
    /// dangling one pointing at ids that no longer exist. A caller who may not
    /// read the graph (`readable` false) learns that it failed, not how far;
    /// a graph deleted meanwhile is [`Error::CollectionDropped`] to both.
    fn truncate_graph(
        gc: &crate::collection::GraphCollection,
        readable: bool,
    ) -> Result<Vec<SearchResult>> {
        let (edge_count, node_count) = gc.truncate().map_err(|error| {
            // One that the delete of the collection overtook counts nothing.
            if readable || matches!(error, Error::CollectionDropped(_)) {
                return error;
            }
            // The failure counts the edges and names one: the same read the
            // row withholds. Whether rows remain is one too, and some
            // failures come once every row is gone.
            Error::Storage(
                "TRUNCATE failed part-way: rows may remain (the counts are withheld: \
                 reads of the collection are denied or scoped)"
                    .to_string(),
            )
        })?;
        Ok(truncate_result(crate::velesql::truncate_row(
            readable,
            node_count,
            Some(edge_count),
        )))
    }

    /// Executes an `ALTER COLLECTION <name> SET (<key> = <value>, ...)` statement.
    ///
    /// Currently supports the `auto_reindex` (boolean) option: it attaches or
    /// re-configures an
    /// [`AutoReindexManager`](crate::collection::auto_reindex::AutoReindexManager)
    /// on the collection and persists the policy via `flush()`, so the setting
    /// survives a restart (restored automatically on the next `Collection::open`).
    ///
    /// Error/apply order: the collection existence check runs first, then EVERY
    /// option is parsed and validated ([`parse_alter_option`]) before any is
    /// applied — so a malformed later option leaves the collection untouched
    /// (no half-applied state). Validated options are then applied and persisted.
    ///
    /// # Errors
    ///
    /// Returns `Error::CollectionNotFound` for an unknown collection,
    /// `Error::Query` for an unsupported option key or unparseable value, or a
    /// storage error if persisting the change fails.
    fn execute_alter_collection(
        &self,
        stmt: &AlterCollectionStatement,
    ) -> Result<Vec<SearchResult>> {
        // Step 1: existence check.
        let collection = self.resolve_writable_collection(&stmt.collection)?;

        // Step 2: parse + validate EVERY option before mutating anything, so a
        // malformed later option never leaves earlier options half-applied.
        let options = stmt
            .options
            .iter()
            .map(|(key, value)| parse_alter_option(key, value))
            .collect::<Result<Vec<_>>>()?;

        // Step 3: apply the validated options to the live collection, then
        // persist so the change survives a restart.
        for option in options {
            option.apply(&collection);
        }
        collection.flush()?;
        Ok(Vec::new())
    }
}

/// A parsed, validated `ALTER COLLECTION SET` option ready to apply.
enum AlterOption {
    /// `auto_reindex = true|false`.
    AutoReindex(bool),
}

impl AlterOption {
    /// Applies the option's side effect to the live collection.
    fn apply(self, collection: &Collection) {
        match self {
            Self::AutoReindex(enabled) => apply_auto_reindex(collection, enabled),
        }
    }
}

// ---------------------------------------------------------------------------
// Private helper functions
// ---------------------------------------------------------------------------

/// A `TRUNCATE`'s row, when it returns one, as a statement's result.
fn truncate_result(row: Option<serde_json::Value>) -> Vec<SearchResult> {
    row.map(|payload| SearchResult::new(crate::Point::metadata_only(0, payload), 0.0))
        .into_iter()
        .collect()
}

/// Extracts the operation name and collection name from a DDL statement.
///
/// Used by the RBAC hook to identify the operation being requested.
fn ddl_operation_info(ddl: &DdlStatement) -> (&str, String) {
    match ddl {
        DdlStatement::CreateCollection(stmt) => ("CREATE", stmt.name.clone()),
        DdlStatement::DropCollection(stmt) => ("DROP", stmt.name.clone()),
        DdlStatement::CreateIndex(stmt) => ("CREATE_INDEX", stmt.collection.clone()),
        DdlStatement::DropIndex(stmt) => ("DROP_INDEX", stmt.collection.clone()),
        DdlStatement::Analyze(stmt) => ("ANALYZE", stmt.collection.clone()),
        DdlStatement::Truncate(stmt) => ("TRUNCATE", stmt.collection.clone()),
        DdlStatement::AlterCollection(stmt) => ("ALTER", stmt.collection.clone()),
    }
}

/// Maps a `VelesQL` type name string to a `ValueType`.
fn resolve_value_type(s: &str) -> ValueType {
    match s.to_uppercase().as_str() {
        "INTEGER" | "INT" => ValueType::Integer,
        "FLOAT" | "DOUBLE" => ValueType::Float,
        "BOOLEAN" | "BOOL" => ValueType::Boolean,
        "VECTOR" | "EMBEDDING" => ValueType::Vector,
        // "STRING", "TEXT", and any unrecognized type default to String.
        _ => ValueType::String,
    }
}

/// Builds a `GraphSchema` from the AST `GraphSchemaMode`.
fn build_graph_schema(mode: &GraphSchemaMode) -> GraphSchema {
    match mode {
        GraphSchemaMode::Schemaless => GraphSchema::schemaless(),
        GraphSchemaMode::Typed(definitions) => build_typed_schema(definitions),
    }
}

/// Builds a typed graph schema from a list of schema definitions.
fn build_typed_schema(definitions: &[SchemaDefinition]) -> GraphSchema {
    let mut schema = GraphSchema::new();

    for def in definitions {
        match def {
            SchemaDefinition::Node { name, properties } => {
                let props: std::collections::HashMap<String, ValueType> = properties
                    .iter()
                    .map(|(k, v)| (k.clone(), resolve_value_type(v)))
                    .collect();
                schema = schema.with_node_type(NodeType::new(name).with_properties(props));
            }
            SchemaDefinition::Edge {
                name,
                from_type,
                to_type,
            } => {
                schema = schema.with_edge_type(EdgeType::new(name, from_type, to_type));
            }
        }
    }

    schema
}

/// Parses and validates a single `ALTER COLLECTION SET` option into a typed
/// [`AlterOption`] WITHOUT applying any side effect (so the caller can validate
/// every option before mutating the collection).
///
/// Supported options: `auto_reindex` (boolean).
///
/// # Errors
///
/// Returns `Error::Query` for unknown option keys or unparseable values.
fn parse_alter_option(key: &str, value: &str) -> Result<AlterOption> {
    match key {
        "auto_reindex" => {
            let enabled = value.parse::<bool>().map_err(|_| {
                Error::Query(format!(
                    "auto_reindex must be 'true' or 'false', got '{value}'"
                ))
            })?;
            Ok(AlterOption::AutoReindex(enabled))
        }
        _ => Err(Error::Query(format!(
            "Unsupported ALTER option: '{key}'. Supported: auto_reindex"
        ))),
    }
}

/// Attaches an `AutoReindexManager` reflecting the requested enabled flag,
/// preserving any thresholds already configured on the collection.
///
/// The current policy is read and its guard dropped before `attach_auto_reindex`
/// takes its own config write lock (see `CONCURRENCY_MODEL.md` lock ordering).
fn apply_auto_reindex(collection: &Collection, enabled: bool) {
    let mut cfg = collection.config().auto_reindex_config.unwrap_or_default();
    cfg.enabled = enabled;
    let manager = std::sync::Arc::new(crate::collection::auto_reindex::AutoReindexManager::new(
        cfg,
    ));
    collection.attach_auto_reindex(manager);
}

#[cfg(test)]
#[path = "ddl_truncate_gate_tests.rs"]
mod truncate_gate_tests;
