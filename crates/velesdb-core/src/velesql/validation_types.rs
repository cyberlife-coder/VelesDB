//! Type definitions for query validation (EPIC-044 US-007).
//!
//! Separated from `validation.rs` to keep each file under the 500 NLOC limit.

use std::fmt;

const DEFAULT_MAX_QUERY_LENGTH: usize = 16_384;
const DEFAULT_MAX_AST_DEPTH: usize = 64;
const DEFAULT_MAX_LIKE_ILIKE_TERMS: usize = 8;
const DEFAULT_MAX_GRAPH_EXPANSION: u32 = 32;

#[derive(Debug, Clone, PartialEq)]
/// Validation error returned by parse-time semantic checks.
pub struct ValidationError {
    /// Machine-readable validation error kind.
    pub kind: ValidationErrorKind,
    /// Optional byte position in the input query.
    pub position: Option<usize>,
    /// Fragment of input associated with the failure.
    pub fragment: String,
    /// Human-readable remediation hint.
    pub suggestion: String,
}

impl ValidationError {
    #[must_use]
    /// Constructs a new validation error value.
    pub fn new(
        kind: ValidationErrorKind,
        position: Option<usize>,
        fragment: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            position,
            fragment: fragment.into(),
            suggestion: suggestion.into(),
        }
    }

    #[must_use]
    /// Builds an error for unsupported multiple similarity predicates in OR branches.
    pub fn multiple_similarity(fragment: impl Into<String>) -> Self {
        Self::new(
            ValidationErrorKind::MultipleSimilarity,
            None,
            fragment,
            "Use AND instead of OR with similarity(), or split into separate queries",
        )
    }

    /// Two `vector NEAR` joined by `OR`: `V001` as before, with the form that
    /// searches with several vectors. `AND` is no way out — a second `NEAR`
    /// is refused wherever it sits (`V023`).
    pub(crate) fn several_near_in_or() -> Self {
        Self::new(
            ValidationErrorKind::MultipleSimilarity,
            None,
            "vector NEAR ... OR vector NEAR ...",
            "a statement ranks its rows by one vector NEAR; to search with several vectors \
             write one fused predicate: vector NEAR_FUSED [$a, $b]",
        )
    }

    #[must_use]
    /// Builds an error for OR usage with similarity in strict modes.
    pub fn similarity_with_or(fragment: impl Into<String>) -> Self {
        Self::new(
            ValidationErrorKind::SimilarityWithOr,
            None,
            fragment,
            "Use AND instead of OR with similarity(), or split into separate queries",
        )
    }

    #[must_use]
    /// Builds an error for NOT similarity in strict modes.
    pub fn not_similarity(fragment: impl Into<String>) -> Self {
        Self::new(
            ValidationErrorKind::NotSimilarity,
            None,
            fragment,
            "NOT similarity() requires full scan. Add LIMIT clause to bound the scan",
        )
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(pos) = self.position {
            write!(
                f,
                "[{}] {} at position {}: {}",
                self.kind.code(),
                self.kind.message(),
                pos,
                self.suggestion
            )
        } else {
            write!(
                f,
                "[{}] {}: {}",
                self.kind.code(),
                self.kind.message(),
                self.suggestion
            )
        }
    }
}

impl std::error::Error for ValidationError {}

