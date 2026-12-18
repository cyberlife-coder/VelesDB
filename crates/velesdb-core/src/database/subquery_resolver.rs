//! Scalar subquery resolution (EPIC-039).
//!
//! A scalar subquery `(SELECT AVG(amount) FROM t)` in a `WHERE`/`HAVING`
//! predicate — or an `INSERT`/`UPDATE` value — is *parsed* as a
//! [`Value::Subquery`] leaf. Before the outer
//! query is validated and executed, this module walks the AST, executes each
//! inner `SELECT`, reduces it to a single row / single column scalar, and
//! substitutes the resulting literal in place. The downstream filter,
//! aggregation, and DML paths then see only literals.
//!
//! Cardinality contract:
//! - **> 1 row** or **> 1 column** -> [`Error::Query`] with a cardinality message.
//! - **0 rows** -> `NULL` (a comparison against `NULL` is never true).
//!
//! Correlated subqueries (those that reference an outer column) are **not**
//! supported and are rejected with a clear message.

use std::collections::HashMap;

use crate::velesql::{
    Condition, DmlStatement, HavingClause, Query, SelectColumns, SelectStatement, Subquery, Value,
};
use crate::{Error, Result};

use super::read_authorization::GateDecisions;
use super::Database;

/// Maximum scalar-subquery nesting depth. Guards against runaway recursion on
/// deeply (or pathologically) nested subqueries.
const MAX_SUBQUERY_DEPTH: u32 = 8;

