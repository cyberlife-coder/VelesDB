//! Query validation for VelesQL (EPIC-044 US-007).
//!
//! Type definitions (`ValidationError`, `ValidationErrorKind`, `ValidationConfig`,
//! `ComplexityStats`) live in `validation_types.rs`, the V011 MATCH anchor
//! rule in `validation_anchor.rs` and the V015 MATCH `ORDER BY` rule in
//! `validation_match_order.rs`, to keep each file under the 500 NLOC limit.

use super::ast::{ArithmeticExpr, Condition, DmlStatement, OrderByExpr, Query, SelectColumns};
use super::error::{ParseError, ParseErrorKind};

// Re-export types so that existing `use crate::velesql::validation::*` paths
// continue to work without changes.
pub use super::validation_types::{
    ComplexityStats, ValidationConfig, ValidationError, ValidationErrorKind,
};

/// Stateless validator for VelesQL semantic and complexity checks.
///
/// Performs validation passes on parsed [`Query`] ASTs:
/// - LET binding legality (DDL/DML/admin cannot use LET)
/// - Similarity context (similarity() requires a score-producing WHERE clause)
/// - Qualified wildcard alias resolution
/// - MATCH `ORDER BY` forms the MATCH executor can sort by (V015)
/// - Compound query validation across UNION/INTERSECT/EXCEPT operands
/// - Complexity budget enforcement (AST depth, LIKE/ILIKE terms, graph hops)
pub struct QueryValidator;

/// Refuses (`V024`) a `LIMIT` above [`MAX_SELECT_LIMIT`](super::MAX_SELECT_LIMIT):
/// no engine returns more rows, and a larger `LIMIT` used to be cut to it
/// without a word. Every engine validates, the WASM executor included.
fn validate_limit(limit: Option<u64>) -> Result<(), ValidationError> {
    match limit {
        Some(limit) if limit > super::MAX_SELECT_LIMIT => Err(ValidationError::new(
            ValidationErrorKind::LimitAboveCeiling,
            None,
            format!("LIMIT {limit}"),
            format!(
                "LIMIT {limit} asks for more; ask for at most {} rows (MAX_SELECT_LIMIT)",
                super::MAX_SELECT_LIMIT
            ),
        )),
        _ => Ok(()),
    }
}

/// Refuses (`V024`) a page that reads past row
/// [`MAX_SELECT_LIMIT`](super::MAX_SELECT_LIMIT): an `OFFSET` plus its
/// `LIMIT` (the default `LIMIT 10` when none is written) above it. No engine
/// reads deeper, and the page used to come back short or empty without a
/// word.
fn validate_page_depth(offset: Option<u64>, limit: Option<u64>) -> Result<(), ValidationError> {
    let Some(offset) = offset else {
        return Ok(());
    };
    let limit = limit.unwrap_or(super::DEFAULT_SELECT_LIMIT);
    if offset.saturating_add(limit) <= super::MAX_SELECT_LIMIT {
        return Ok(());
    }
    Err(ValidationError::new(
        ValidationErrorKind::LimitAboveCeiling,
        None,
        format!("OFFSET {offset} LIMIT {limit}"),
        format!(
            "OFFSET {offset} with LIMIT {limit} reads past row {}, the deepest row any engine \
             reads (MAX_SELECT_LIMIT): page with a filter or an ordered key instead",
            super::MAX_SELECT_LIMIT
        ),
    ))
}

impl QueryValidator {
    /// Validates a query with default configuration.
    ///
    /// # Errors
    ///
    /// Returns `ValidationError` if the query fails semantic validation.
    pub fn validate(query: &Query) -> Result<(), ValidationError> {
        Self::validate_with_config(query, &ValidationConfig::default())
    }

    /// Validates a query with custom semantic configuration.
    ///
    /// # Errors
    ///
    /// Returns `ValidationError` if the query fails semantic validation.
    pub fn validate_with_config(
        query: &Query,
        config: &ValidationConfig,
    ) -> Result<(), ValidationError> {
        // Subqueries parse but are not executable; reject them in any WHERE
        // clause (SELECT, compound operands, or DML) before further validation.
        reject_subqueries(query)?;

        if let Some(ref match_clause) = query.match_clause {
            Self::validate_match_clause(match_clause)?;
        }

        // Non-SELECT statements: only check LET bindings.
        if !requires_select_validation(query) {
            return reject_let_on_non_select(query);
        }

        Self::validate_select(&query.select, config)?;
        Self::validate_compound_operands(query, config)
    }

