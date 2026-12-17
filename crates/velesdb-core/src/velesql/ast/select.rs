//! SELECT statement types for VelesQL.
//!
//! This module defines the SELECT statement and related types.

use serde::{Deserialize, Serialize};
use std::fmt;

use super::aggregation::{AggregateFunction, GroupByClause, HavingClause};
use super::condition::Condition;
use super::fusion::FusionClause;
use super::join::JoinClause;
use super::values::VectorExpr;
use super::with_clause::WithClause;

/// Default `LIMIT` applied to every SELECT statement without an explicit
/// `LIMIT` clause.
///
/// VelesQL is ANN-first: a SELECT is a top-k retrieval, so every execution
/// path (vector NEAR, sparse, scalar filter, hybrid) truncates to this value
/// when no `LIMIT` is given. This differs from standard SQL, where a SELECT
/// without LIMIT returns all rows.
///
/// Exceptions (no implicit limit is applied):
/// - `MATCH ... RETURN` graph queries return all matching rows;
/// - compound queries (`UNION` / `INTERSECT` / `EXCEPT`) evaluate their
///   operands exhaustively before the set operation, and only an explicit
///   outer `LIMIT` caps the merged result.
pub const DEFAULT_SELECT_LIMIT: u64 = 10;

/// The largest `LIMIT` any engine honours: validation refuses a larger one
/// (`V024`). The fetch of a compound operand or a JOIN side is capped to it.
pub const MAX_SELECT_LIMIT: u64 = 100_000;

/// DISTINCT mode for SELECT queries (EPIC-052 US-001).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub enum DistinctMode {
    /// No deduplication.
    #[default]
    None,
    /// DISTINCT - deduplicate by all selected columns.
    All,
}

/// A SELECT statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectStatement {
    /// DISTINCT mode (EPIC-052 US-001).
    #[serde(default)]
    pub distinct: DistinctMode,
    /// Columns to select.
    pub columns: SelectColumns,
    /// Collection name (FROM clause).
    pub from: String,
    /// Aliases visible in scope: FROM alias + JOIN aliases (BUG-8 fix).
    #[serde(default)]
    pub from_alias: Vec<String>,
    /// JOIN clauses (EPIC-031 US-004).
    #[serde(default)]
    pub joins: Vec<JoinClause>,
    /// WHERE conditions.
    pub where_clause: Option<Condition>,
    /// ORDER BY clause.
    pub order_by: Option<Vec<SelectOrderBy>>,
    /// LIMIT value.
    pub limit: Option<u64>,
    /// OFFSET value.
    pub offset: Option<u64>,
    /// WITH clause.
    pub with_clause: Option<WithClause>,
    /// GROUP BY clause.
    #[serde(default)]
    pub group_by: Option<GroupByClause>,
    /// HAVING clause.
    #[serde(default)]
    pub having: Option<HavingClause>,
    /// USING FUSION clause (EPIC-040 US-005).
    #[serde(default)]
    pub fusion_clause: Option<FusionClause>,
}

/// Columns in a SELECT statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum SelectColumns {
    /// Select all columns (*).
    All,
    /// Select specific columns.
    Columns(Vec<Column>),
    /// Select aggregate functions.
    Aggregations(Vec<AggregateFunction>),
    /// Mixed: columns + aggregations + similarity scores + qualified wildcards + window functions.
    Mixed {
        /// Regular columns.
        columns: Vec<Column>,
        /// Aggregate functions.
        aggregations: Vec<AggregateFunction>,
        /// similarity() score expressions.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        similarity_scores: Vec<SimilarityScoreExpr>,
        /// Qualified wildcards (e.g., `ctx.*`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        qualified_wildcards: Vec<String>,
        /// Window function expressions (Issue #386).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        window_functions: Vec<super::window::WindowFunction>,
    },
    /// Select similarity() score only (zero-arg form).
    SimilarityScore(SimilarityScoreExpr),
    /// Select alias.* (qualified wildcard).
    QualifiedWildcard(String),
    /// Mixed projection with unambiguous window sort keys.
    MixedWithTypedWindows {
        /// Regular columns.
        columns: Vec<Column>,
        /// Aggregate functions.
        aggregations: Vec<AggregateFunction>,
        /// Projected search scores.
        similarity_scores: Vec<SimilarityScoreExpr>,
        /// Qualified wildcard aliases.
        qualified_wildcards: Vec<String>,
        /// Window functions with explicit sort keys.
        window_functions: Vec<super::TypedWindowFunction>,
    },
}