#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Validation error categories.
pub enum ValidationErrorKind {
    /// Multiple similarity predicates combined in unsupported patterns.
    MultipleSimilarity,
    /// OR usage with similarity where strict mode forbids it.
    SimilarityWithOr,
    /// NOT similarity usage where strict mode forbids it.
    NotSimilarity,
    /// Reserved keyword misuse.
    ReservedKeyword,
    /// Invalid string escaping.
    StringEscaping,
    /// similarity() in SELECT/ORDER BY without a vector search context.
    SimilarityWithoutContext,
    /// Qualified wildcard alias not declared in FROM/JOIN.
    UndeclaredAlias,
    /// Parameterized `similarity(field, $vec)` inside arithmetic is not yet supported.
    UnsupportedArithmeticSimilarity,
    /// LET bindings used with DDL or DML statements (nonsensical).
    InvalidLetBinding,
    /// Subquery used in a WHERE clause; parsed but not yet executable.
    SubqueryNotExecutable,
    /// MATCH predicate in SELECT WHERE whose anchor (first node) alias is
    /// missing, or whose implicit binding to the FROM rows violates a guard
    /// (G1 inverted direction, G2 cross-predicate alias, G3 @collection).
    GraphMatchAnchorMismatch,
    /// USING FUSION clause is misconfigured: applied to fewer than two fusable
    /// branches, weights that do not sum to 1.0 (RSF) or are negative, or a
    /// strategy not allowed for the query shape (e.g. weighted/rsf on
    /// NEAR_FUSED).
    FusionMisconfigured,
    /// `WITH (mode = ...)`, or its alias `quality`, is not a string, names
    /// none of the accepted search modes (#2267), or gives a `custom:` or
    /// `adaptive:` ef outside the `ef_search` range (#2275).
    InvalidSearchMode,
    /// `WITH (ef_search = ...)` is not an integer, or is outside the
    /// documented `[16, 4096]` range (#2274).
    InvalidEfSearch,
    /// MATCH `RETURN ... ORDER BY` names an expression the MATCH executor
    /// cannot sort by: an aggregate, or a bare name (a pattern alias, a
    /// `RETURN` alias, an unqualified property) other than `depth`.
    UnsupportedMatchOrderBy,
    /// ORDER BY of a GROUP BY aggregation names no column of its grouped
    /// rows: an aggregate the SELECT does not list, a column outside GROUP BY,
    /// `similarity()` or an arithmetic expression.
    OrderByNotInResult,
    /// Two output columns of an aggregate query share a name: a GROUP BY or
    /// selected column and an aggregate's alias or default name, or two
    /// aggregates. One would overwrite the other in the result row.
    DuplicateOutputColumn,
    /// HAVING the query cannot evaluate: HAVING without GROUP BY, or a
    /// threshold that is not a number (`HAVING COUNT(*) > 'many'`), which no
    /// aggregate can compare with.
    InvalidHaving,
    /// An aggregation (scalar aggregates or `GROUP BY`) is an operand of a
    /// compound (`UNION`, `INTERSECT`, `EXCEPT`): its rows are not points,
    /// and the aggregate engine runs one SELECT, so it would answer for the
    /// first operand alone.
    CompoundAggregation,
    /// Vector groups need ranked base rows. A RIGHT or FULL JOIN can emit
    /// rows without a base point to score.
    UnscoredOuterGroup,
    /// A vector or graph predicate in a MATCH `WHERE` that no MATCH runs: a
    /// `vector NEAR` under `OR` / `NOT`, a second `NEAR`, a `NEAR` beside
    /// `similarity()` or over a pattern with a relationship, a `NEAR_FUSED`,
    /// a `SPARSE_NEAR`, or a graph `MATCH (...)` predicate. A single AND-ed
    /// `NEAR` over a one-node pattern ranks the rows and is not refused.
    UnsupportedMatchPredicate,
    /// A `WITH` option the statement does not read — a key no statement
    /// reads, or an option of another statement shape (`max_groups` without
    /// a `GROUP BY`, `ef_search` without a vector search) — or a value the
    /// option cannot take. `mode` and `ef_search` values keep `V013` and
    /// `V014`.
    InvalidWithOption,
    /// A `vector NEAR` of a SELECT `WHERE` that cannot rank the rows: a
    /// second `NEAR` (several vectors are one `NEAR_FUSED`), or a `NEAR`
    /// under `NOT` (a ranking has no truth value to negate).
    UnrankableNear,
}

/// What a kind says about itself: its stable code and its default message.
struct KindText {
    kind: ValidationErrorKind,
    code: &'static str,
    message: &'static str,
}

const fn text(kind: Kind, code: &'static str, message: &'static str) -> KindText {
    KindText {
        kind,
        code,
        message,
    }
}

use ValidationErrorKind as Kind;