    /// Validates each later operand of a compound as the SELECT it is, then
    /// refuses (`V019`) a compound one of whose operands is an aggregation
    /// ([`SelectStatement::is_aggregation_query`]): an aggregate's rows are
    /// no points for the compound to combine, and the aggregate engine runs
    /// one SELECT — routed there, a compound used to answer for its first
    /// operand alone and drop the others. One rule for every entry point
    /// that validates, `execute_query` and `execute_aggregate` alike.
    ///
    /// [`SelectStatement::is_aggregation_query`]: super::SelectStatement::is_aggregation_query
    fn validate_compound_operands(
        query: &Query,
        config: &ValidationConfig,
    ) -> Result<(), ValidationError> {
        let Some(compound) = &query.compound else {
            return Ok(());
        };
        let rest = compound.operations.iter().map(|(_, select)| select);
        for select in rest.clone() {
            Self::validate_select(select, config)?;
        }
        if !std::iter::once(&query.select)
            .chain(rest)
            .any(super::SelectStatement::is_aggregation_query)
        {
            return Ok(());
        }
        Err(ValidationError::new(
            ValidationErrorKind::CompoundAggregation,
            None,
            "UNION / INTERSECT / EXCEPT",
            "an aggregation (COUNT, SUM, AVG, MIN, MAX or GROUP BY) cannot be an operand of a \
             compound query: run each aggregate as its own statement",
        ))
    }

    /// Validates a bare MATCH clause: the rules [`validate`](Self::validate)
    /// applies to the MATCH part of a statement, for the surfaces that take a
    /// [`MatchClause`](super::MatchClause) rather than a whole query
    /// (`Collection::match_query_ordered`, `execute_match`,
    /// `execute_match_with_similarity`). One rule set, so the same MATCH gets
    /// the same answer on every surface.
    ///
    /// # Errors
    ///
    /// Returns [`ValidationErrorKind::UnsupportedMatchOrderBy`] (`V015`) for
    /// an `ORDER BY` the MATCH executor cannot sort by (the rule lives in
    /// `validation_match_order.rs`).
    pub fn validate_match_clause(clause: &super::MatchClause) -> Result<(), ValidationError> {
        validate_limit(clause.return_clause.limit)?;
        super::validation_match_order::validate_match_order_by(clause)
    }

    /// Validates a single SELECT statement (main or compound operand): its
    /// `LIMIT` against the ceiling, then its clauses.
    fn validate_select(
        stmt: &super::ast::SelectStatement,
        config: &ValidationConfig,
    ) -> Result<(), ValidationError> {
        validate_limit(stmt.limit)?;
        validate_page_depth(stmt.offset, stmt.limit)?;
        Self::validate_select_clauses(stmt, config)
    }

    /// Validates the clauses of a SELECT statement.
    fn validate_select_clauses(
        stmt: &super::ast::SelectStatement,
        config: &ValidationConfig,
    ) -> Result<(), ValidationError> {
        if let Some(ref condition) = stmt.where_clause {
            Self::validate_condition(condition, stmt.limit, config)?;
        }
        Self::validate_similarity_context(stmt)?;
        Self::validate_qualified_wildcards(stmt)?;
        Self::validate_aggregation(stmt)?;
        super::validation_fusion::validate_fusion(stmt)?;
        #[cfg(feature = "persistence")]
        Self::validate_with_options(stmt)?;
        stmt.where_clause.as_ref().map_or(Ok(()), |condition| {
            // V011 anchor rule (explicit and implicit binding, guards
            // G1/G2/G3) lives in `validation_anchor.rs`.
            super::validation_anchor::walk_graph_match_anchors(condition, &stmt.from_alias)
        })
    }

    /// Validates the search options `WITH (...)` gives, before any dispatch:
    /// the mode (`V013`), then `ef_search` (`V014`).
    #[cfg(feature = "persistence")]
    fn validate_with_options(stmt: &super::ast::SelectStatement) -> Result<(), ValidationError> {
        Self::validate_search_mode(stmt)?;
        Self::validate_ef_search(stmt)
    }

    /// Validates the search mode `WITH (mode = ...)` asks for, before any
    /// dispatch. Every query shape passes here, including those that return
    /// before the main search (union, `SPARSE_NEAR`, `NEAR_FUSED`) and
    /// EXPLAIN, so a mode the parser rejects never runs at the default
    /// quality (#2267).
    #[cfg(feature = "persistence")]
    fn validate_search_mode(stmt: &super::ast::SelectStatement) -> Result<(), ValidationError> {
        let Some(with) = stmt.with_clause.as_ref() else {
            return Ok(());
        };
        with.search_quality().map(|_| ()).map_err(|message| {
            ValidationError::new(
                ValidationErrorKind::InvalidSearchMode,
                None,
                "mode",
                message,
            )
        })
    }

