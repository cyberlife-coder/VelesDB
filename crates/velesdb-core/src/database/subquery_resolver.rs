//! Scalar subquery resolution (EPIC-039).
//!
//! A scalar subquery `(SELECT AVG(amount) FROM t)` in a `WHERE`/`HAVING`
//! predicate — or an `INSERT`/`UPDATE` value — is *parsed* as a
//! [`Value::Subquery`] leaf. Before the outer
//! query is executed, this module walks the AST, executes each
//! inner `SELECT`, reduces it to a single row / single column scalar, and
//! substitutes the resulting literal in place. The downstream filter,
//! aggregation, and DML paths then see only literals. A compound statement's
//! `UNION` / `INTERSECT` / `EXCEPT` operands are walked too, each in its own
//! scope, and the walk says itself whether it resolved anything.
//!
//! Cardinality contract:
//! - **> 1 row** -> [`Error::Query`] with a cardinality message.
//! - **0 rows** -> `NULL` (a comparison against `NULL` is never true).
//!
//! What the statement alone decides is refused before this module is reached
//! (`velesql::ensure_runnable`): a subquery that selects anything but one
//! column, one nested too deep, and a correlated one (one that references an
//! outer column), which no engine runs.

use std::collections::HashMap;

use crate::velesql::{
    check_runnable, Condition, DmlStatement, HavingClause, Query, SelectColumns, SelectStatement,
    Subquery, UpdateStatement, Value,
};
use crate::{Error, Result};

use super::read_authorization::GateDecisions;
use super::Database;