/// One row per kind, in declaration order: a kind reads its row by
/// discriminant, so a new kind is one variant and one row, and no branch
/// anywhere. The build checks every row sits at the index of the kind it
/// names; `validation_types_tests` checks the codes are `V001..` without a gap.
const KIND_TEXTS: [KindText; 23] = [
    text(
        Kind::MultipleSimilarity,
        "V001",
        "Multiple similarity() conditions not supported",
    ),
    text(
        Kind::SimilarityWithOr,
        "V002",
        "OR operator not supported with similarity()",
    ),
    text(
        Kind::NotSimilarity,
        "V003",
        "NOT similarity() requires full scan",
    ),
    text(
        Kind::ReservedKeyword,
        "V004",
        "Reserved keyword requires escaping",
    ),
    text(Kind::StringEscaping, "V005", "Invalid string escaping"),
    text(
        Kind::SimilarityWithoutContext,
        "V006",
        "similarity() requires a vector search context (NEAR or similarity() in WHERE)",
    ),
    text(
        Kind::UndeclaredAlias,
        "V007",
        "Qualified wildcard references an undeclared alias",
    ),
    text(
        Kind::UnsupportedArithmeticSimilarity,
        "V008",
        "Parameterized similarity(field, $vec) inside arithmetic expressions is not yet supported",
    ),
    text(
        Kind::InvalidLetBinding,
        "V009",
        "LET bindings are not supported with DDL or DML statements",
    ),
    text(
        Kind::SubqueryNotExecutable,
        "V010",
        "Subqueries are parsed but not yet executable",
    ),
    text(
        Kind::GraphMatchAnchorMismatch,
        "V011",
        "MATCH predicate anchor must be an alias declared in FROM/JOIN",
    ),
    text(
        Kind::FusionMisconfigured,
        "V012",
        "USING FUSION clause is misconfigured",
    ),
    text(Kind::InvalidSearchMode, "V013", "Invalid search mode"),
    text(Kind::InvalidEfSearch, "V014", "Invalid ef_search value"),
    text(
        Kind::UnsupportedMatchOrderBy,
        "V015",
        "Unsupported MATCH ORDER BY expression",
    ),
    text(
        Kind::OrderByNotInResult,
        "V016",
        "ORDER BY names no column of the grouped rows",
    ),
    text(
        Kind::DuplicateOutputColumn,
        "V017",
        "Two output columns share a name",
    ),
    text(Kind::InvalidHaving, "V018", "Invalid HAVING clause"),
    text(
        Kind::CompoundAggregation,
        "V019",
        "An aggregation cannot be an operand of a compound query",
    ),
    text(
        Kind::UnscoredOuterGroup,
        "V020",
        "Vector GROUP BY with RIGHT or FULL JOIN cannot rank rows without a base point",
    ),
    text(
        Kind::UnsupportedMatchPredicate,
        "V021",
        "Vector or graph predicate a MATCH WHERE cannot run",
    ),
    text(
        Kind::InvalidWithOption,
        "V022",
        "WITH option the statement does not read, or a value it cannot take",
    ),
    text(
        Kind::UnrankableNear,
        "V023",
        "vector NEAR that cannot rank the rows",
    ),
];

// Every row sits at the index of the kind it names: checked when the crate
// is built, so a row out of place cannot ship.
const _: () = {
    let mut index = 0;
    while index < KIND_TEXTS.len() {
        assert!(
            KIND_TEXTS[index].kind as usize == index,
            "a KIND_TEXTS row is not at the index of its kind"
        );
        index += 1;
    }
};

impl ValidationErrorKind {
    const fn text(self) -> &'static KindText {
        &KIND_TEXTS[self as usize]
    }

    #[must_use]
    /// Stable error code.
    pub const fn code(&self) -> &'static str {
        self.text().code
    }

    #[must_use]
    /// Human-readable default message.
    pub const fn message(&self) -> &'static str {
        self.text().message
    }
}

/// The table as `(kind, code, message)`, for the sibling test file.
#[cfg(test)]
pub(super) fn kind_texts_for_tests(
) -> impl Iterator<Item = (ValidationErrorKind, &'static str, &'static str)> {
    KIND_TEXTS
        .iter()
        .map(|row| (row.kind, row.code, row.message))
}

#[derive(Debug, Clone, PartialEq)]
/// Validation and complexity limits applied at parse-time.
pub struct ValidationConfig {
    /// If true, keeps strict semantics for NOT similarity checks.
    pub strict_not_similarity: bool,
    /// Maximum accepted raw query length in bytes.
    pub max_query_length: usize,
    /// Maximum boolean-condition AST depth.
    pub max_ast_depth: usize,
    /// Maximum number of LIKE/ILIKE terms allowed in WHERE trees.
    pub max_like_ilike_terms: usize,
    /// Maximum graph expansion hops inferred from MATCH relationship ranges.
    pub max_graph_expansion: u32,
}

impl Default for ValidationConfig {
    fn default() -> Self {
        Self {
            strict_not_similarity: true,
            max_query_length: DEFAULT_MAX_QUERY_LENGTH,
            max_ast_depth: DEFAULT_MAX_AST_DEPTH,
            max_like_ilike_terms: DEFAULT_MAX_LIKE_ILIKE_TERMS,
            max_graph_expansion: DEFAULT_MAX_GRAPH_EXPANSION,
        }
    }
}

impl ValidationConfig {
    #[must_use]
    /// Strict profile used in production by default.
    pub fn strict() -> Self {
        Self::default()
    }

    #[must_use]
    /// Lenient profile disabling strict NOT similarity checks.
    pub fn lenient() -> Self {
        Self {
            strict_not_similarity: false,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Computed complexity features for a query.
pub struct ComplexityStats {
    /// Maximum condition AST depth.
    pub ast_depth: usize,
    /// Number of LIKE/ILIKE terms in all validated WHERE branches.
    pub like_ilike_terms: usize,
    /// Maximum hop upper bound extracted from MATCH range expressions.
    pub max_graph_hops: u32,
}
