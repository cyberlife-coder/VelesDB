//! Every collection a statement reads rows from, walked on the parsed AST.
//!
//! A text scan cannot answer this: the grammar matches a keyword without a
//! word boundary (`SELECTid`, `UNIONSELECT`, `JOINother` parse), and an
//! arrow `<--` is not a comment. [`Query::read_collections`] walks what the
//! parser built, so a binding or a client that keeps a statement to one
//! collection asks the engine's own reading of it.
//!
//! What is listed, in order of first appearance and once each: the `FROM`
//! of the statement and of every `UNION` / `INTERSECT` / `EXCEPT` operand,
//! each `JOIN`'s table, the `FROM` of every scalar subquery in any clause
//! (`WHERE`, `HAVING`, a DML statement's values and `WHERE`, a `MATCH`'s
//! `WHERE`), recursively, every `@collection` a `MATCH` node names (in a
//! `MATCH` statement or a graph `MATCH` predicate of a `WHERE`), the
//! collection of `SELECT EDGES`, and what an `EXPLAIN` carries. A `MATCH`
//! statement names no collection of its own — it walks the one it runs on
//! — and `SHOW` / `DESCRIBE` read no rows. A DML statement's own target is a
//! write, not listed; the collections its subqueries read are.

use std::collections::HashMap;

use super::ast::{Condition, DmlStatement, IntrospectionStatement, Query, SelectStatement, Value};
use super::graph_pattern::{GraphPattern, MatchClause};

impl Query {
    /// Every collection this statement reads rows from, in order of first
    /// appearance, each once (module docs of `velesql::read_collections`).
    #[must_use]
    pub fn read_collections(&self) -> Vec<String> {
        let mut reads = Reads::default();
        reads.query(self);
        reads.names
    }
}

#[derive(Default)]
struct Reads {
    names: Vec<String>,
}

impl Reads {
    fn add(&mut self, name: &str) {
        if !name.is_empty() && !self.names.iter().any(|known| known == name) {
            self.names.push(name.to_string());
        }
    }

    fn query(&mut self, query: &Query) {
        if let Some(IntrospectionStatement::Explain(inner)) = &query.introspection {
            self.query(inner);
            return;
        }
        if let Some(dml) = &query.dml {
            self.dml(dml);
        } else if let Some(clause) = &query.match_clause {
            self.add(&query.select.from);
            self.match_clause(clause);
        } else if query.is_select_query() {
            self.select(&query.select);
        }
        for (_, operand) in query.compound.iter().flat_map(|c| &c.operations) {
            self.select(operand);
        }
    }

    fn select(&mut self, select: &SelectStatement) {
        self.add(&select.from);
        for join in &select.joins {
            self.add(&join.table);
        }
        if let Some(condition) = &select.where_clause {
            self.condition(condition);
        }
        for having in select.having.iter().flat_map(|h| &h.conditions) {
            self.value(&having.value);
        }
    }

    fn match_clause(&mut self, clause: &MatchClause) {
        for pattern in &clause.patterns {
            self.pattern(pattern);
        }
        if let Some(condition) = &clause.where_clause {
            self.condition(condition);
        }
    }

    fn pattern(&mut self, pattern: &GraphPattern) {
        for node in &pattern.nodes {
            if let Some(collection) = &node.collection {
                self.add(collection);
            }
            self.properties(&node.properties);
        }
        for relationship in &pattern.relationships {
            self.properties(&relationship.properties);
        }
    }

    fn properties(&mut self, properties: &HashMap<String, Value>) {
        for value in properties.values() {
            self.value(value);
        }
    }

    fn dml(&mut self, dml: &DmlStatement) {
        match dml {
            DmlStatement::Insert(s) | DmlStatement::Upsert(s) => {
                s.rows.iter().flatten().for_each(|value| self.value(value));
            }
            DmlStatement::Update(s) => {
                s.assignments.iter().for_each(|a| self.value(&a.value));
                s.where_clause.iter().for_each(|c| self.condition(c));
            }
            DmlStatement::Delete(s) => self.condition(&s.where_clause),
            DmlStatement::SelectEdges(s) => {
                self.add(&s.collection);
                s.where_clause.iter().for_each(|c| self.condition(c));
            }
            DmlStatement::InsertEdge(_)
            | DmlStatement::DeleteEdge(_)
            | DmlStatement::InsertNode(_) => {}
        }
    }

    /// Every leaf is named: a new condition kind fails to compile here until
    /// it says what it reads.
    fn condition(&mut self, condition: &Condition) {
        match condition {
            Condition::And(left, right) | Condition::Or(left, right) => {
                self.condition(left);
                self.condition(right);
            }
            Condition::Not(inner) | Condition::Group(inner) => self.condition(inner),
            Condition::Comparison(leaf) => self.value(&leaf.value),
            Condition::Between(leaf) => {
                self.value(&leaf.low);
                self.value(&leaf.high);
            }
            Condition::In(leaf) => leaf.values.iter().for_each(|v| self.value(v)),
            Condition::Contains(leaf) => leaf.values.iter().for_each(|v| self.value(v)),
            Condition::GraphMatch(predicate) => self.pattern(&predicate.pattern),
            Condition::VectorSearch(_)
            | Condition::VectorFusedSearch(_)
            | Condition::SparseVectorSearch(_)
            | Condition::Similarity(_)
            | Condition::Like(_)
            | Condition::IsNull(_)
            | Condition::Match(_)
            | Condition::ContainsText(_)
            | Condition::GeoDistance(_)
            | Condition::GeoBbox(_) => {}
        }
    }

    fn value(&mut self, value: &Value) {
        if let Value::Subquery(subquery) = value {
            self.select(&subquery.select);
        }
    }
}
