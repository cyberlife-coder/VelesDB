//! What a read gate decides for a statement: each collection the statement
//! reads, and how it reads it.
//!
//! [`Query::read_sites`] is the one walk that answers "what does this
//! statement read" (`velesql/read_collections.rs`). This module names, for
//! each site, the kind of read a gate is asked about, and lists the reads a
//! gate decides for a whole statement ([`Query::gate_reads`]). Core's read
//! gate (`database/read_authorization.rs`) classifies each read here, and an
//! engine without core's `Database` — the WASM executor — asks its own
//! observer about exactly the reads this module lists, before it looks up
//! any collection, so both engines decide the same collections.

use std::collections::HashMap;

use super::ast::{Condition, Query, SelectStatement};
use super::read_collections::ReadSite;
use crate::error::{Error, Result};

/// How a statement reads a collection: the operation a read gate is asked
/// about. Core's observer receives it as its `QueryOperationKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadAccess {
    /// A relational read: rows filtered by metadata, a `JOIN`'s secondary
    /// side, a `DESCRIBE`, the rows an `UPDATE` or a `DELETE` selects.
    Select,
    /// A read whose `WHERE` searches by vector (`NEAR`, `NEAR_FUSED`,
    /// `SPARSE_NEAR`, `similarity()`), with no full-text search.
    VectorSearch,
    /// A read whose `WHERE` runs a full-text `MATCH`, with no vector search.
    TextSearch,
    /// A read whose `WHERE` runs both a vector and a full-text search.
    HybridSearch,
    /// A graph read: a `MATCH` traversal, a `MATCH` predicate of a `WHERE`,
    /// a node's `@collection`, `SELECT EDGES`, the edge a `DELETE EDGE`
    /// selects.
    GraphTraversal,
}

impl ReadAccess {
    /// The read one SELECT makes, from its `WHERE`: vector and text search
    /// make it hybrid, either alone names it, neither makes it a relational
    /// select.
    #[must_use]
    pub fn of_select(select: &SelectStatement) -> Self {
        let where_clause = select.where_clause.as_ref();
        let has_vector = where_clause.is_some_and(Condition::has_vector_search);
        let has_text = where_clause.is_some_and(has_text_search);
        match (has_vector, has_text) {
            (true, true) => Self::HybridSearch,
            (true, false) => Self::VectorSearch,
            (false, true) => Self::TextSearch,
            (false, false) => Self::Select,
        }
    }

    /// The read a statement makes of its own target: a `MATCH` traverses
    /// it, any other read is classified by its SELECT.
    #[must_use]
    pub fn of_statement(query: &Query) -> Self {
        if query.is_match_query() {
            Self::GraphTraversal
        } else {
            Self::of_select(&query.select)
        }
    }
}

/// Whether `condition` runs a scored full-text `MATCH` search.
/// `CONTAINS_TEXT` is a substring filter on metadata, not a search.
fn has_text_search(condition: &Condition) -> bool {
    match condition {
        Condition::Match(_) => true,
        Condition::And(left, right) | Condition::Or(left, right) => {
            has_text_search(left) || has_text_search(right)
        }
        Condition::Group(inner) | Condition::Not(inner) => has_text_search(inner),
        _ => false,
    }
}

/// One read a gate decides: the collection, and how it is read.
///
/// [`Query::gate_reads`] lists them; a caller reads them and cannot build
/// one, so a field can be added without breaking anyone:
///
/// ```compile_fail,E0639
/// let _ = velesdb_core::velesql::GateRead {
///     collection: "docs",
///     access: velesdb_core::velesql::ReadAccess::Select,
/// };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GateRead<'q> {
    /// The collection read.
    pub collection: &'q str,
    /// How it is read.
    pub access: ReadAccess,
}

impl ReadSite<'_> {
    /// How this site reads its collection.
    pub(crate) fn access(&self) -> ReadAccess {
        match self {
            Self::Target(statement) => ReadAccess::of_statement(statement),
            Self::Operand(select) => ReadAccess::of_select(select),
            Self::Subquery { subquery, .. } => ReadAccess::of_select(&subquery.select),
            Self::Join(_) | Self::Describe(_) | Self::WrittenRows(_) => ReadAccess::Select,
            Self::MatchNode(_)
            | Self::GraphPredicate(_)
            | Self::SelectEdges(_)
            | Self::RemovedEdge(_) => ReadAccess::GraphTraversal,
        }
    }
}

