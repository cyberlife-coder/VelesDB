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
//! - [`scope_to_collection`] (which [`read_on_collection`] applies) refuses
//!   a statement that reads any other collection ([`Query::read_collections`]):
//!   a `JOIN`, a scalar subquery, a `UNION` / `INTERSECT` / `EXCEPT` operand
//!   or a `MATCH` `@collection` naming neither the handle's collection nor
//!   the name its own `FROM` is written with. Such a statement used to read
//!   the other collection as written, or — an operand — the handle's own in
//!   its place, which answered for the other collection with the wrong rows.
//!
//! # What is retargeted
//!
//! With `T` the name the top-level `FROM` is written with:
//!
//! - the top-level `FROM` and the `FROM` of every `UNION` / `INTERSECT` /
//!   `EXCEPT` operand written `T`; each keeps its written name as its alias
//!   when it declares none, so `SELECT * FROM T WHERE T.price > 0` still
//!   resolves `T.price`;
//! - a `JOIN` whose table is `T` (a self-join), which keeps its name as the
//!   `FROM` does, and a scalar subquery whose `FROM` is `T`, in `WHERE` and in
//!   `HAVING`;
//! - `SELECT EDGES FROM <any>`;
//! - a `MATCH`: it walks the handle's collection, whatever a `_collection`
//!   parameter names (the engine reads a statement's own target first);
//! - the statement an `EXPLAIN` carries, by these same rules.
//!
//! # What is read as written
//!
//! - `DESCRIBE` of the handle's own collection;
//! - a `MATCH` node's `@collection` naming the handle's own collection.
//!
//! Every other source — a `JOIN`, a scalar subquery, an operand, an
//! `@collection` or a `DESCRIBE` on a collection other than `T` and the
//! handle's — is refused by [`scope_to_collection`], and so is `SHOW
//! COLLECTIONS`, which lists every collection. `T` itself is nominal only
//! while it names no other collection of the database: a handle refuses a
//! `FROM` naming one (`Database::scope_handle_read`).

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

/// The statement an `EXPLAIN` plans (`VELESQL_SPEC`, EXPLAIN): `query`
/// itself, or the read an `EXPLAIN` statement carries — so
/// `explain("EXPLAIN SELECT …")` plans the `SELECT`, as running the
/// statement does. One level only: the grammar admits no `EXPLAIN EXPLAIN`.
///
/// # Errors
///
/// [`ensure_plannable`]'s refusal of what has no read plan.
pub fn planned_statement(query: &Query) -> Result<&Query> {
    let planned = query.explained().unwrap_or(query);
    ensure_plannable(planned)?;
    Ok(planned)
}

/// Refuses a statement no plan describes. `EXPLAIN` plans a read — a
/// SELECT (compound, JOIN, subquery, aggregation included), a MATCH, a
/// SELECT EDGES:
///
/// - a write (DML, DDL, `TRAIN`, `FLUSH`, `ANALYZE`, `TRUNCATE`, `ALTER`)
///   has no read plan, and `EXPLAIN ANALYZE` would run it;
/// - `DESCRIBE COLLECTION` and `SHOW COLLECTIONS` read metadata, so a plan
///   of one would be an empty plan for a statement that reads.
///
/// # Errors
///
/// [`Error::Query`] (`VELES-010`) saying `EXPLAIN plans a read`, or that
/// there is nothing to plan.
pub fn ensure_plannable(query: &Query) -> Result<()> {
    if let Some(
        IntrospectionStatement::DescribeCollection(_) | IntrospectionStatement::ShowCollections,
    ) = &query.introspection
    {
        return Err(Error::Query(
            "nothing to plan: DESCRIBE COLLECTION and SHOW COLLECTIONS read metadata, not \
                 rows; run the statement itself"
                .to_string(),
        ));
    }
    if query.is_read_only() {
        return Ok(());
    }
    Err(Error::Query(
        "EXPLAIN plans a read (SELECT, MATCH, SELECT EDGES), and this statement writes: it \
         has no read plan, and EXPLAIN ANALYZE would run it; run it through the query entry \
         point"
            .to_string(),
    ))
}