    /// Validates the `ef_search` `WITH (ef_search = ...)` asks for, before
    /// any dispatch. Every query shape passes here, mirroring
    /// [`Self::validate_search_mode`]: a value that is not an integer, or an
    /// integer outside the documented `[16, 4096]` range — `-1`, which casts
    /// to near `usize::MAX` and runs an uncapped graph traversal — never
    /// reaches the search path (#2274).
    ///
    /// Gated like [`Self::validate_search_mode`]: the WASM executor reads no
    /// `WITH` option, so it neither applies nor checks `ef_search` either.
    #[cfg(feature = "persistence")]
    fn validate_ef_search(stmt: &super::ast::SelectStatement) -> Result<(), ValidationError> {
        let Some(with) = stmt.with_clause.as_ref() else {
            return Ok(());
        };
        with.ef_search().map(|_| ()).map_err(|message| {
            ValidationError::new(
                ValidationErrorKind::InvalidEfSearch,
                None,
                "ef_search",
                message,
            )
        })
    }

    /// Validates that `similarity()` in SELECT or ORDER BY has a score context.
    fn validate_similarity_context(
        stmt: &super::ast::SelectStatement,
    ) -> Result<(), ValidationError> {
        let has_score_context = stmt
            .where_clause
            .as_ref()
            .is_some_and(Self::has_score_producing_condition);

        if !has_score_context && Self::select_uses_similarity(&stmt.columns) {
            return Err(ValidationError::new(
                ValidationErrorKind::SimilarityWithoutContext,
                None,
                "similarity()",
                "Add a vector NEAR or similarity() predicate in WHERE to provide a score context",
            ));
        }

        if let Some(ref order_by) = stmt.order_by {
            for ob in order_by {
                Self::validate_order_by_expr(&ob.expr, has_score_context)?;
            }
        }

        Ok(())
    }

    /// Validates a single ORDER BY expression for similarity context issues.
    fn validate_order_by_expr(
        expr: &OrderByExpr,
        has_score_context: bool,
    ) -> Result<(), ValidationError> {
        match expr {
            OrderByExpr::SimilarityBare if !has_score_context => Err(ValidationError::new(
                ValidationErrorKind::SimilarityWithoutContext,
                None,
                "ORDER BY similarity()",
                "Add a vector NEAR or similarity() predicate in WHERE to provide a score context",
            )),
            OrderByExpr::Arithmetic(arith) => {
                Self::validate_arithmetic_similarity(arith, has_score_context)
            }
            _ => Ok(()),
        }
    }

    /// Recursively validates similarity() usage inside arithmetic expressions.
    fn validate_arithmetic_similarity(
        expr: &ArithmeticExpr,
        has_score_context: bool,
    ) -> Result<(), ValidationError> {
        match expr {
            ArithmeticExpr::Similarity(inner) => match inner.as_ref() {
                OrderByExpr::Similarity(_) => Err(ValidationError::new(
                    ValidationErrorKind::UnsupportedArithmeticSimilarity,
                    None,
                    "similarity(field, $vec) in arithmetic",
                    "Use bare similarity() instead; parameterized similarity inside arithmetic is not yet supported",
                )),
                OrderByExpr::SimilarityBare if !has_score_context => Err(ValidationError::new(
                    ValidationErrorKind::SimilarityWithoutContext,
                    None,
                    "similarity() in arithmetic",
                    "Add a vector NEAR or similarity() predicate in WHERE to provide a score context",
                )),
                _ => Ok(()),
            },
            ArithmeticExpr::BinaryOp { left, right, .. } => {
                Self::validate_arithmetic_similarity(left, has_score_context)?;
                Self::validate_arithmetic_similarity(right, has_score_context)
            }
            ArithmeticExpr::Literal(_) | ArithmeticExpr::Variable(_) => Ok(()),
        }
    }

    /// Returns true if `SelectColumns` references `similarity()`.
    fn select_uses_similarity(columns: &SelectColumns) -> bool {
        matches!(columns, SelectColumns::SimilarityScore(_))
            || columns
                .mixed_projection()
                .is_some_and(|mixed| !mixed.similarity_scores.is_empty())
    }

