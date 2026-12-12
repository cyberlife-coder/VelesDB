//! GROUP BY, HAVING, and ORDER BY clause parsing.

use super::super::helpers::unquote_column_name;
use super::super::{extract_identifier, Rule};
use super::validation;
use crate::velesql::ast::{
    AggregateFunction, ArithmeticExpr, ArithmeticOp, CompareOp, GroupByClause, HavingClause,
    HavingCondition, OrderByExpr, SelectOrderBy, SimilarityOrderBy, Value,
};
use crate::velesql::error::ParseError;
use crate::velesql::Parser;

/// Intermediate accumulator for the three required parts of a HAVING term.
#[derive(Default)]
struct HavingParts {
    aggregate: Option<AggregateFunction>,
    operator: Option<CompareOp>,
    value: Option<Value>,
}

impl Parser {
    pub(crate) fn parse_group_by_clause(pair: pest::iterators::Pair<Rule>) -> GroupByClause {
        let mut columns = Vec::new();
        for inner_pair in pair.into_inner() {
            if inner_pair.as_rule() == Rule::group_by_list {
                for col_pair in inner_pair.into_inner() {
                    if col_pair.as_rule() == Rule::group_by_column {
                        let parts: Vec<String> = col_pair
                            .into_inner()
                            .filter(|p| p.as_rule() == Rule::identifier)
                            .map(|p| extract_identifier(&p))
                            .collect();
                        columns.push(parts.join("."));
                    }
                }
            }
        }
        GroupByClause { columns }
    }