/// Borrowed mixed projection shared by legacy and typed window expressions.
#[derive(Debug, Clone, Copy)]
pub struct MixedProjectionRef<'a> {
    /// Regular columns.
    pub columns: &'a [Column],
    /// Aggregate functions.
    pub aggregations: &'a [AggregateFunction],
    /// Projected search scores.
    pub similarity_scores: &'a [SimilarityScoreExpr],
    /// Qualified wildcard aliases.
    pub qualified_wildcards: &'a [String],
    /// Window functions.
    pub window_functions: super::WindowFunctions<'a>,
}

impl SelectColumns {
    /// Borrow the mixed projection's components in either AST representation.
    #[must_use]
    pub fn mixed_projection(&self) -> Option<MixedProjectionRef<'_>> {
        match self {
            Self::Mixed {
                columns,
                aggregations,
                similarity_scores,
                qualified_wildcards,
                ..
            }
            | Self::MixedWithTypedWindows {
                columns,
                aggregations,
                similarity_scores,
                qualified_wildcards,
                ..
            } => Some(MixedProjectionRef {
                columns,
                aggregations,
                similarity_scores,
                qualified_wildcards,
                window_functions: self.window_functions(),
            }),
            _ => None,
        }
    }

    /// Borrow the regular columns of a mixed projection for alias resolution.
    pub(crate) fn mixed_columns_mut(&mut self) -> Option<&mut [Column]> {
        match self {
            Self::Mixed { columns, .. } | Self::MixedWithTypedWindows { columns, .. } => {
                Some(columns)
            }
            _ => None,
        }
    }

    /// Remove windows for deferred evaluation and return whether any were present.
    #[cfg(feature = "persistence")]
    pub(crate) fn clear_window_functions(&mut self) -> bool {
        let had_windows = !self.window_functions().is_empty();
        match self {
            Self::Mixed {
                window_functions, ..
            } => window_functions.clear(),
            Self::MixedWithTypedWindows {
                window_functions, ..
            } => window_functions.clear(),
            _ => {}
        }
        had_windows
    }

    /// Borrow all window expressions from this SELECT list.
    #[must_use]
    pub fn window_functions(&self) -> super::WindowFunctions<'_> {
        match self {
            Self::Mixed {
                window_functions, ..
            } => super::WindowFunctions::Legacy(window_functions),
            Self::MixedWithTypedWindows {
                window_functions, ..
            } => super::WindowFunctions::Typed(window_functions),
            _ => super::WindowFunctions::Legacy(&[]),
        }
    }

    /// Returns human-readable column names for display, one per SELECT-list
    /// item in grammar order.
    ///
    /// Used by Python/WASM bindings to expose the column-metadata contract.
    ///
    /// # Completeness
    ///
    /// Every SELECT-list variant must contribute exactly one entry per item
    /// it contains. Historically the `Mixed` arm dropped `similarity_scores`
    /// and `qualified_wildcards` via a `..` pattern, which silently shortened
    /// the column list for queries that combined them with regular columns —
    /// a correctness bug that was observable through Python/WASM callers
    /// reading the column count or iterating the list. That bug is now
    /// fixed; the returned list reflects the *complete* SELECT projection.
    ///
    /// **Compatibility note**: callers that previously relied on the
    /// incomplete list (e.g. hard-coded `len() == columns.len()`) will now
    /// see additional entries. The new contract is pinned by
    /// `ast_tests::test_display_names_mixed_includes_all_variants`.
    #[must_use]
    pub fn to_display_names(&self) -> Vec<String> {
        match self {
            Self::All => vec!["*".to_string()],
            Self::Columns(cols) => cols.iter().map(|c| c.name.clone()).collect(),
            Self::Aggregations(aggs) => aggs
                .iter()
                .map(|a| format!("{:?}", a.function_type))
                .collect(),
            Self::Mixed {
                columns,
                aggregations,
                similarity_scores,
                qualified_wildcards,
                ..
            }
            | Self::MixedWithTypedWindows {
                columns,
                aggregations,
                similarity_scores,
                qualified_wildcards,
                ..
            } => {
                // Order mirrors the SELECT-list grammar: columns, aggregates,
                // similarity(), qualified wildcards (`alias.*`), window
                // functions. Python/WASM bindings consume this list to expose
                // the column metadata contract, so every SELECT-list variant
                // must contribute a display name.
                let mut result: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
                result.extend(
                    aggregations
                        .iter()
                        .map(|a| format!("{:?}", a.function_type)),
                );
                result.extend(similarity_scores.iter().map(|expr| {
                    expr.alias
                        .clone()
                        .unwrap_or_else(|| "similarity".to_string())
                }));
                result.extend(qualified_wildcards.iter().map(|alias| format!("{alias}.*")));
                result.extend(
                    self.window_functions()
                        .iter()
                        .map(|wf| wf.output_name().to_owned()),
                );
                result
            }
            Self::SimilarityScore(expr) => {
                vec![expr
                    .alias
                    .clone()
                    .unwrap_or_else(|| "similarity".to_string())]
            }
            Self::QualifiedWildcard(alias) => vec![format!("{alias}.*")],
        }
    }
}