    /// Validates that qualified wildcard aliases are declared in FROM/JOIN.
    fn validate_qualified_wildcards(
        stmt: &super::ast::SelectStatement,
    ) -> Result<(), ValidationError> {
        let aliases = &stmt.from_alias;
        let from_name = &stmt.from;

        let check_alias = |alias: &str| -> Result<(), ValidationError> {
            let is_declared = aliases.iter().any(|a| a == alias) || alias == from_name;
            if !is_declared {
                return Err(ValidationError::new(
                    ValidationErrorKind::UndeclaredAlias,
                    None,
                    format!("{alias}.*"),
                    format!(
                        "Alias '{alias}' is not declared in FROM or JOIN. Use FROM ... AS {alias}"
                    ),
                ));
            }
            Ok(())
        };

        if let SelectColumns::QualifiedWildcard(alias) = &stmt.columns {
            check_alias(alias)?;
        } else if let Some(mixed) = stmt.columns.mixed_projection() {
            for alias in mixed.qualified_wildcards {
                check_alias(alias)?;
            }
        }

        Ok(())
    }

    /// Enforces complexity budgets and returns parse errors on overflow.
    ///
    /// # Errors
    ///
    /// Returns `ParseError` if the query exceeds configured complexity limits.
    pub fn enforce_query_complexity(
        query: &Query,
        raw_query: &str,
        config: &ValidationConfig,
    ) -> Result<(), ParseError> {
        if raw_query.len() > config.max_query_length {
            return Err(Self::complexity_error(
                config.max_query_length,
                raw_query.chars().take(128).collect::<String>(),
                "Query length",
                config.max_query_length,
                raw_query.len(),
            ));
        }

        let stats = Self::analyze_query_complexity(query);
        Self::check_limit(stats.ast_depth, config.max_ast_depth, "AST depth", "WHERE")?;
        Self::check_limit(
            stats.like_ilike_terms,
            config.max_like_ilike_terms,
            "LIKE/ILIKE budget",
            "LIKE/ILIKE",
        )?;
        Self::check_limit_u32(
            stats.max_graph_hops,
            config.max_graph_expansion,
            "Graph expansion",
            "MATCH",
        )?;

        Ok(())
    }

    /// Returns a complexity-limit error when `actual > max`.
    fn check_limit(
        actual: usize,
        max: usize,
        label: &str,
        context: &str,
    ) -> Result<(), ParseError> {
        if actual > max {
            return Err(Self::complexity_error(0, context, label, max, actual));
        }
        Ok(())
    }

    /// Returns a complexity-limit error when `actual > max` (u32 variant).
    fn check_limit_u32(
        actual: u32,
        max: u32,
        label: &str,
        context: &str,
    ) -> Result<(), ParseError> {
        if actual > max {
            return Err(Self::complexity_error(
                0,
                context,
                label,
                max as usize,
                actual as usize,
            ));
        }
        Ok(())
    }

    /// Builds a [`ParseError`] for a complexity-limit violation.
    fn complexity_error(
        position: usize,
        context: impl Into<String>,
        label: &str,
        max: usize,
        actual: usize,
    ) -> ParseError {
        ParseError::new(
            ParseErrorKind::ComplexityLimit,
            position,
            context,
            format!("{label} exceeded: max={max}, actual={actual}"),
        )
    }

    #[must_use]
    /// Extracts complexity statistics from a parsed query.
    pub fn analyze_query_complexity(query: &Query) -> ComplexityStats {
        let mut stats = ComplexityStats {
            ast_depth: 0,
            like_ilike_terms: 0,
            max_graph_hops: 0,
        };

        if let Some(ref condition) = query.select.where_clause {
            let (depth, like_count) = Self::analyze_condition(condition);
            stats.ast_depth = stats.ast_depth.max(depth);
            stats.like_ilike_terms += like_count;
        }

        if let Some(ref compound) = query.compound {
            for (_, right_select) in &compound.operations {
                if let Some(ref condition) = right_select.where_clause {
                    let (depth, like_count) = Self::analyze_condition(condition);
                    stats.ast_depth = stats.ast_depth.max(depth);
                    stats.like_ilike_terms += like_count;
                }
            }
        }

        if let Some(ref m) = query.match_clause {
            for rel in m.patterns.iter().flat_map(|p| p.relationships.iter()) {
                if let Some((_, max)) = rel.range {
                    stats.max_graph_hops = stats.max_graph_hops.max(max);
                }
            }
        }

        stats
    }