    pub(crate) fn parse_having_clause(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<HavingClause, ParseError> {
        let mut conditions = Vec::new();
        let mut operators = Vec::new();
        for inner_pair in pair.into_inner() {
            if inner_pair.as_rule() == Rule::having_condition {
                Self::collect_having_terms(inner_pair, &mut conditions, &mut operators)?;
            }
        }
        Ok(HavingClause {
            conditions,
            operators,
        })
    }

    /// Collects HAVING terms and logical operators from a `having_condition` node.
    fn collect_having_terms(
        condition_pair: pest::iterators::Pair<Rule>,
        conditions: &mut Vec<HavingCondition>,
        operators: &mut Vec<crate::velesql::LogicalOp>,
    ) -> Result<(), ParseError> {
        for term_pair in condition_pair.into_inner() {
            match term_pair.as_rule() {
                Rule::having_term => conditions.push(Self::parse_having_term(term_pair)?),
                Rule::having_logical_op => {
                    let text = term_pair.as_str().to_uppercase();
                    if text == "AND" {
                        operators.push(crate::velesql::LogicalOp::And);
                    } else if text == "OR" {
                        operators.push(crate::velesql::LogicalOp::Or);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn parse_having_term(pair: pest::iterators::Pair<Rule>) -> Result<HavingCondition, ParseError> {
        let parts = Self::extract_having_parts(pair)?;
        Self::build_having_condition(parts)
    }

    /// Collects the optional aggregate, operator, and value from a `having_term` node.
    fn extract_having_parts(pair: pest::iterators::Pair<Rule>) -> Result<HavingParts, ParseError> {
        let mut parts = HavingParts::default();
        for inner_pair in pair.into_inner() {
            match inner_pair.as_rule() {
                Rule::aggregate_function => {
                    parts.aggregate = Some(Self::parse_aggregate_function_only(inner_pair)?);
                }
                Rule::compare_op => {
                    parts.operator = Some(validation::parse_compare_op(&inner_pair)?);
                }
                Rule::value => parts.value = Some(Self::parse_value(inner_pair)?),
                _ => {}
            }
        }
        Ok(parts)
    }

    /// Validates that all required HAVING fields are present and builds the condition.
    fn build_having_condition(parts: HavingParts) -> Result<HavingCondition, ParseError> {
        Ok(HavingCondition {
            aggregate: parts
                .aggregate
                .ok_or_else(|| ParseError::syntax(0, "", "HAVING requires aggregate function"))?,
            operator: parts
                .operator
                .ok_or_else(|| ParseError::syntax(0, "", "HAVING requires comparison operator"))?,
            value: parts
                .value
                .ok_or_else(|| ParseError::syntax(0, "", "HAVING requires value"))?,
        })
    }

    pub(crate) fn parse_aggregate_function_only(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<AggregateFunction, ParseError> {
        let (function_type, argument) = Self::parse_aggregate_function(pair)?;
        Ok(AggregateFunction {
            function_type,
            argument,
            alias: None,
        })
    }

    pub(crate) fn parse_order_by_clause(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<Vec<SelectOrderBy>, ParseError> {
        let mut items = Vec::new();
        for inner_pair in pair.into_inner() {
            if inner_pair.as_rule() == Rule::order_by_item {
                items.push(Self::parse_order_by_item(inner_pair)?);
            }
        }
        Ok(items)
    }

    pub(crate) fn parse_order_by_item(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<SelectOrderBy, ParseError> {
        let mut expr = None;
        let mut descending = None;
        let mut is_similarity = false;
        for inner_pair in pair.into_inner() {
            match inner_pair.as_rule() {
                Rule::order_by_expr => {
                    let (parsed_expr, sim) = Self::parse_order_by_expr(inner_pair)?;
                    expr = Some(parsed_expr);
                    is_similarity = sim;
                }
                Rule::sort_direction => {
                    descending = Some(inner_pair.as_str().to_uppercase() == "DESC");
                }
                _ => {}
            }
        }
        let expr = expr.ok_or_else(|| ParseError::syntax(0, "", "Expected ORDER BY expression"))?;
        // Design: compound arithmetic expressions (e.g., 0.7 * similarity() + 0.3 * score)
        // default to ASC when no explicit direction is given, unlike bare similarity() which
        // defaults to DESC. Users should always specify DESC/ASC for arithmetic ORDER BY.
        Ok(SelectOrderBy {
            expr,
            descending: descending.unwrap_or(is_similarity),
        })
    }

    pub(crate) fn parse_order_by_expr(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<(OrderByExpr, bool), ParseError> {
        for inner_pair in pair.into_inner() {
            match inner_pair.as_rule() {
                Rule::order_by_arithmetic => {
                    return Self::parse_order_by_arithmetic(inner_pair);
                }
                Rule::aggregate_function => {
                    return Ok((
                        OrderByExpr::Aggregate(Self::parse_aggregate_function_only(inner_pair)?),
                        false,
                    ));
                }
                Rule::property_access => {
                    let field = unquote_column_name(inner_pair.as_str());
                    return Ok((OrderByExpr::Field(field), false));
                }
                _ => {}
            }
        }
        Err(ParseError::syntax(0, "", "Invalid ORDER BY expression"))
    }

    /// Parses `order_by_arithmetic` and collapses trivial atoms to legacy types.
    ///
    /// A single identifier atom becomes `OrderByExpr::Field` for backward compat.
    /// A bare `similarity()` atom becomes `OrderByExpr::SimilarityBare`.
    /// A `similarity(field, vec)` atom becomes `OrderByExpr::Similarity`.
    ///
    /// Also used by `parse_let_clause` (VelesQL v1.10 Phase 3).
    pub(in crate::velesql::parser) fn parse_order_by_arithmetic(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<(OrderByExpr, bool), ParseError> {
        // order_by_arithmetic = { arithmetic_additive }
        let additive = pair
            .into_inner()
            .next()
            .ok_or_else(|| ParseError::syntax(0, "", "Empty arithmetic expression"))?;
        let expr = Self::parse_arithmetic_additive(additive)?;
        Ok(Self::collapse_arithmetic_expr(expr))
    }

    /// Collapses a trivial `ArithmeticExpr` back to legacy `OrderByExpr` variants.
    fn collapse_arithmetic_expr(expr: ArithmeticExpr) -> (OrderByExpr, bool) {
        match expr {
            ArithmeticExpr::Variable(name) => (OrderByExpr::Field(name), false),
            ArithmeticExpr::Similarity(inner) => (*inner, true),
            _ => (OrderByExpr::Arithmetic(expr), false),
        }
    }

    /// Parses `arithmetic_additive`: handles `+` and `-` (left-associative).
    fn parse_arithmetic_additive(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<ArithmeticExpr, ParseError> {
        Self::parse_arithmetic_binary_chain(pair, "additive", Self::parse_arithmetic_multiplicative)
    }

    /// Parses `arithmetic_multiplicative`: handles `*` and `/` (left-associative).
    fn parse_arithmetic_multiplicative(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<ArithmeticExpr, ParseError> {
        Self::parse_arithmetic_binary_chain(pair, "multiplicative", Self::parse_arithmetic_atom)
    }

    /// Shared left-associative binary operator chain parser.
    ///
    /// Both additive (`+`, `-`) and multiplicative (`*`, `/`) levels follow the
    /// same pattern: parse operands separated by operator tokens.  The `parse_operand`
    /// closure dispatches to the next-lower precedence level.
    fn parse_arithmetic_binary_chain(
        pair: pest::iterators::Pair<Rule>,
        level_name: &str,
        parse_operand: fn(pest::iterators::Pair<Rule>) -> Result<ArithmeticExpr, ParseError>,
    ) -> Result<ArithmeticExpr, ParseError> {
        let mut parts: Vec<pest::iterators::Pair<Rule>> = pair.into_inner().collect();
        if parts.is_empty() {
            return Err(ParseError::syntax(
                0,
                "",
                format!("Empty {level_name} expression"),
            ));
        }
        let first = parts.remove(0);
        let mut left = parse_operand(first)?;
        let mut i = 0;
        while i < parts.len() {
            let op = Self::parse_arithmetic_op(&parts[i])?;
            i += 1;
            if i >= parts.len() {
                return Err(ParseError::syntax(0, "", "Missing right operand"));
            }
            let right = parse_operand(parts[i].clone())?;
            i += 1;
            left = ArithmeticExpr::BinaryOp {
                left: Box::new(left),
                op,
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// Parses an `arithmetic_atom`: literal, similarity, identifier, or parenthesized.
    fn parse_arithmetic_atom(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<ArithmeticExpr, ParseError> {
        for inner in pair.into_inner() {
            match inner.as_rule() {
                Rule::float => {
                    let val: f64 = inner.as_str().parse().map_err(|_| {
                        ParseError::syntax(0, inner.as_str(), "Invalid float literal")
                    })?;
                    return Ok(ArithmeticExpr::Literal(val));
                }
                Rule::integer => {
                    let val: f64 = inner.as_str().parse().map_err(|_| {
                        ParseError::syntax(0, inner.as_str(), "Invalid integer literal")
                    })?;
                    return Ok(ArithmeticExpr::Literal(val));
                }
                Rule::order_by_similarity => {
                    let sim = Self::parse_order_by_similarity(inner)?;
                    return Ok(ArithmeticExpr::Similarity(Box::new(
                        OrderByExpr::Similarity(sim),
                    )));
                }
                Rule::order_by_similarity_bare => {
                    return Ok(ArithmeticExpr::Similarity(Box::new(
                        OrderByExpr::SimilarityBare,
                    )));
                }
                Rule::arithmetic_additive => {
                    return Self::parse_arithmetic_additive(inner);
                }
                Rule::identifier => {
                    return Ok(ArithmeticExpr::Variable(extract_identifier(&inner)));
                }
                _ => {}
            }
        }
        Err(ParseError::syntax(0, "", "Invalid arithmetic atom"))
    }

    /// Converts an operator rule (`add_op`, `sub_op`, `mul_op`, `div_op`) to `ArithmeticOp`.
    fn parse_arithmetic_op(pair: &pest::iterators::Pair<Rule>) -> Result<ArithmeticOp, ParseError> {
        match pair.as_rule() {
            Rule::add_op => Ok(ArithmeticOp::Add),
            Rule::sub_op => Ok(ArithmeticOp::Sub),
            Rule::mul_op => Ok(ArithmeticOp::Mul),
            Rule::div_op => Ok(ArithmeticOp::Div),
            _ => Err(ParseError::syntax(
                0,
                pair.as_str(),
                "Expected arithmetic operator",
            )),
        }
    }

    pub(crate) fn parse_order_by_similarity(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<SimilarityOrderBy, ParseError> {
        let mut field = None;
        let mut vector = None;
        for inner_pair in pair.into_inner() {
            match inner_pair.as_rule() {
                Rule::similarity_field => field = Some(inner_pair.as_str().to_string()),
                Rule::vector_value => vector = Some(Self::parse_vector_value(inner_pair)?),
                _ => {}
            }
        }
        Ok(SimilarityOrderBy {
            field: field.ok_or_else(|| {
                ParseError::syntax(0, "", "Expected field in ORDER BY similarity")
            })?,
            vector: vector.ok_or_else(|| {
                ParseError::syntax(0, "", "Expected vector in ORDER BY similarity")
            })?,
        })
    }
}
