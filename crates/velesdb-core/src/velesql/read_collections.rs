//! Every collection a statement reads, walked once on the parsed AST.
//!
//! A text scan cannot answer this: the grammar matches a keyword without a
//! word boundary (`SELECTid`, `UNIONSELECT`, `JOINother` parse), and an
//! arrow `<--` is not a comment. [`Query::read_sites`] walks what the parser
//! built, matching every clause exhaustively, and is the one owner of "what
//! does this statement read": [`Query::read_collections`] lists its names,
//! the read gate decides each site (`database/read_authorization.rs`), and
//! the scalar-subquery resolver finds what it resolves there
//! (`database/subquery_resolver.rs`).
//!
//! The sites, in order of first appearance: the `FROM` of the statement and
//! of every `UNION` / `INTERSECT` / `EXCEPT` operand, each `JOIN`'s table,
//! the `FROM` of every scalar subquery in any clause (`WHERE`, `HAVING`, a
//! DML statement's values and `WHERE`, a `MATCH`'s `WHERE` and node
//! properties), recursively, every `@collection` a `MATCH` node names (in a
//! `MATCH` statement or a graph `MATCH` predicate of a `WHERE`), the graph
//! such a predicate walks — the `FROM`'s of its SELECT, its target's in a
//! write: nodes and edges no row of the statement carries —, the collection of
//! `SELECT EDGES`, the collection a `DESCRIBE` reads, and what an `EXPLAIN`
//! carries. A `MATCH` statement's own target is listed when the statement names
//! it (a handle's scoping writes it); otherwise its `_collection` parameter
//! names it, which no walk of the statement can see. `SHOW COLLECTIONS` reads
//! no collection.
//!
//! A write that selects what it writes reads its own target: the rows an
//! `UPDATE` or a `DELETE` finds, the edge a `DELETE EDGE` removes. A write
//! that states its rows or its edge (`INSERT`, `UPSERT`, `INSERT EDGE`,
//! `INSERT NODE`) selects nothing, and neither does a `TRUNCATE`: only what
//! their subqueries read is listed.

use super::ast::{
    Condition, DmlStatement, IntrospectionStatement, Query, SelectStatement, Subquery, Value,
};
use super::graph_pattern::{GraphPattern, MatchClause};