    fn validate_condition(
        condition: &Condition,
        _limit: Option<u64>,
        _config: &ValidationConfig,
    ) -> Result<(), ValidationError> {
        let similarity_count = Self::count_similarity_conditions(condition);
        if similarity_count > 1 && Self::has_multiple_similarity_in_or(condition) {
            return Err(ValidationError::multiple_similarity(
                "Multiple similarity() in OR are not supported. Use AND instead.",
            ));
        }
        Ok(())
    }

    fn analyze_condition(condition: &Condition) -> (usize, usize) {
        match condition {
            Condition::Like(_) => (1, 1),
            Condition::And(l, r) | Condition::Or(l, r) => {
                let (ld, ll) = Self::analyze_condition(l);
                let (rd, rl) = Self::analyze_condition(r);
                (1 + ld.max(rd), ll + rl)
            }
            Condition::Not(inner) | Condition::Group(inner) => {
                let (d, l) = Self::analyze_condition(inner);
                (1 + d, l)
            }
            _ => (1, 0),
        }
    }

    /// Returns true if the condition contains any score-producing search
    /// (vector, similarity, fused, or sparse).
    fn has_score_producing_condition(condition: &Condition) -> bool {
        match condition {
            Condition::Similarity(_)
            | Condition::VectorSearch(_)
            | Condition::VectorFusedSearch(_)
            | Condition::SparseVectorSearch(_) => true,
            Condition::And(l, r) | Condition::Or(l, r) => {
                Self::has_score_producing_condition(l) || Self::has_score_producing_condition(r)
            }
            Condition::Not(inner) | Condition::Group(inner) => {
                Self::has_score_producing_condition(inner)
            }
            _ => false,
        }
    }