impl Database {
    /// Resolves every **scalar (non-correlated)** subquery in `query`, returning
    /// a rewritten clone when at least one such subquery was present, or `None`
    /// when there is nothing to resolve (the common path — no clone, no work).
    ///
    /// Correlated subqueries are intentionally left in place so the validator
    /// rejects them with the canonical V010 message; they are not resolvable.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Query`] if a subquery violates the one-row/one-column
    /// cardinality contract or its inner SELECT fails.
    pub(super) fn resolve_subqueries(
        &self,
        query: &Query,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Option<Query>> {
        if !query_has_resolvable_subquery(query) {
            return Ok(None);
        }
        let mut rewritten = query.clone();
        self.rewrite_query_subqueries(&mut rewritten, params, 0, decisions)?;
        Ok(Some(rewritten))
    }

    /// Rewrites all subquery leaves of `query` in place at recursion `depth`:
    /// its SELECT, every operand of a compound (`UNION`/`INTERSECT`/`EXCEPT`),
    /// and its DML statement.
    fn rewrite_query_subqueries(
        &self,
        query: &mut Query,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        decisions: &GateDecisions,
    ) -> Result<()> {
        self.rewrite_select_subqueries(&mut query.select, params, depth, decisions)?;
        let operands = query.compound.iter_mut().flat_map(|c| &mut c.operations);
        for (_, operand) in operands {
            self.rewrite_select_subqueries(operand, params, depth, decisions)?;
        }
        if let Some(dml) = query.dml.as_mut() {
            self.rewrite_dml(dml, params, depth, decisions)?;
        }
        Ok(())
    }

    /// Rewrites the WHERE and HAVING subquery leaves of one SELECT.
    ///
    /// The SELECT's own FROM name and aliases are the names a subquery would
    /// have to reference to be genuinely correlated (and so left for the
    /// validator to reject); each compound operand is scoped by its own.
    fn rewrite_select_subqueries(
        &self,
        select: &mut SelectStatement,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        decisions: &GateDecisions,
    ) -> Result<()> {
        let scope: Vec<String> = select
            .outer_table_scope()
            .into_iter()
            .map(str::to_string)
            .collect();
        let scope: Vec<&str> = scope.iter().map(String::as_str).collect();
        if let Some(cond) = select.where_clause.as_mut() {
            self.rewrite_condition(cond, params, depth, &scope, decisions)?;
        }
        if let Some(having) = select.having.as_mut() {
            self.rewrite_having(having, params, depth, &scope, decisions)?;
        }
        Ok(())
    }

    /// Walks a WHERE condition tree, substituting subquery leaves with scalars.
    fn rewrite_condition(
        &self,
        cond: &mut Condition,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<()> {
        match cond {
            Condition::And(l, r) | Condition::Or(l, r) => {
                self.rewrite_condition(l, params, depth, outer_tables, decisions)?;
                self.rewrite_condition(r, params, depth, outer_tables, decisions)
            }
            Condition::Group(inner) | Condition::Not(inner) => {
                self.rewrite_condition(inner, params, depth, outer_tables, decisions)
            }
            other => self.rewrite_leaf_condition(other, params, depth, outer_tables, decisions),
        }
    }

    /// Substitutes subquery values carried directly by a leaf condition.
    fn rewrite_leaf_condition(
        &self,
        cond: &mut Condition,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<()> {
        match cond {
            Condition::Comparison(c) => {
                self.rewrite_value(&mut c.value, params, depth, outer_tables, decisions)
            }
            Condition::Between(c) => {
                self.rewrite_value(&mut c.low, params, depth, outer_tables, decisions)?;
                self.rewrite_value(&mut c.high, params, depth, outer_tables, decisions)
            }
            Condition::In(c) => {
                self.rewrite_values(&mut c.values, params, depth, outer_tables, decisions)
            }
            Condition::Contains(c) => {
                self.rewrite_values(&mut c.values, params, depth, outer_tables, decisions)
            }
            _ => Ok(()),
        }
    }

    /// Substitutes subquery thresholds in a HAVING clause.
    fn rewrite_having(
        &self,
        having: &mut HavingClause,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<()> {
        for cond in &mut having.conditions {
            self.rewrite_value(&mut cond.value, params, depth, outer_tables, decisions)?;
        }
        Ok(())
    }

    /// Substitutes subquery values in INSERT/UPSERT rows, UPDATE assignments,
    /// and UPDATE/DELETE `WHERE` clauses. DML value/`WHERE` subqueries are scoped
    /// to the DML target table.
    fn rewrite_dml(
        &self,
        dml: &mut DmlStatement,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        decisions: &GateDecisions,
    ) -> Result<()> {
        match dml {
            DmlStatement::Insert(s) | DmlStatement::Upsert(s) => {
                for row in &mut s.rows {
                    self.rewrite_values(row, params, depth, &[s.table.as_str()], decisions)?;
                }
                Ok(())
            }
            DmlStatement::Update(s) => {
                let scope = [s.table.as_str()];
                for assignment in &mut s.assignments {
                    self.rewrite_value(&mut assignment.value, params, depth, &scope, decisions)?;
                }
                if let Some(cond) = s.where_clause.as_mut() {
                    self.rewrite_condition(cond, params, depth, &scope, decisions)?;
                }
                Ok(())
            }
            DmlStatement::Delete(s) => self.rewrite_condition(
                &mut s.where_clause,
                params,
                depth,
                &[s.table.as_str()],
                decisions,
            ),
            _ => Ok(()),
        }
    }

    /// Substitutes a single value if it is a scalar subquery that is *not*
    /// genuinely correlated against `outer_tables`.
    ///
    /// Literals are left untouched; genuinely correlated subqueries are also left
    /// in place so the validator rejects them with the canonical V010 message.
    fn rewrite_value(
        &self,
        value: &mut Value,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<()> {
        if let Value::Subquery(subquery) = value {
            if !subquery.references_outer_table(outer_tables) {
                *value = self.execute_scalar_subquery(subquery, params, depth, decisions)?;
            }
        }
        Ok(())
    }

    /// Substitutes every subquery in a slice of values.
    fn rewrite_values(
        &self,
        values: &mut [Value],
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<()> {
        for value in values {
            self.rewrite_value(value, params, depth, outer_tables, decisions)?;
        }
        Ok(())
    }

    /// Executes one inner SELECT and reduces it to a scalar [`Value`].
    fn execute_scalar_subquery(
        &self,
        subquery: &Subquery,
        params: &HashMap<String, serde_json::Value>,
        depth: u32,
        decisions: &GateDecisions,
    ) -> Result<Value> {
        if depth >= MAX_SUBQUERY_DEPTH {
            return Err(Error::Query(format!(
                "scalar subquery nesting exceeds the maximum depth of {MAX_SUBQUERY_DEPTH}"
            )));
        }
        let mut inner = Query::from_select(subquery.select.clone());
        // Resolve nested subqueries first (depth-bounded recursion). A nested
        // subquery is correlated only against this inner query's own scope.
        self.rewrite_query_subqueries(&mut inner, params, depth + 1, decisions)?;
        self.run_scalar_subquery(&inner, params, decisions)
    }

    /// Runs a subquery-free inner SELECT and extracts its single scalar value.
    fn run_scalar_subquery(
        &self,
        inner: &Query,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Value> {
        if inner.select.is_aggregation_query() {
            let json = self.execute_aggregate_gated(inner, params, decisions)?;
            return scalar_from_aggregate(&json);
        }
        let column = projected_subquery_column(&inner.select)?;
        // The gated variants share the enclosing statement's memo (issue
        // #2588): a subquery on the outer statement's own collection replays
        // its decision instead of consulting the observer twice.
        let results = self.execute_query_gated(inner, params, None, decisions)?;
        scalar_from_rows(&results, &column)
    }
}

/// Returns `true` if any WHERE/HAVING/DML site of `query` — its compound
/// operands included — carries a **scalar
/// (non-correlated)** subquery that this module can resolve.
///
/// Correlated subqueries are excluded: they are left in place for the validator
/// to reject (V010), and excluding them here keeps `resolve_subqueries` from
/// returning `Some` (and recursing) when nothing is actually resolvable.
fn query_has_resolvable_subquery(query: &Query) -> bool {
    let operands = query.compound.iter().flat_map(|c| &c.operations);
    let where_resolvable = std::iter::once(&query.select)
        .chain(operands.map(|(_, operand)| operand))
        .any(|select| {
            select
                .where_clause
                .as_ref()
                .is_some_and(|c| condition_has_resolvable_subquery(c, &select.outer_table_scope()))
        });
    where_resolvable
        || having_has_resolvable_subquery(query)
        || dml_has_resolvable_subquery(query.dml.as_ref())
}

/// Returns `true` if `query` has a scalar (non-correlated) HAVING subquery.
fn having_has_resolvable_subquery(query: &Query) -> bool {
    query.has_having_subquery() && !query.has_correlated_having_subquery()
}

/// Returns `true` if a condition carries a scalar subquery that is *not*
/// genuinely correlated against `outer_tables` (and so can be resolved).
fn condition_has_resolvable_subquery(cond: &Condition, outer_tables: &[&str]) -> bool {
    cond.has_subquery() && !cond.has_correlated_subquery(outer_tables)
}

/// Returns `true` if a DML statement carries a scalar (non-correlated) subquery
/// in an INSERT/UPSERT row, an UPDATE assignment, or an UPDATE/DELETE `WHERE`
/// clause. Value-position DML subqueries cannot be correlated (no outer row
/// scope); `WHERE`-clause subqueries must be non-correlated to be resolvable.
fn dml_has_resolvable_subquery(dml: Option<&DmlStatement>) -> bool {
    match dml {
        Some(DmlStatement::Insert(s) | DmlStatement::Upsert(s)) => {
            s.rows.iter().any(|row| row.iter().any(Value::is_subquery))
        }
        Some(DmlStatement::Update(s)) => {
            let scope = [s.table.as_str()];
            s.assignments.iter().any(|a| a.value.is_subquery())
                || s.where_clause
                    .as_ref()
                    .is_some_and(|c| condition_has_resolvable_subquery(c, &scope))
        }
        Some(DmlStatement::Delete(s)) => {
            condition_has_resolvable_subquery(&s.where_clause, &[s.table.as_str()])
        }
        _ => false,
    }
}

/// Identifies the single projected column of a non-aggregate scalar subquery.
///
/// A scalar subquery must project exactly one column; `SELECT *` and multi-
/// column projections violate the one-column cardinality contract.
fn projected_subquery_column(select: &SelectStatement) -> Result<String> {
    match &select.columns {
        SelectColumns::Columns(cols) if cols.len() == 1 => Ok(cols[0].name.clone()),
        _ => Err(Error::Query(
            "scalar subquery must select exactly one column (e.g. \
             (SELECT amount FROM t WHERE ...) or an aggregate like (SELECT AVG(amount) FROM t))"
                .to_string(),
        )),
    }
}

/// Extracts the single scalar of an aggregate result object (e.g. `{"avg_amount": 30.0}`).
fn scalar_from_aggregate(json: &serde_json::Value) -> Result<Value> {
    let obj = json
        .as_object()
        .ok_or_else(|| Error::Query("scalar subquery aggregate did not return an object".into()))?;
    if obj.len() != 1 {
        return Err(Error::Query(
            "scalar subquery must return exactly one column".to_string(),
        ));
    }
    let only = obj
        .values()
        .next()
        .ok_or_else(|| Error::Query("scalar subquery aggregate returned no column".to_string()))?;
    json_to_value(only)
}

/// Extracts the single scalar of a row-projection subquery, enforcing the
/// one-row contract and returning `NULL` for an empty result.
fn scalar_from_rows(results: &[crate::SearchResult], column: &str) -> Result<Value> {
    match results {
        [] => Ok(Value::Null),
        [single] => json_to_value(&crate::velesql::json_path::column_value(single, column)),
        _ => Err(Error::Query(format!(
            "scalar subquery returned {} rows but must return at most one row",
            results.len()
        ))),
    }
}

/// Converts a resolved JSON scalar into a `VelesQL` [`Value`] literal.
fn json_to_value(json: &serde_json::Value) -> Result<Value> {
    match json {
        serde_json::Value::Null => Ok(Value::Null),
        serde_json::Value::Bool(b) => Ok(Value::Boolean(*b)),
        serde_json::Value::String(s) => Ok(Value::String(s.clone())),
        serde_json::Value::Number(n) => number_to_value(n),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => Err(Error::Query(
            "scalar subquery column resolved to a non-scalar (array/object) value".to_string(),
        )),
    }
}

/// Converts a JSON number to the narrowest `VelesQL` numeric [`Value`].
fn number_to_value(n: &serde_json::Number) -> Result<Value> {
    if let Some(i) = n.as_i64() {
        return Ok(Value::Integer(i));
    }
    if let Some(u) = n.as_u64() {
        return Ok(Value::UnsignedInteger(u));
    }
    if let Some(f) = n.as_f64() {
        return Ok(Value::Float(f));
    }
    Err(Error::Query(
        "scalar subquery returned an unrepresentable number".to_string(),
    ))
}