/// `query` as the handle of `collection` reads it (module docs): borrowed
/// when it already reads `collection` and nothing else needs rewriting.
///
/// # Errors
///
/// [`ensure_read_only`]'s error for a statement that writes, then
/// [`scope_to_collection`]'s for one that reads another collection.
pub fn read_on_collection<'q>(query: &'q Query, collection: &str) -> Result<Cow<'q, Query>> {
    ensure_read_only(query)?;
    scope_to_collection(query, collection)
}

/// `query` scoped to the handle of `collection`, read or not: what
/// [`read_on_collection`] runs, for an entry point that only plans or walks
/// a statement (`explain`, `match_query`).
///
/// # Errors
///
/// [`Error::Query`] (`VELES-010`) naming the first collection the statement
/// reads ([`Query::read_collections`]) that is neither `collection` nor the
/// name its own `FROM` is written with: a handle reads its own rows only,
/// and never answers for another collection by reading its own instead.
pub fn scope_to_collection<'q>(query: &'q Query, collection: &str) -> Result<Cow<'q, Query>> {
    if lists_collections(query) {
        return Err(Error::Query(format!(
            "the handle of collection '{collection}' reads its own collection only, and SHOW \
             COLLECTIONS lists every collection: run it through the database's own query entry \
             point"
        )));
    }
    let written = written_name(query);
    if let Some(other) = query
        .read_collections()
        .into_iter()
        .find(|name| name != collection && Some(name.as_str()) != written)
    {
        return Err(Error::Query(format!(
            "the handle of collection '{collection}' reads its own rows only, and this \
             statement reads '{other}' (a JOIN, a scalar subquery, a UNION / INTERSECT / \
             EXCEPT operand, a MATCH @collection or a DESCRIBE): run it through the \
             database's own query entry point"
        )));
    }
    let mut retargeted = query.clone();
    retarget_query(&mut retargeted, collection);
    Ok(if retargeted == *query {
        Cow::Borrowed(query)
    } else {
        Cow::Owned(retargeted)
    })
}

/// Whether the statement is `SHOW COLLECTIONS`, under an `EXPLAIN` or not:
/// a listing of every collection, which no handle answers for.
fn lists_collections(query: &Query) -> bool {
    let listed = query.explained().unwrap_or(query);
    matches!(
        listed.introspection,
        Some(IntrospectionStatement::ShowCollections)
    )
}

/// The name the statement's own `FROM` is written with — nominal on a
/// handle, which reads its collection whatever it says — or `None` for a
/// `MATCH`, which names none.
pub(crate) fn written_name(query: &Query) -> Option<&str> {
    if let Some(inner) = query.explained() {
        return written_name(inner);
    }
    if let Some(DmlStatement::SelectEdges(edges)) = &query.dml {
        return Some(&edges.collection);
    }
    (query.match_clause.is_none() && !query.select.from.is_empty())
        .then_some(query.select.from.as_str())
}

fn retarget_query(query: &mut Query, collection: &str) {
    if let Some(inner) = query.explained_mut() {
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
        self.retarget_joins(select);
        if let Some(condition) = select.where_clause.as_mut() {
            self.retarget_condition(condition);
        }
        for having in select.having.iter_mut().flat_map(|h| &mut h.conditions) {
            self.retarget_value(&mut having.value);
        }
    }

    /// Each self-join on the written name, its side still named as written.
    fn retarget_joins(&self, select: &mut SelectStatement) {
        if self.written == self.collection {
            return;
        }
        let base = super::base_alias(select).map(str::to_string);
        let written = select.joins.iter_mut();
        for join in written.filter(|join| join.table == self.written) {
            let name = std::mem::replace(&mut join.table, self.collection.to_string());
            join.alias.get_or_insert(name);
        }
        let joined = select.joins.iter().filter_map(|join| join.alias.clone());
        select.from_alias = base.into_iter().chain(joined).collect();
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