/// A `similarity()` zero-arg expression in SELECT, with optional alias.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimilarityScoreExpr {
    /// Optional alias (e.g., `similarity() AS relevance`).
    pub alias: Option<String>,
}

/// A column reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    /// Column name.
    pub name: String,
    /// Optional alias.
    pub alias: Option<String>,
}

impl Column {
    /// Creates a new column reference.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            alias: None,
        }
    }

    /// Creates a column with an alias.
    #[must_use]
    pub fn with_alias(name: impl Into<String>, alias: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            alias: Some(alias.into()),
        }
    }
}

/// ORDER BY item for sorting SELECT results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectOrderBy {
    /// Expression to order by.
    pub expr: OrderByExpr,
    /// Sort direction (true = DESC).
    pub descending: bool,
}

impl SelectOrderBy {
    /// Applies this item's direction to `ascending`, the comparison of two
    /// rows' values in ascending order. `similarity()` reads as similarity
    /// whatever the metric: under a distance metric (`higher_is_better`
    /// false) a smaller score is more similar, so `similarity() DESC` puts
    /// the nearest row first. Every other expression sorts its raw value.
    #[must_use]
    pub fn directed(
        &self,
        ascending: std::cmp::Ordering,
        higher_is_better: bool,
    ) -> std::cmp::Ordering {
        if self.higher_values_first(higher_is_better) {
            ascending.reverse()
        } else {
            ascending
        }
    }

    fn higher_values_first(&self, higher_is_better: bool) -> bool {
        let similarity = matches!(
            self.expr,
            OrderByExpr::Similarity(_) | OrderByExpr::SimilarityBare
        );
        self.descending != (similarity && !higher_is_better)
    }