/// One read a statement makes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ReadSite<'a> {
    /// The statement's own `FROM` (a `MATCH`'s when it names one), carried
    /// with the statement it is the target of.
    Target(&'a Query),
    /// The `FROM` of a `UNION` / `INTERSECT` / `EXCEPT` operand.
    Operand(&'a SelectStatement),
    /// A `JOIN`'s secondary collection.
    Join(&'a str),
    /// A scalar subquery, the clause it sits in, and whether it sits inside
    /// another subquery.
    Subquery {
        subquery: &'a Subquery,
        outer: Outer<'a>,
        nested: bool,
    },
    /// The `@collection` a `MATCH` node is read from.
    MatchNode(&'a str),
    /// The collection whose graph a `MATCH` predicate of a `WHERE` walks.
    GraphPredicate(&'a str),
    /// The collection `SELECT EDGES` lists.
    SelectEdges(&'a str),
    /// The collection a `DESCRIBE` reads.
    Describe(&'a str),
    /// The rows an `UPDATE` or a `DELETE` selects in its target.
    WrittenRows(&'a str),
    /// The edge a `DELETE EDGE` selects in its target.
    RemovedEdge(&'a str),
}

/// The clause a scalar subquery sits in: what it would be correlated with.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Outer<'a> {
    /// A SELECT's `WHERE` or `HAVING`.
    Select(&'a SelectStatement),
    /// A DML statement's `WHERE`, on its target table.
    Table(&'a str),
    /// A DML statement's values: nothing to correlate with.
    Values,
    /// A graph clause — a `MATCH`'s `WHERE` or node properties, a graph
    /// predicate, `SELECT EDGES`' `WHERE` — the graph engine reads.
    Graph,
}

impl<'a> Outer<'a> {
    /// The collection whose graph a `MATCH` predicate of this clause walks;
    /// `None` in a graph clause, whose own read lists its graph, and which
    /// runs no such predicate.
    fn walked_graph(self) -> Option<&'a str> {
        match self {
            Self::Select(select) => Some(&select.from),
            Self::Table(table) => Some(table),
            Self::Values | Self::Graph => None,
        }
    }
}

impl<'a> ReadSite<'a> {
    /// The collection this site reads, borrowed from the statement.
    pub(crate) fn collection(&self) -> &'a str {
        match *self {
            Self::Target(statement) => &statement.select.from,
            Self::Join(name)
            | Self::MatchNode(name)
            | Self::GraphPredicate(name)
            | Self::SelectEdges(name)
            | Self::Describe(name)
            | Self::WrittenRows(name)
            | Self::RemovedEdge(name) => name,
            Self::Operand(select) => &select.from,
            Self::Subquery { subquery, .. } => &subquery.select.from,
        }
    }

    /// Whether this is what a write selects, or the edge it removes, of
    /// `collection`: the write's own target.
    #[cfg(feature = "persistence")]
    pub(crate) fn is_written(&self, collection: &str) -> bool {
        matches!(self, Self::WrittenRows(name) | Self::RemovedEdge(name) if *name == collection)
    }

    /// Whether this is a scalar subquery the database resolves before the
    /// statement runs: one in a SELECT or DML clause, not inside another
    /// subquery (which its own resolution reaches), and not correlated
    /// with the clause it sits in. `None` when the site is no such subquery
    /// slot; `Some(false)` for one left to the validator (a correlated one,
    /// or one in a graph clause, [`Self::graph_subquery`]).
    pub(crate) fn resolvable_subquery(&self) -> Option<bool> {
        let Self::Subquery {
            subquery,
            outer,
            nested: false,
        } = self
        else {
            return None;
        };
        match outer {
            Outer::Select(select) => {
                Some(!subquery.references_outer_table(&select.outer_table_scope()))
            }
            Outer::Table(table) => Some(!subquery.references_outer_table(&[table])),
            Outer::Values => Some(true),
            Outer::Graph => Some(false),
        }
    }
}

impl<'a> ReadSite<'a> {
    /// The collection a scalar subquery in a graph clause names, when this
    /// is one: the graph engine never runs it, and the validator refuses
    /// it (`V010`) rather than let it compare with nothing.
    pub(crate) fn graph_subquery(&self) -> Option<&'a str> {
        match *self {
            Self::Subquery {
                subquery,
                outer: Outer::Graph,
                nested: false,
            } => Some(&subquery.select.from),
            _ => None,
        }
    }
}

impl Query {
    /// Every collection this statement reads rows from, in order of first
    /// appearance, each once (module docs of `velesql::read_collections`).
    #[must_use]
    pub fn read_collections(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for site in self.read_sites() {
            let name = site.collection();
            if !name.is_empty() && !names.iter().any(|known| known == name) {
                names.push(name.to_string());
            }
        }
        names
    }

    /// Whether this statement holds a scalar subquery anywhere — its
    /// `WHERE`, `HAVING`, a set-operation operand, a write's `WHERE` or
    /// values, a graph clause, the read an `EXPLAIN` carries: a value the
    /// statement only knows once it runs.
    ///
    /// ```
    /// use velesdb_core::velesql::Parser;
    ///
    /// let has = |sql| Parser::parse(sql).expect("parses").has_subquery();
    /// assert!(has("SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other)"));
    /// assert!(has("EXPLAIN SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other)"));
    /// assert!(has("SELECT * FROM docs UNION SELECT * FROM other WHERE x = (SELECT MIN(x) FROM docs)"));
    /// assert!(!has("SELECT * FROM docs JOIN other ON docs.id = other.id"));
    /// ```
    #[must_use]
    pub fn has_subquery(&self) -> bool {
        self.read_sites()
            .iter()
            .any(|site| matches!(site, ReadSite::Subquery { .. }))
    }

    /// Every read this statement makes, in order (module docs).
    #[must_use]
    pub(crate) fn read_sites(&self) -> Vec<ReadSite<'_>> {
        let mut walk = Walk::default();
        walk.query(self);
        walk.sites
    }
}

impl MatchClause {
    /// Every read this clause makes ([`Query::read_sites`]): what a bare
    /// clause run on a collection (REST `/match`) reads beside it.
    #[must_use]
    pub(crate) fn read_sites(&self) -> Vec<ReadSite<'_>> {
        let mut walk = Walk::default();
        walk.match_clause(self);
        walk.sites
    }
}

#[derive(Default)]
struct Walk<'a> {
    sites: Vec<ReadSite<'a>>,
    depth: usize,
}

impl<'a> Walk<'a> {
    fn query(&mut self, query: &'a Query) {
        if let Some(introspection) = &query.introspection {
            return self.introspection(introspection);
        }
        if let Some(dml) = &query.dml {
            self.dml(dml);
        } else if let Some(clause) = &query.match_clause {
            self.sites.push(ReadSite::Target(query));
            self.match_clause(clause);
        } else if query.is_select_query() {
            self.sites.push(ReadSite::Target(query));
            self.select(&query.select);
        }
        for (_, operand) in query.compound.iter().flat_map(|c| &c.operations) {
            self.sites.push(ReadSite::Operand(operand));
            self.select(operand);
        }
    }

    /// Every statement is named: a new one fails to compile here until it
    /// says what it reads.
    fn introspection(&mut self, introspection: &'a IntrospectionStatement) {
        match introspection {
            IntrospectionStatement::DescribeCollection(describe) => {
                self.sites.push(ReadSite::Describe(&describe.name));
            }
            IntrospectionStatement::Explain(inner) => self.query(inner),
            IntrospectionStatement::ShowCollections => {}
        }
    }

    /// What a SELECT reads beside its own `FROM`.
    fn select(&mut self, select: &'a SelectStatement) {
        for join in &select.joins {
            self.sites.push(ReadSite::Join(&join.table));
        }
        if let Some(condition) = &select.where_clause {
            self.condition(condition, Outer::Select(select));
        }
        for having in select.having.iter().flat_map(|h| &h.conditions) {
            self.value(&having.value, Outer::Select(select));
        }
    }

    fn match_clause(&mut self, clause: &'a MatchClause) {
        for pattern in &clause.patterns {
            self.pattern(pattern);
        }
        if let Some(condition) = &clause.where_clause {
            self.condition(condition, Outer::Graph);
        }
    }

    fn pattern(&mut self, pattern: &'a GraphPattern) {
        for node in &pattern.nodes {
            if let Some(collection) = &node.collection {
                self.sites.push(ReadSite::MatchNode(collection));
            }
            node.properties
                .values()
                .for_each(|v| self.value(v, Outer::Graph));
        }
        for relationship in &pattern.relationships {
            relationship
                .properties
                .values()
                .for_each(|v| self.value(v, Outer::Graph));
        }
    }

    fn dml(&mut self, dml: &'a DmlStatement) {
        match dml {
            DmlStatement::Insert(s) | DmlStatement::Upsert(s) => {
                s.rows
                    .iter()
                    .flatten()
                    .for_each(|v| self.value(v, Outer::Values));
            }
            DmlStatement::Update(s) => {
                self.sites.push(ReadSite::WrittenRows(&s.table));
                s.assignments
                    .iter()
                    .for_each(|a| self.value(&a.value, Outer::Values));
                let table = Outer::Table(&s.table);
                s.where_clause.iter().for_each(|c| self.condition(c, table));
            }
            DmlStatement::Delete(s) => {
                self.sites.push(ReadSite::WrittenRows(&s.table));
                self.condition(&s.where_clause, Outer::Table(&s.table));
            }
            DmlStatement::DeleteEdge(s) => self.sites.push(ReadSite::RemovedEdge(&s.collection)),
            DmlStatement::SelectEdges(s) => {
                self.sites.push(ReadSite::SelectEdges(&s.collection));
                s.where_clause
                    .iter()
                    .for_each(|c| self.condition(c, Outer::Graph));
            }
            DmlStatement::InsertEdge(_) | DmlStatement::InsertNode(_) => {}
        }
    }

    /// Every leaf is named: a new condition kind fails to compile here until
    /// it says what it reads.
    fn condition(&mut self, condition: &'a Condition, outer: Outer<'a>) {
        match condition {
            Condition::And(left, right) | Condition::Or(left, right) => {
                self.condition(left, outer);
                self.condition(right, outer);
            }
            Condition::Not(inner) | Condition::Group(inner) => self.condition(inner, outer),
            Condition::Comparison(leaf) => self.value(&leaf.value, outer),
            Condition::Between(leaf) => {
                self.value(&leaf.low, outer);
                self.value(&leaf.high, outer);
            }
            Condition::In(leaf) => leaf.values.iter().for_each(|v| self.value(v, outer)),
            Condition::Contains(leaf) => leaf.values.iter().for_each(|v| self.value(v, outer)),
            Condition::GraphMatch(predicate) => {
                self.sites
                    .extend(outer.walked_graph().map(ReadSite::GraphPredicate));
                self.pattern(&predicate.pattern);
            }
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

    fn value(&mut self, value: &'a Value, outer: Outer<'a>) {
        if let Value::Subquery(subquery) = value {
            self.sites.push(ReadSite::Subquery {
                subquery,
                outer,
                nested: self.depth > 0,
            });
            self.depth += 1;
            self.select(&subquery.select);
            self.depth -= 1;
        }
    }
}
