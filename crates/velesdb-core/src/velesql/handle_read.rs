//! A collection handle's read: the statement a binding's
//! `collection.query(...)` runs, scoped to that collection.
//!
//! A handle names one collection, and its query methods must not reach past
//! it. Two rules, owned here so every binding that hands out collection
//! handles (Python, mobile) and every read-only surface (Tauri's
//! `read_query`) applies the same ones:
//!
//! - [`ensure_read_only`] refuses a statement that writes: run as is,
//!   `docs.query("DROP COLLECTION other")` would drop `other`.
//! - [`read_on_collection`] rewrites a read so it reads the handle's
//!   collection, whatever its `FROM` names. The `FROM` of a handle's query is
//!   nominal — adapters issue `SELECT * FROM vectors` against a collection of
//!   another name.
//!
//! # What is retargeted
//!
//! With `T` the name the top-level `FROM` is written with:
//!
//! - the top-level `FROM` and the `FROM` of every `UNION` / `INTERSECT` /
//!   `EXCEPT` operand; each keeps its written name as its alias when it
//!   declares none, so `SELECT * FROM T WHERE T.price > 0` still resolves
//!   `T.price`;
//! - a `JOIN` whose table is `T` (a self-join), and a scalar subquery whose
//!   `FROM` is `T`, in `WHERE` and in `HAVING`;
//! - `SELECT EDGES FROM <any>`;
//! - a `MATCH`: it walks the handle's collection, whatever a `_collection`
//!   parameter names (the engine reads a statement's own target first);
//! - the statement an `EXPLAIN` carries, by these same rules.
//!
//! # What is read as written
//!
//! - a `JOIN` or a scalar subquery on a collection other than `T`;
//! - `SHOW COLLECTIONS` and `DESCRIBE`, which name no row source to scope;
//! - the `@collection` annotations of a `MATCH`'s nodes, which name the
//!   collection a node's properties are read from.

use std::borrow::Cow;

use super::ast::{Condition, DmlStatement, IntrospectionStatement, Query, SelectStatement, Value};
use crate::error::{Error, Result};

/// Refuses a statement that would change the database
/// ([`Query::is_read_only`]).
///
/// # Errors
///
/// [`Error::Query`] (`VELES-010`) naming the statements a read-only entry
/// point runs.
pub fn ensure_read_only(query: &Query) -> Result<()> {
    if query.is_read_only() {
        return Ok(());
    }
    Err(Error::Query(
        "this entry point runs read-only VelesQL only (SELECT, MATCH, SELECT EDGES, SHOW, \
         DESCRIBE, EXPLAIN); run DDL and DML through the database's own query entry point"
            .to_string(),
    ))
}

/// `query` as the handle of `collection` reads it (module docs): borrowed
/// when it already reads `collection` and nothing else needs rewriting.
///
/// # Errors
///
/// [`ensure_read_only`]'s error for a statement that writes.
pub fn read_on_collection<'q>(query: &'q Query, collection: &str) -> Result<Cow<'q, Query>> {
    ensure_read_only(query)?;
    let mut retargeted = query.clone();
    retarget_query(&mut retargeted, collection);
    Ok(if retargeted == *query {
        Cow::Borrowed(query)
    } else {
        Cow::Owned(retargeted)
    })
}

fn retarget_query(query: &mut Query, collection: &str) {
    if let Some(IntrospectionStatement::Explain(inner)) = query.introspection.as_mut() {
        retarget_query(inner, collection);
        return;
    }
    if let Some(DmlStatement::SelectEdges(edges)) = query.dml.as_mut() {
        edges.collection = collection.to_string();
        return;
    }
    if query.introspection.is_some() {
        return;
    }
    if query.match_clause.is_some() {
        // A MATCH has no FROM of its own: the engine resolves its target
        // from this name before the `_collection` parameter.
        query.select.from = collection.to_string();
        return;
    }
    let scope = Scope {
        written: query.select.from.clone(),
        collection,
    };
    scope.retarget_select(&mut query.select);
    for (_, operand) in query.compound.iter_mut().flat_map(|c| &mut c.operations) {
        scope.retarget_select(operand);
    }
}

/// One retargeting: the name the top-level `FROM` was written with, and the
/// collection the handle reads.
struct Scope<'a> {
    written: String,
    collection: &'a str,
}

impl Scope<'_> {
    /// A top-level SELECT or a compound operand: its `FROM` becomes the
    /// collection whatever it names.
    fn retarget_select(&self, select: &mut SelectStatement) {
        if select.from != self.collection {
            if super::base_alias(select).is_none() {
                select.from_alias.insert(0, select.from.clone());
            }
            select.from = self.collection.to_string();
        }
        self.retarget_sources(select);
    }

    /// What a SELECT reads beside its `FROM`: the self-joins and the scalar
    /// subqueries that name the written collection.
    fn retarget_sources(&self, select: &mut SelectStatement) {
        for join in &mut select.joins {
            if join.table == self.written {
                join.table = self.collection.to_string();
            }
        }
        if let Some(condition) = select.where_clause.as_mut() {
            self.retarget_condition(condition);
        }
        for having in select.having.iter_mut().flat_map(|h| &mut h.conditions) {
            self.retarget_value(&mut having.value);
        }
    }

    fn retarget_condition(&self, condition: &mut Condition) {
        match condition {
            Condition::And(left, right) | Condition::Or(left, right) => {
                self.retarget_condition(left);
                self.retarget_condition(right);
            }
            Condition::Not(inner) | Condition::Group(inner) => self.retarget_condition(inner),
            Condition::Comparison(leaf) => self.retarget_value(&mut leaf.value),
            Condition::Between(leaf) => {
                self.retarget_value(&mut leaf.low);
                self.retarget_value(&mut leaf.high);
            }
            Condition::In(leaf) => leaf.values.iter_mut().for_each(|v| self.retarget_value(v)),
            Condition::Contains(leaf) => {
                leaf.values.iter_mut().for_each(|v| self.retarget_value(v));
            }
            _ => {}
        }
    }

    /// A scalar subquery on the written collection reads the handle's; its
    /// own sources follow the same rule.
    fn retarget_value(&self, value: &mut Value) {
        let Value::Subquery(subquery) = value else {
            return;
        };
        if subquery.select.from == self.written {
            self.retarget_select(&mut subquery.select);
        } else {
            self.retarget_sources(&mut subquery.select);
        }
    }
}