    /// Orders numeric scores in the item's direction, with signed zeros tied
    /// and a NaN after every number in either direction. A row the item cannot
    /// score, such as a row without a vector under `similarity(vector, $q)`,
    /// has a null key. A null sorts last under `ASC` and first under `DESC`,
    /// whatever the metric (`VELESQL_SPEC.md`, "Value order and NULLs").
    #[must_use]
    pub fn directed_score(
        &self,
        a: Option<f32>,
        b: Option<f32>,
        higher_is_better: bool,
    ) -> std::cmp::Ordering {
        match (a, b) {
            (Some(a), Some(b)) => {
                crate::distance::rank_scores(a, b, self.higher_values_first(higher_is_better))
            }
            // A null follows the keyword, not the metric.
            _ if self.descending => crate::velesql::compare_scores(a, b).reverse(),
            _ => crate::velesql::compare_scores(a, b),
        }
    }

    /// Returns a `(column_name, direction)` pair for display.
    #[must_use]
    pub fn to_display_pair(&self) -> (String, String) {
        let dir = if self.descending { "DESC" } else { "ASC" };
        let col = match &self.expr {
            OrderByExpr::Field(f) => f.clone(),
            OrderByExpr::Similarity(_) | OrderByExpr::SimilarityBare => "similarity()".to_string(),
            OrderByExpr::Aggregate(agg) => format!("{:?}", agg.function_type),
            OrderByExpr::Arithmetic(expr) => format!("{expr}"),
        };
        (col, dir.to_string())
    }
}

/// Expression types supported in ORDER BY clause.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum OrderByExpr {
    /// Simple field reference.
    Field(String),
    /// Similarity function with field and vector args.
    Similarity(SimilarityOrderBy),
    /// Similarity zero-arg: uses pre-computed search score.
    SimilarityBare,
    /// Aggregate function.
    Aggregate(AggregateFunction),
    /// Arithmetic expression combining scores (EPIC-042).
    ///
    /// Example: `0.7 * vector_score + 0.3 * graph_score`
    Arithmetic(ArithmeticExpr),
}

/// A named score binding defined by a `LET` clause (VelesQL v1.10 Phase 3).
///
/// Each binding assigns an arithmetic expression to a name. Bindings are
/// evaluated in declaration order; later bindings may reference earlier ones.
///
/// # Example
///
/// ```sql
/// LET hybrid = 0.7 * vector_score + 0.3 * bm25_score
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LetBinding {
    /// Binding name (identifier).
    pub name: String,
    /// Expression to evaluate.
    pub expr: ArithmeticExpr,
}

/// Arithmetic expression for ORDER BY custom scoring (EPIC-042).
///
/// Supports binary operations (+, -, *, /) with numeric literals,
/// variables (field references), and similarity() function calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ArithmeticExpr {
    /// Numeric literal (e.g., `0.7`, `2`).
    Literal(f64),
    /// Score variable or field reference (e.g., `vector_score`, `price`).
    Variable(String),
    /// Similarity function call (zero-arg or with field+vector).
    Similarity(Box<OrderByExpr>),
    /// Binary operation with operator precedence.
    BinaryOp {
        /// Left operand.
        left: Box<ArithmeticExpr>,
        /// Arithmetic operator.
        op: ArithmeticOp,
        /// Right operand.
        right: Box<ArithmeticExpr>,
    },
}

/// Arithmetic operators for ORDER BY expressions (EPIC-042).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ArithmeticOp {
    /// Addition (`+`).
    Add,
    /// Subtraction (`-`).
    Sub,
    /// Multiplication (`*`).
    Mul,
    /// Division (`/`).
    Div,
}

impl fmt::Display for ArithmeticOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Add => write!(f, "+"),
            Self::Sub => write!(f, "-"),
            Self::Mul => write!(f, "*"),
            Self::Div => write!(f, "/"),
        }
    }
}

