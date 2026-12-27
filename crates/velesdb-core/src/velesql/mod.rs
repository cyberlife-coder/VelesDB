//! `VelesQL` - SQL-like query language for `VelesDB`.
//!
//! `VelesQL` combines familiar SQL syntax with vector search extensions.
//!
//! # Example
//!
//! ```ignore
//! use velesdb_core::velesql::{Parser, Query, QueryCache, QueryPlan};
//!
//! // Direct parsing
//! let query = Parser::parse("SELECT * FROM documents WHERE vector NEAR $v LIMIT 10")?;
//!
//! // Cached parsing (recommended for repetitive workloads)
//! let cache = QueryCache::new(1000);
//! let query = cache.parse("SELECT * FROM documents LIMIT 10")?;
//!
//! // EXPLAIN query plan
//! let plan = QueryPlan::from_select(&query.select);
//! println!("{}", plan.to_tree());
//! ```
#![allow(clippy::doc_markdown, clippy::uninlined_format_args)]

#[cfg(test)]
mod aggregation_executor_tests;
#[cfg(test)]
mod aggregation_tests;
mod aggregator;
#[cfg(test)]
mod aggregator_tests;
mod ast;
#[cfg(test)]
mod ast_tests;
#[cfg(test)]
mod bare_alias_tests;
mod cache;
#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod cbo_tests;
mod clock;
#[cfg(test)]
mod complex_parser_tests;
mod cost_estimator;
#[cfg(test)]
mod ddl_tests;
#[cfg(test)]
mod distinct_tests;
#[cfg(test)]
mod dml_tests;
mod error;
#[cfg(test)]
mod error_tests;
mod explain;
// explain_tests exercises the REST `api_types` EXPLAIN conversions (gated with the
// server/persistence layer), so it stays persistence-gated even though `explain`
// itself is now persistence-free (P1.4).
mod collection_target;
mod ddl_options;
pub mod distinct_evaluator;
#[cfg(test)]
mod distinct_evaluator_tests;
#[cfg(test)]
mod explain_read_shape_tests;
#[cfg(all(test, feature = "persistence"))]
mod explain_tests;
mod graph_pattern;
#[cfg(test)]
mod graph_pattern_tests;
mod group_key;
#[cfg(test)]
mod groupby_tests;
mod grouped_order;
#[cfg(test)]
mod grouped_order_tests;
pub(crate) mod grouping;
#[cfg(test)]
mod grouping_tests;
mod having_eval;
#[cfg(test)]
mod having_tests;
#[cfg(test)]
mod join_extended_tests;
mod json_order;
pub mod json_path;
#[cfg(test)]
mod json_path_tests;
/// MATCH-query execution planner (persistence-free; relocated from
/// `collection::search::query` in P1.4 so the planner can compile without it).
pub mod match_planner;
#[cfg(test)]
mod match_planner_tests;
pub use ddl_options::{resolve_metric, resolve_storage_mode};
mod dml_binding;
pub use collection_target::{
    collection_param, collection_target, with_collection_param, COLLECTION_PARAM,
    MATCH_TARGET_MISSING,
};
pub use dml_binding::{
    bind_insert_row, bind_update_assignments, check_dml_where, BoundAssignments, BoundInsertRow,
    VectorColumn,
};
mod match_threshold;
pub use match_threshold::{match_threshold_keeps, validate_match_threshold};
#[cfg(test)]
mod orderby_multi_tests;
#[cfg(test)]
mod parallel_aggregation_tests;
mod param_binding;
pub use param_binding::{
    bind_condition, bind_match_clause, bind_query_condition, bind_value, bind_vector,
};
pub(crate) use param_binding::{bind_dml_value, bind_dml_vector};
mod compound_projection;
pub(crate) mod condition_tree;
mod edge_query;
mod hash_join;
mod join_row;
pub(crate) mod join_where;
mod page_window;
mod pattern_match;
pub(crate) mod pushdown;
mod quality_route;
mod query_vectors;
mod read_access;
mod read_window;
pub use read_access::{GateRead, ReadAccess};
mod read_collections;
pub(crate) use read_collections::ReadSite;
mod show_collections;
pub use show_collections::show_collections_rows;
mod truncate_row;
pub use truncate_row::truncate_row;
mod runnable;
pub use runnable::ensure_runnable;
#[cfg(feature = "persistence")]
pub(crate) use runnable::{check_runnable, ensure_aggregated, ensure_match_runnable, runnable};
mod score_context;
mod set_operation;
mod side_qualifier;
mod similarity_route;
mod similarity_threshold;
mod statement_names;
pub(crate) mod text_match;
mod vector_predicates;
pub use compound_projection::{compound_rank_inputs, project_query_rows};
#[cfg(feature = "persistence")]
pub(crate) use edge_query::literal_id;
pub use edge_query::EdgeQuery;
pub use hash_join::{hash_join, JoinKeys, JoinSide};
pub use join_row::{merge_side, scope_base, side_alias};
pub use pattern_match::{element_property, has_every_label, inline_properties_hold};
#[cfg(feature = "persistence")]
pub(crate) use quality_route::{ef_to_quality, quality_that_runs};
pub use query_vectors::{match_query_vectors, select_query_vectors, QueryVectorTarget};
pub use score_context::{
    evaluate_arithmetic, evaluate_let_bindings, is_builtin_score_variable, ScoreContext,
};
pub use set_operation::{
    compound_window, execute_compound, operand_queries, row_key, CompoundWindow,
};
pub(crate) use side_qualifier::resolve_base_qualifiers;
pub use side_qualifier::{base_alias, base_side};
#[cfg(feature = "persistence")]
pub(crate) use similarity_route::needs_exact_similarity_scan;
pub use similarity_threshold::{similarity_holds, SIMILARITY_EQ_TOLERANCE};
pub use statement_names::resolve_names;
pub use vector_predicates::{
    payload_vector, validate_vector_predicates, METADATA_MATCH_SCORE, PRIMARY_VECTOR_FIELD,
};
mod parser;
#[cfg(test)]
mod parser_tests;
mod planner;
#[cfg(test)]
mod planner_tests;
mod projection_item;
pub(crate) mod row_projection;
pub use row_projection::project_vector_group;
mod handle_read;
#[cfg(test)]
mod handle_read_tests;
#[cfg(test)]
mod projection_parser_tests;
mod query_stats;
mod validation;
mod validation_anchor;
#[cfg(test)]
mod validation_anchor_tests;
mod validation_compound;
mod validation_fusion;
mod validation_limit;
mod validation_match_order;
#[cfg(test)]
mod validation_match_order_tests;
mod validation_match_where;
#[cfg(test)]
mod validation_match_where_tests;
mod validation_near;
#[cfg(test)]
mod validation_near_tests;
#[cfg(test)]
mod validation_parity_tests;
mod validation_subquery;
#[cfg(test)]
mod validation_subquery_tests;
#[cfg(test)]
mod validation_tests;
mod validation_types;
#[cfg(test)]
mod validation_types_tests;
mod validation_with;
#[cfg(test)]
mod validation_with_tests;
pub mod window_evaluator;
#[cfg(test)]
mod window_function_tests;

