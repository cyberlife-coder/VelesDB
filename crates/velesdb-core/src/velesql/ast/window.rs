//! Window function types for VelesQL (Issue #386).
//!
//! Phase 1: `ROW_NUMBER`, `RANK`, `DENSE_RANK` with `PARTITION BY` + `ORDER BY`.

use serde::{Deserialize, Serialize};

/// Window function type (Phase 1: ranking functions).
///
/// Marked `#[non_exhaustive]` so future phases (`LAG`, `LEAD`,
/// `FIRST_VALUE`, `NTILE`, aggregate windows, …) can be added
/// without a semver break. Downstream crates must include a
/// wildcard (`_ =>`) arm when matching on this enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum WindowFunctionType {
    /// `ROW_NUMBER()` — sequential numbering 1..N within each partition.
    RowNumber,
    /// `RANK()` — ranking with gaps on ties (e.g., 1, 2, 2, 4).
    Rank,
    /// `DENSE_RANK()` — ranking without gaps on ties (e.g., 1, 2, 2, 3).
    DenseRank,
}

impl WindowFunctionType {
    /// Returns the default column alias for this function type.
    #[must_use]
    pub fn default_alias(&self) -> &'static str {
        match self {
            Self::RowNumber => "row_number",
            Self::Rank => "rank",
            Self::DenseRank => "dense_rank",
        }
    }
}

/// `ORDER BY` item inside a window `OVER` clause.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowOrderBy {
    /// Column to sort by within the partition.
    pub column: String,
    /// Sort direction (`true` = DESC).
    pub descending: bool,
}

/// The `OVER` clause defining the window specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverClause {
    /// `PARTITION BY` columns (empty = entire result set is one partition).
    #[serde(default)]
    pub partition_by: Vec<String>,
    /// `ORDER BY` within each partition.
    #[serde(default)]
    pub order_by: Vec<WindowOrderBy>,
}

/// A window function expression in the SELECT list.
///
/// Example: `ROW_NUMBER() OVER (PARTITION BY source ORDER BY score DESC) AS rn`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowFunction {
    /// Type of window function.
    pub function_type: WindowFunctionType,
    /// `OVER` clause specification.
    pub over_clause: OverClause,
    /// Optional alias (`AS` clause). Defaults to function name.
    pub alias: Option<String>,
}

/// Spelling emitted for a zero-argument score in the original window AST.
pub(crate) const LEGACY_WINDOW_SCORE: &str = "similarity";

/// Source of a window sort value. Field keys use the usual column lookup,
/// including for a column named `similarity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowOrderKey<S = String> {
    /// Read a value from the row, including a field named `similarity`.
    Field(S),
    /// Read the search score produced by `similarity()`.
    Similarity,
}

/// One typed sort key and its SQL direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedWindowOrderBy<S = String> {
    /// Field or score used for comparison.
    pub key: WindowOrderKey<S>,
    /// Whether SQL requested descending order.
    pub descending: bool,
}

/// A ranking expression with explicit field and score keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedWindowFunction {
    /// Ranking function to apply within each partition.
    pub function_type: WindowFunctionType,
    /// Partition columns in SQL order.
    pub partition_by: Vec<String>,
    /// Sort keys in precedence order.
    pub order_by: Vec<TypedWindowOrderBy>,
    /// Optional output alias.
    pub alias: Option<String>,
}

/// Window expressions from a projection in either supported AST representation.
#[derive(Debug, Clone, Copy)]
pub enum WindowFunctions<'a> {
    /// Original window expressions, where the exact name `similarity` means the score.
    Legacy(&'a [WindowFunction]),
    /// Expressions whose field names are always literal.
    Typed(&'a [TypedWindowFunction]),
}

/// Borrowed inputs to a ranking expression, independent of the AST representation.
#[derive(Debug, Clone, Copy)]
pub struct WindowFunctionRef<'a> {
    /// Ranking function to evaluate.
    pub function_type: WindowFunctionType,
    /// Partition column names.
    pub partition_by: &'a [String],
    /// Sort keys in precedence order.
    pub order_by: WindowOrders<'a>,
    /// Optional output alias.
    pub alias: Option<&'a str>,
}

impl<'a> WindowFunctionRef<'a> {
    /// Column name published by this expression.
    #[must_use]
    pub fn output_name(self) -> &'a str {
        self.alias.unwrap_or(self.function_type.default_alias())
    }
}

impl<'a> WindowFunctions<'a> {
    /// Number of window expressions in the projection.
    #[must_use]
    pub fn len(self) -> usize {
        match self {
            Self::Legacy(windows) => windows.len(),
            Self::Typed(windows) => windows.len(),
        }
    }

    /// Whether the projection has no window expressions.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Iterate over expressions in projection order without copying field names.
    #[must_use]
    pub fn iter(self) -> impl ExactSizeIterator<Item = WindowFunctionRef<'a>> {
        (0..self.len()).map(move |index| match self {
            Self::Legacy(windows) => {
                let w = &windows[index];
                WindowFunctionRef {
                    function_type: w.function_type,
                    partition_by: &w.over_clause.partition_by,
                    order_by: WindowOrders::Legacy(&w.over_clause.order_by),
                    alias: w.alias.as_deref(),
                }
            }
            Self::Typed(windows) => {
                let w = &windows[index];
                WindowFunctionRef {
                    function_type: w.function_type,
                    partition_by: &w.partition_by,
                    order_by: WindowOrders::Typed(&w.order_by),
                    alias: w.alias.as_deref(),
                }
            }
        })
    }
}

/// Sort keys borrowed from one window expression.
#[derive(Debug, Clone, Copy)]
pub enum WindowOrders<'a> {
    /// Sort keys from the original string-based AST.
    Legacy(&'a [WindowOrderBy]),
    /// Sort keys from a typed projection.
    Typed(&'a [TypedWindowOrderBy]),
}

/// A sort key borrowing its field name from the AST.
pub type WindowOrderRef<'a> = TypedWindowOrderBy<&'a str>;

impl<'a> WindowOrders<'a> {
    /// Number of sort keys.
    #[must_use]
    pub fn len(self) -> usize {
        match self {
            Self::Legacy(orders) => orders.len(),
            Self::Typed(orders) => orders.len(),
        }
    }

    /// Whether the window omits ORDER BY.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Iterate over typed keys, preserving the original AST's score spelling.
    #[must_use]
    pub fn iter(self) -> impl ExactSizeIterator<Item = WindowOrderRef<'a>> {
        (0..self.len()).map(move |index| match self {
            Self::Legacy(orders) => {
                let order = &orders[index];
                let key = match order.column.as_str() {
                    LEGACY_WINDOW_SCORE => WindowOrderKey::Similarity,
                    field => WindowOrderKey::Field(field),
                };
                WindowOrderRef {
                    key,
                    descending: order.descending,
                }
            }
            Self::Typed(orders) => {
                let order = &orders[index];
                let key = match &order.key {
                    WindowOrderKey::Similarity => WindowOrderKey::Similarity,
                    WindowOrderKey::Field(field) => WindowOrderKey::Field(field.as_str()),
                };
                WindowOrderRef {
                    key,
                    descending: order.descending,
                }
            }
        })
    }
}