impl fmt::Display for ArithmeticExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Literal(v) => write!(f, "{v}"),
            Self::Variable(name) => write!(f, "{name}"),
            Self::Similarity(inner) => match inner.as_ref() {
                OrderByExpr::Similarity(sim) => {
                    let vec_str = match &sim.vector {
                        VectorExpr::Parameter(name) => format!("${name}"),
                        VectorExpr::Literal(vals) => format!("{vals:?}"),
                    };
                    write!(f, "similarity({}, {vec_str})", sim.field)
                }
                _ => write!(f, "similarity()"),
            },
            Self::BinaryOp { left, op, right } => write!(f, "({left} {op} {right})"),
        }
    }
}

/// Similarity expression for ORDER BY.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimilarityOrderBy {
    /// Field containing the embedding vector.
    pub field: String,
    /// Vector to compare against.
    pub vector: VectorExpr,
}

impl SelectStatement {
    /// Returns the table names and aliases visible as *outer* scope for a nested
    /// subquery: the `FROM` collection plus any `FROM`/JOIN aliases.
    ///
    /// A subquery's inner WHERE is only **correlated** when it references one of
    /// these names; a dotted payload path whose prefix is not in this set is a
    /// plain payload filter, not a correlation (EPIC-039).
    #[must_use]
    pub fn outer_table_scope(&self) -> Vec<&str> {
        std::iter::once(self.from.as_str())
            .chain(self.from_alias.iter().map(String::as_str))
            .collect()
    }

    /// Returns an empty `SelectStatement` with all fields at their defaults.
    ///
    /// Used by [`crate::velesql::Query::new_dml`],
    /// [`crate::velesql::Query::new_train`], and
    /// [`crate::velesql::Query::new_match`] to avoid repeating the 14-field
    /// struct literal.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            distinct: DistinctMode::None,
            columns: SelectColumns::All,
            from: String::new(),
            from_alias: Vec::new(),
            joins: Vec::new(),
            where_clause: None,
            order_by: None,
            limit: None,
            offset: None,
            with_clause: None,
            group_by: None,
            having: None,
            fusion_clause: None,
        }
    }

    /// Returns `true` when this SELECT must run through the aggregation engine
    /// (scalar aggregates or `GROUP BY`) rather than the row-projection path.
    ///
    /// `NEAR ... GROUP BY` (vector-search grouping) is post-processed inside the
    /// standard execute path, not the aggregate engine, so it returns `false`.
    /// Single source of truth shared by the server `/query` handler and the CLI
    /// REPL so every surface routes aggregation identically.
    #[must_use]
    pub fn is_aggregation_query(&self) -> bool {
        let has_aggs = match &self.columns {
            SelectColumns::Aggregations(_) => true,
            columns => columns
                .mixed_projection()
                .is_some_and(|p| !p.aggregations.is_empty()),
        };
        if self.is_vector_group_by() {
            return false;
        }
        has_aggs || self.group_by.is_some()
    }

    /// Whether the SELECT must read past its output window to deduplicate
    /// rows, group vector hits, or compute a window function over its partition.
    #[must_use]
    pub fn reshapes_rows_before_window(&self) -> bool {
        self.distinct == DistinctMode::All
            || self.is_vector_group_by()
            || !self.columns.window_functions().is_empty()
    }

    /// Whether a JOIN can emit a row without a matching base point.
    pub(crate) fn keeps_unmatched_side_rows(&self) -> bool {
        self.joins.iter().any(JoinClause::keeps_unmatched_side_rows)
    }

    /// Returns `true` for a vector `GROUP BY`: `GROUP BY` over the results of
    /// a vector `NEAR` search, which groups search results (one per group,
    /// scored) rather than aggregating rows. The single test every surface
    /// routes and validates such a query by — core's query pipeline, its
    /// ORDER BY validation, and the WASM aggregate pipeline.
    #[must_use]
    pub fn is_vector_group_by(&self) -> bool {
        self.group_by
            .as_ref()
            .is_some_and(|group_by| !group_by.columns.is_empty())
            && self
                .where_clause
                .as_ref()
                .is_some_and(Condition::has_vector_search)
    }
}