impl Query {
    /// Every read a gate decides for this statement, each `(collection,
    /// access)` once, in first-read order: a top-level `MATCH`'s target when
    /// its `_collection` parameter names it ([`fn@super::collection_target`]),
    /// then every site `Query::read_sites` lists — the `FROM` of the
    /// statement and of each set-operation operand, each `JOIN`'s table,
    /// every scalar subquery's `FROM`, every `@collection`, the graph a
    /// `MATCH` predicate of a `WHERE` walks, `SELECT EDGES`,
    /// `DESCRIBE`, the target of an `UPDATE`, a `DELETE` or a `DELETE EDGE`,
    /// which selects what it writes, and what an `EXPLAIN` carries. `SHOW
    /// COLLECTIONS` reads none, and neither does a write that selects
    /// nothing (`INSERT`, `UPSERT`, `INSERT EDGE`, `INSERT NODE`,
    /// `TRUNCATE`). A site with no name (a `MATCH` with no target) is not
    /// listed: its executor refuses it.
    ///
    /// # Errors
    ///
    /// [`super::collection_param`]'s error for a `_collection` that is not a
    /// non-empty string, on a top-level `MATCH`.
    pub fn gate_reads<'q>(
        &'q self,
        params: &'q HashMap<String, serde_json::Value>,
    ) -> Result<Vec<GateRead<'q>>> {
        let mut reads: Vec<GateRead<'q>> = Vec::new();
        let mut push = |read: GateRead<'q>| {
            if !read.collection.is_empty() && !reads.contains(&read) {
                reads.push(read);
            }
        };
        let planned = self.explained().unwrap_or(self);
        if planned.is_match_query() {
            if let Some(target) = super::collection_target(planned, params)? {
                push(GateRead {
                    collection: target,
                    access: ReadAccess::GraphTraversal,
                });
            }
        }
        for site in self.read_sites() {
            push(GateRead {
                collection: site.collection(),
                access: site.access(),
            });
        }
        Ok(reads)
    }

    /// Refuses a read that names a collection that does not exist: every
    /// collection [`Self::gate_reads`] lists — a `FROM`, a `JOIN`'s side, a
    /// set-operation operand, a scalar subquery's `FROM`, a `MATCH` target
    /// or `@collection`, a `SELECT EDGES` collection, the target of a write
    /// that selects what it writes — must be one `exists`
    /// knows. The one rule an engine answers a missing collection by, before
    /// it plans or reads a row: core's `Database` and the WASM executor each
    /// say only which collections they hold.
    ///
    /// # Errors
    ///
    /// [`Self::gate_reads`]'s error, then [`Error::CollectionNotFound`]
    /// (`VELES-002`) naming the first read, in first-read order, that
    /// `exists` does not know.
    ///
    /// ```
    /// use std::collections::HashMap;
    /// use velesdb_core::velesql::Parser;
    ///
    /// let params = HashMap::new();
    /// let held = |read: &velesdb_core::velesql::GateRead<'_>| read.collection == "docs";
    /// for sql in [
    ///     "SELECT * FROM docs JOIN nowhere ON docs.id = nowhere.id",
    ///     "SELECT * FROM docs UNION SELECT * FROM nowhere",
    ///     "EXPLAIN SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM nowhere)",
    /// ] {
    ///     let read = Parser::parse(sql).expect("parses");
    ///     let refused = read.ensure_reads_exist(&params, held).expect_err(sql);
    ///     assert_eq!(refused.code(), "VELES-002", "{sql}");
    /// }
    /// let read = Parser::parse("SELECT * FROM docs").expect("parses");
    /// assert!(read.ensure_reads_exist(&params, held).is_ok());
    /// ```
    pub fn ensure_reads_exist(
        &self,
        params: &HashMap<String, serde_json::Value>,
        exists: impl Fn(&GateRead<'_>) -> bool,
    ) -> Result<()> {
        match self.gate_reads(params)?.iter().find(|read| !exists(read)) {
            Some(missing) => Err(Error::CollectionNotFound(missing.collection.to_string())),
            None => Ok(()),
        }
    }
}