impl Database {
    /// Resolves every **scalar (non-correlated)** subquery in `query`, returning
    /// the rewritten clone when the rewrite resolved at least one, or `None`
    /// when it resolved none.
    ///
    /// The rewrite reports what it resolved: no separate walk decides whether
    /// there is anything to resolve, so no such walk can disagree with it.
    /// Correlated subqueries are intentionally left in place so the validator
    /// rejects them with the canonical V010 message; they are not resolvable.
    ///
    /// The rewrite is a statement of its own, so whether it can run is asked
    /// again: a value a subquery returned can make a HAVING no threshold
    /// compares with.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Query`] if a subquery violates the one-row/one-column
    /// cardinality contract or its inner SELECT fails; the refusals of
    /// [`check_runnable`] for the rewrite.
    pub(super) fn resolve_subqueries(
        &self,
        query: &Query,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Option<Query>> {
        let mut rewritten = query.clone();
        if !self.rewrite_query_subqueries(&mut rewritten, params, decisions)? {
            return Ok(None);
        }
        check_runnable(&rewritten)?;
        Ok(Some(rewritten))
    }

    /// Rewrites all subquery leaves of `query` in place: its SELECT,
    /// every operand of a compound (`UNION`/`INTERSECT`/`EXCEPT`), and its
    /// DML statement. Returns whether any subquery was resolved.
    fn rewrite_query_subqueries(
        &self,
        query: &mut Query,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<bool> {
        let mut resolved = self.rewrite_select_subqueries(&mut query.select, params, decisions)?;
        let operands = query.compound.iter_mut().flat_map(|c| &mut c.operations);
        for (_, operand) in operands {
            resolved |= self.rewrite_select_subqueries(operand, params, decisions)?;
        }
        if let Some(dml) = query.dml.as_mut() {
            resolved |= self.rewrite_dml(dml, params, decisions)?;
        }
        Ok(resolved)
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
        decisions: &GateDecisions,
    ) -> Result<bool> {
        let scope: Vec<String> = select
            .outer_table_scope()
            .into_iter()
            .map(str::to_string)
            .collect();
        let scope: Vec<&str> = scope.iter().map(String::as_str).collect();
        let mut resolved = false;
        if let Some(cond) = select.where_clause.as_mut() {
            resolved |= self.rewrite_condition(cond, params, &scope, decisions)?;
        }
        if let Some(having) = select.having.as_mut() {
            resolved |= self.rewrite_having(having, params, &scope, decisions)?;
        }
        Ok(resolved)
    }

    /// Walks a WHERE condition tree, substituting subquery leaves with scalars.
    fn rewrite_condition(
        &self,
        cond: &mut Condition,
        params: &HashMap<String, serde_json::Value>,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<bool> {
        match cond {
            Condition::And(l, r) | Condition::Or(l, r) => {
                let left = self.rewrite_condition(l, params, outer_tables, decisions)?;
                let right = self.rewrite_condition(r, params, outer_tables, decisions)?;
                Ok(left || right)
            }
            Condition::Group(inner) | Condition::Not(inner) => {
                self.rewrite_condition(inner, params, outer_tables, decisions)
            }
            other => self.rewrite_leaf_condition(other, params, outer_tables, decisions),
        }
    }

    /// Substitutes subquery values carried directly by a leaf condition.
    fn rewrite_leaf_condition(
        &self,
        cond: &mut Condition,
        params: &HashMap<String, serde_json::Value>,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<bool> {
        match cond {
            Condition::Comparison(c) => {
                self.rewrite_value(&mut c.value, params, outer_tables, decisions)
            }
            Condition::Between(c) => {
                let low = self.rewrite_value(&mut c.low, params, outer_tables, decisions)?;
                let high = self.rewrite_value(&mut c.high, params, outer_tables, decisions)?;
                Ok(low || high)
            }
            Condition::In(c) => self.rewrite_values(&mut c.values, params, outer_tables, decisions),
            Condition::Contains(c) => {
                self.rewrite_values(&mut c.values, params, outer_tables, decisions)
            }
            _ => Ok(false),
        }
    }

    /// Substitutes subquery thresholds in a HAVING clause.
    fn rewrite_having(
        &self,
        having: &mut HavingClause,
        params: &HashMap<String, serde_json::Value>,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<bool> {
        let mut resolved = false;
        for cond in &mut having.conditions {
            resolved |= self.rewrite_value(&mut cond.value, params, outer_tables, decisions)?;
        }
        Ok(resolved)
    }

    /// Substitutes subquery values in INSERT/UPSERT rows, UPDATE assignments,
    /// and UPDATE/DELETE `WHERE` clauses. DML value/`WHERE` subqueries are scoped
    /// to the DML target table. Returns whether any subquery was resolved.
    fn rewrite_dml(
        &self,
        dml: &mut DmlStatement,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<bool> {
        match dml {
            DmlStatement::Insert(s) | DmlStatement::Upsert(s) => {
                let scope = [s.table.as_str()];
                let mut resolved = false;
                for row in &mut s.rows {
                    resolved |= self.rewrite_values(row, params, &scope, decisions)?;
                }
                Ok(resolved)
            }
            DmlStatement::Update(s) => self.rewrite_update(s, params, decisions),
            DmlStatement::Delete(s) => {
                let scope = [s.table.as_str()];
                let cond = &mut s.where_clause;
                self.rewrite_condition(cond, params, &scope, decisions)
            }
            _ => Ok(false),
        }
    }

    /// Substitutes subquery values in an UPDATE's assignments and `WHERE`
    /// clause, scoped to its target table. Returns whether any was resolved.
    fn rewrite_update(
        &self,
        update: &mut UpdateStatement,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<bool> {
        let scope = [update.table.as_str()];
        let mut resolved = false;
        for assignment in &mut update.assignments {
            let value = &mut assignment.value;
            resolved |= self.rewrite_value(value, params, &scope, decisions)?;
        }
        if let Some(cond) = update.where_clause.as_mut() {
            resolved |= self.rewrite_condition(cond, params, &scope, decisions)?;
        }
        Ok(resolved)
    }

    /// Substitutes a single value if it is a scalar subquery that is *not*
    /// genuinely correlated against `outer_tables`.
    ///
    /// Literals are left untouched; genuinely correlated subqueries are also left
    /// in place so the validator rejects them with the canonical V010 message.
    /// Returns whether `value` was a subquery and is now its scalar.
    fn rewrite_value(
        &self,
        value: &mut Value,
        params: &HashMap<String, serde_json::Value>,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<bool> {
        let Value::Subquery(subquery) = value else {
            return Ok(false);
        };
        if subquery.references_outer_table(outer_tables) {
            return Ok(false);
        }
        *value = self.execute_scalar_subquery(subquery, params, decisions)?;
        Ok(true)
    }

    /// Substitutes every subquery in a slice of values.
    fn rewrite_values(
        &self,
        values: &mut [Value],
        params: &HashMap<String, serde_json::Value>,
        outer_tables: &[&str],
        decisions: &GateDecisions,
    ) -> Result<bool> {
        let mut resolved = false;
        for value in values {
            resolved |= self.rewrite_value(value, params, outer_tables, decisions)?;
        }
        Ok(resolved)
    }

    /// Executes one inner SELECT and reduces it to a scalar [`Value`].
    fn execute_scalar_subquery(
        &self,
        subquery: &Subquery,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Value> {
        let mut inner = Query::from_select(subquery.select.clone());
        // Resolve nested subqueries first: the statement's check bounded how
        // deep they nest. A nested subquery is correlated only against this
        // inner query's own scope.
        self.rewrite_query_subqueries(&mut inner, params, decisions)?;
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
        // The gated variants share the enclosing statement's memo (issue
        // #2588): a subquery on the outer statement's own collection replays
        // its decision instead of consulting the observer twice.
        let results = self.execute_query_gated(
            inner,
            params,
            None,
            decisions,
            super::query_engine::PlanCaching::Skip,
        )?;
        scalar_from_rows(
            &results,
            projected_subquery_column(&crate::velesql::resolve_names(inner).select),
        )
    }
}

/// The one column a non-aggregate scalar subquery selects, which the
/// statement's check saw it does.
fn projected_subquery_column(select: &SelectStatement) -> Option<&str> {
    match &select.columns {
        SelectColumns::Columns(columns) => columns.first().map(|column| column.name.as_str()),
        _ => None,
    }
}

/// The scalar of an aggregate's one result object (e.g. `{"avg_amount": 30.0}`),
/// which holds the one column the statement's check saw it selects; `NULL`
/// when its LIMIT left no row.
fn scalar_from_aggregate(json: &serde_json::Value) -> Result<Value> {
    let object = json.as_object();
    debug_assert!(object.is_none_or(|object| object.len() <= 1));
    object
        .and_then(|object| object.values().next())
        .map_or(Ok(Value::Null), json_to_value)
}

/// Extracts the single scalar of a row-projection subquery on `column`,
/// enforcing the one-row contract and returning `NULL` for an empty result.
fn scalar_from_rows(results: &[crate::SearchResult], column: Option<&str>) -> Result<Value> {
    match results {
        [] => Ok(Value::Null),
        [single] => column.map_or(Ok(Value::Null), |column| {
            json_to_value(&crate::velesql::json_path::column_value(single, column))
        }),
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