#[cfg(test)]
mod aggregation_params_tests;
#[cfg(test)]
mod fusion_clause_tests;
#[cfg(test)]
mod let_clause_tests;
#[cfg(test)]
mod pr_review_bugfix_tests;
#[cfg(test)]
mod quantization_hints_tests;
#[cfg(test)]
mod self_join_tests;
#[cfg(test)]
mod set_operations_tests;
#[cfg(test)]
mod similarity_tests;
#[cfg(test)]
mod train_tests;
#[cfg(test)]
mod velesql_v2_integration_tests;
#[cfg(test)]
mod with_options_tests;

#[cfg(test)]
mod admin_ddl_tests;
#[cfg(test)]
mod flush_tests;
#[cfg(test)]
mod index_ddl_tests;
#[cfg(test)]
mod introspection_tests;

#[cfg(test)]
mod clause_edge_tests;
#[cfg(test)]
mod comment_tests;
#[cfg(test)]
mod contains_mode_tests;
#[cfg(test)]
mod dml_extended_tests;
#[cfg(test)]
mod dml_v2_tests;
#[cfg(test)]
mod graph_query_tests;
#[cfg(test)]
mod like_edge_tests;
#[cfg(test)]
mod match_text_extended_tests;
#[cfg(test)]
mod negative_edge_tests;
#[cfg(test)]
mod operator_edge_tests;
#[cfg(test)]
mod temporal_extended_tests;