    pub(crate) fn count_similarity_conditions(condition: &Condition) -> usize {
        match condition {
            Condition::Similarity(_)
            | Condition::VectorSearch(_)
            | Condition::VectorFusedSearch(_) => 1,
            Condition::And(l, r) | Condition::Or(l, r) => {
                Self::count_similarity_conditions(l) + Self::count_similarity_conditions(r)
            }
            Condition::Not(inner) | Condition::Group(inner) => {
                Self::count_similarity_conditions(inner)
            }
            _ => 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn contains_similarity(condition: &Condition) -> bool {
        Self::count_similarity_conditions(condition) > 0
    }

    #[cfg(test)]
    pub(crate) fn has_not_similarity(condition: &Condition) -> bool {
        match condition {
            Condition::Not(inner) => Self::contains_similarity(inner),
            Condition::And(l, r) | Condition::Or(l, r) => {
                Self::has_not_similarity(l) || Self::has_not_similarity(r)
            }
            Condition::Group(inner) => Self::has_not_similarity(inner),
            _ => false,
        }
    }

    fn has_multiple_similarity_in_or(condition: &Condition) -> bool {
        match condition {
            Condition::Or(l, r) => {
                Self::count_similarity_conditions(l) > 0 && Self::count_similarity_conditions(r) > 0
                    || Self::has_multiple_similarity_in_or(l)
                    || Self::has_multiple_similarity_in_or(r)
            }
            Condition::And(l, r) => {
                Self::has_multiple_similarity_in_or(l) || Self::has_multiple_similarity_in_or(r)
            }
            Condition::Not(inner) | Condition::Group(inner) => {
                Self::has_multiple_similarity_in_or(inner)
            }
            _ => false,
        }
    }

    /// Validates aggregates and the rows they output.
    ///
    /// - `FIRST(column)` requires GROUP BY
    /// - `MAX(score)` / `AVG(score)` requires vector NEAR in WHERE
    /// - output names, ORDER BY and HAVING over grouped rows (`V016`–`V018`,
    ///   in `grouped_order.rs`)
    fn validate_aggregation(stmt: &super::ast::SelectStatement) -> Result<(), ValidationError> {
        let aggregations = super::grouping::select_aggregations(&stmt.columns);
        let has_group_by = stmt.group_by.is_some();
        let has_vector_near = stmt
            .where_clause
            .as_ref()
            .is_some_and(super::ast::condition::Condition::has_vector_search);

        for agg in aggregations {
            Self::validate_single_aggregate(agg, has_group_by, has_vector_near)?;
        }
        super::grouped_order::validate_grouped_rows(stmt)
    }

    /// Validates a single aggregate function for vector GROUP BY constraints.
    fn validate_single_aggregate(
        agg: &super::ast::AggregateFunction,
        has_group_by: bool,
        has_vector_near: bool,
    ) -> Result<(), ValidationError> {
        if matches!(agg.function_type, super::ast::AggregateType::First) && !has_group_by {
            return Err(ValidationError::new(
                ValidationErrorKind::InvalidLetBinding,
                None,
                "FIRST()",
                "FIRST() aggregate function requires a GROUP BY clause",
            ));
        }
        // MAX(score)/AVG(score) without NEAR is only an error when GROUP BY is present,
        // because without GROUP BY, "score" is treated as a regular payload field.
        if has_group_by && agg.argument.is_score() && !has_vector_near {
            let fn_name = format!("{:?}(score)", agg.function_type);
            let msg = format!(
                "{}(score) requires a vector NEAR search in the WHERE clause",
                format!("{:?}", agg.function_type).to_uppercase()
            );
            return Err(ValidationError::new(
                ValidationErrorKind::SimilarityWithoutContext,
                None,
                fn_name,
                msg,
            ));
        }
        Ok(())
    }
}

/// Returns `true` if the query requires SELECT-specific validation passes.
///
/// DDL, DML, introspection, admin, and TRAIN statements bypass SELECT
/// validation (no FROM clause, no similarity conditions, etc.).
fn requires_select_validation(query: &Query) -> bool {
    !query.is_ddl_query()
        && !query.is_dml_query()
        && !query.is_train()
        && !query.is_introspection_query()
        && !query.is_admin_query()
}

/// Rejects **correlated** subqueries in any WHERE or HAVING clause.
///
/// Scalar (non-correlated) subqueries are now executed and substituted as
/// literals before validation runs (EPIC-039), so a well-formed predicate like
/// `WHERE price > (SELECT AVG(price) FROM products)` is accepted. A *correlated*
/// subquery (one referencing an outer column) is not yet executable and is
/// rejected here so it never silently evaluates to NULL.
fn reject_subqueries(query: &Query) -> Result<(), ValidationError> {
    let in_where = where_clauses(query)
        .iter()
        .any(|(scope, cond)| cond.has_correlated_subquery(scope));
    if in_where || query.has_correlated_having_subquery() {
        return Err(ValidationError::new(
            ValidationErrorKind::SubqueryNotExecutable,
            None,
            "subquery",
            "correlated subqueries (referencing an outer column) are not supported; \
             rewrite the predicate without a reference to the outer query",
        ));
    }
    Ok(())
}

/// Collects every WHERE clause in the query — the main SELECT, compound operands
/// (UNION/INTERSECT/EXCEPT), and DML statements (UPDATE/DELETE/SELECT EDGES) —
/// each paired with its **outer-table scope** (the names a nested subquery would
/// have to reference to be correlated).
fn where_clauses(query: &Query) -> Vec<(Vec<&str>, &Condition)> {
    let mut clauses: Vec<(Vec<&str>, &Condition)> = query
        .select
        .where_clause
        .as_ref()
        .map(|c| (query.select.outer_table_scope(), c))
        .into_iter()
        .collect();
    if let Some(ref compound) = query.compound {
        clauses.extend(compound.operations.iter().filter_map(|(_, stmt)| {
            stmt.where_clause
                .as_ref()
                .map(|c| (stmt.outer_table_scope(), c))
        }));
    }
    clauses.extend(dml_where_clauses(query.dml.as_ref()));
    clauses
}

/// Returns the WHERE clauses carried by a DML statement, each paired with the
/// target table as its outer-table scope.
fn dml_where_clauses(dml: Option<&DmlStatement>) -> Vec<(Vec<&str>, &Condition)> {
    match dml {
        Some(DmlStatement::Update(u)) => u
            .where_clause
            .iter()
            .map(|c| (vec![u.table.as_str()], c))
            .collect(),
        Some(DmlStatement::Delete(d)) => vec![(vec![d.table.as_str()], &d.where_clause)],
        Some(DmlStatement::SelectEdges(s)) => s
            .where_clause
            .iter()
            .map(|c| (vec![s.collection.as_str()], c))
            .collect(),
        _ => Vec::new(),
    }
}

/// Returns `Ok(())` if there are no LET bindings, otherwise rejects.
fn reject_let_on_non_select(query: &Query) -> Result<(), ValidationError> {
    if query.let_bindings.is_empty() {
        Ok(())
    } else {
        Err(ValidationError::new(
            ValidationErrorKind::InvalidLetBinding,
            None,
            "LET clause",
            "LET bindings are not supported with DDL, DML, introspection, or admin statements",
        ))
    }
}