pub use aggregator::{AggregateResult, Aggregator};
// Explicit AST exports (replaces `pub use ast::*` — prevents accidental internal type leakage)
pub use ast::{
    // Admin (VelesQL v3.6 -- FLUSH)
    AdminStatement,
    // Aggregation
    AggregateArg,
    AggregateFunction,
    AggregateType,
    // DDL (VelesQL v3.3 -- used by database ddl_executor)
    AlterCollectionStatement,
    AnalyzeStatement,
    // Arithmetic (EPIC-042)
    ArithmeticExpr,
    ArithmeticOp,
    // Conditions (used by server, python, wasm, cli)
    BetweenCondition,
    // SELECT
    Column,
    // JOIN
    ColumnRef,
    CompareOp,
    Comparison,
    // Top-level query types
    CompoundQuery,
    Condition,
    // Values (used by cli, wasm)
    ContainsCondition,
    ContainsMode,
    ContainsTextCondition,
    CorrelatedColumn,
    CreateCollectionKind,
    CreateCollectionStatement,
    CreateIndexStatement,
    DdlStatement,
    // DML (used by database execute_dml)
    DeleteEdgeStatement,
    DeleteStatement,
    // Introspection (VelesQL v3.4 -- SHOW/DESCRIBE/EXPLAIN)
    DescribeCollectionStatement,
    DistinctMode,
    DmlStatement,
    DropCollectionStatement,
    DropIndexStatement,
    // Fusion
    FlushStatement,
    FusionClause,
    FusionConfig,
    FusionStrategyType,
    // Geospatial (Issue #514)
    GeoBboxCondition,
    GeoDistanceCondition,
    GraphCollectionParams,
    GraphMatchPredicate,
    GraphSchemaMode,
    GroupByClause,
    HavingClause,
    HavingCondition,
    InCondition,
    InsertEdgeStatement,
    // Graph query extensions (VelesQL v3.5 Phase 5)
    InsertNodeStatement,
    InsertStatement,
    IntervalUnit,
    IntervalValue,
    IntrospectionStatement,
    IsNullCondition,
    JoinClause,
    JoinCondition,
    JoinType,
    // LET clause (v1.10 Phase 3)
    LetBinding,
    LikeCondition,
    LogicalOp,
    MatchCondition,
    MixedProjectionRef,
    OrderByExpr,
    // Window functions (Issue #386)
    OverClause,
    // WITH clause
    QuantizationMode,
    Query,
    // Result shape of a statement (single source for the bindings)
    QueryResultKind,
    SchemaDefinition,
    SelectColumns,
    SelectEdgesStatement,
    SelectOrderBy,
    SelectStatement,
    SetOperator,
    SimilarityCondition,
    SimilarityOrderBy,
    SimilarityScoreExpr,
    SparseVectorExpr,
    SparseVectorSearch,
    Subquery,
    TemporalExpr,
    // TRAIN statement
    TrainStatement,
    TruncateStatement,
    TypedWindowFunction,
    TypedWindowOrderBy,
    UpdateAssignment,
    UpdateStatement,
    Value,
    VectorCollectionParams,
    VectorExpr,
    VectorFusedSearch,
    VectorSearch,
    WindowFunction,
    WindowFunctionRef,
    WindowFunctionType,
    WindowFunctions,
    WindowOrderBy,
    WindowOrderKey,
    WindowOrderRef,
    WindowOrders,
    WithClause,
    WithOption,
    WithValue,
    // Implicit LIMIT contract (every SELECT without LIMIT)
    DEFAULT_SELECT_LIMIT,
    MAX_SELECT_LIMIT,
};
pub use graph_pattern::*;
// Re-export match_clause parser functions for benchmarks
pub use cache::{CacheStats, QueryCache};
pub use error::{ParseError, ParseErrorKind};
// Consumed only by the persistence-gated select dispatcher; keep gated so the
// planner-only build stays warning-clean (P1.4).
#[cfg(feature = "persistence")]
pub(crate) use explain::strip_vector_predicates;
pub use explain::{
    build_leaf_node_stats, decide_filter_strategy, fallback_selectivity_threshold,
    set_fallback_selectivity_threshold, ActualStats, AggregatePlan, ExplainOutput,
    FeedbackCalibration, FilterDecisionMode, FilterPlan, FilterStrategy, FusionInfo, GroupByPlan,
    IndexLookupPlan, IndexType, JoinPlanNode, LimitPlan, MatchTraversalPlan, NodeStats, OffsetPlan,
    PlanNode, PlanStep, PlanStepKind, QueryPlan, SetOperationPlan, SortPlan, TableScanPlan,
    VectorSearchPlan, DEFAULT_FALLBACK_SELECTIVITY_THRESHOLD, EXACT_FULL_SCAN_MAX_SELECTIVITY,
    EXACT_POST_FILTER_MIN_SELECTIVITY,
};
pub use grouping::{row_field, GroupInput, GroupOutput, Grouper};
#[cfg(feature = "persistence")]
pub(crate) use handle_read::written_name;
pub use handle_read::{
    ensure_plannable, ensure_read_only, planned_statement, read_on_collection, scope_to_collection,
};
#[cfg(feature = "persistence")]
pub(crate) use json_order::compare_number_literal;
pub(crate) use json_order::compare_numbers;
pub use json_order::{compare_json_values, compare_scores};
pub use parser::Parser;
pub use planner::{
    Cost, CostEstimator, ExecutionStrategy, QueryPlanner, QueryStats, SelectivityMethod,
};
pub use projection_item::{parse_projection_item, parse_property_path, ProjectionItem};
pub use validation::{QueryValidator, ValidationConfig, ValidationError, ValidationErrorKind};
pub use validation_match_where::{match_near, refuse_vector_beside_near};
pub use validation_with::reads_with_option;
