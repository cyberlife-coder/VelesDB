//! Python bindings for VelesQL query language.
//!
//! Provides parser access and query introspection for Python users.
//!
//! # Example
//!
//! ```python
//! from velesdb import VelesQL
//!
//! # Parse a query
//! parsed = VelesQL.parse("SELECT * FROM docs WHERE category = 'tech' LIMIT 10")
//! assert parsed.is_valid()
//! assert parsed.collection_name == "docs"
//! ```

// Exceptions created via pyo3::create_exception! macro
use pyo3::prelude::*;
use velesdb_core::velesql::{Parser as CoreParser, Query as CoreQuery};

pub use super::velesql_helpers::register_velesql_module;

// VelesQL syntax error exception.
pyo3::create_exception!(velesdb, VelesQLSyntaxError, pyo3::exceptions::PyException);

// VelesQL parameter error exception: core's `Error::QueryParameter`
// (VELES-038), a `$name` the caller did not bind or bound to a value its
// position cannot take (`collection_helpers::core_err`). A `ValueError`, the
// class every query error maps to, so an `except ValueError` written before
// the parameter error had its own class still catches it.
pyo3::create_exception!(
    velesdb,
    VelesQLParameterError,
    pyo3::exceptions::PyValueError
);

/// VelesQL query parser.
///
/// Example:
///     >>> from velesdb import VelesQL
///     >>> parsed = VelesQL.parse("SELECT * FROM docs LIMIT 10")
///     >>> print(parsed.collection_name)
///     'docs'
#[pyclass(frozen)]
pub struct VelesQL;

#[pymethods]
impl VelesQL {
    /// Parse a VelesQL query string.
    ///
    /// Args:
    ///     query: VelesQL query string to parse
    ///
    /// Returns:
    ///     ParsedStatement: Parsed query object for introspection
    ///
    /// Raises:
    ///     VelesQLSyntaxError: If the query has syntax errors
    ///
    /// Example:
    ///     >>> parsed = VelesQL.parse("SELECT * FROM documents WHERE category = 'tech'")
    ///     >>> assert parsed.is_valid()
    ///     >>> assert parsed.collection_name == "documents"
    #[staticmethod]
    fn parse(query: &str) -> PyResult<ParsedStatement> {
        CoreParser::parse(query)
            .map(|q| ParsedStatement { inner: q })
            .map_err(|e| {
                VelesQLSyntaxError::new_err(super::velesql_helpers::format_parse_error(&e))
            })
    }

    /// Validate a VelesQL query without full parsing.
    ///
    /// This is faster than parse() when you only need to check validity.
    ///
    /// Args:
    ///     query: VelesQL query string to validate
    ///
    /// Returns:
    ///     bool: True if the query is syntactically valid
    ///
    /// Example:
    ///     >>> VelesQL.is_valid("SELECT * FROM docs")
    ///     True
    ///     >>> VelesQL.is_valid("SELEC * FROM docs")
    ///     False
    #[staticmethod]
    fn is_valid(query: &str) -> bool {
        CoreParser::parse(query).is_ok()
    }
}

/// A parsed VelesQL statement.
///
/// Provides introspection into the query structure.
///
/// Example:
///     >>> parsed = VelesQL.parse("SELECT id, name FROM users WHERE active = true ORDER BY name")
///     >>> print(parsed.columns)
///     ['id', 'name']
///     >>> print(parsed.has_where_clause())
///     True
#[pyclass(frozen)]
pub struct ParsedStatement {
    pub(crate) inner: CoreQuery,
}

#[pymethods]
impl ParsedStatement {
    /// Check if the query is valid (always True for successfully parsed queries).
    ///
    /// Returns:
    ///     bool: True (always, since invalid queries raise exceptions during parsing)
    fn is_valid(&self) -> bool {
        true
    }

    /// Check if this is a SELECT query.
    ///
    /// Returns:
    ///     bool: True if this is a SELECT query
    fn is_select(&self) -> bool {
        self.inner.is_select_query()
    }

    /// Check if this is a MATCH (graph) query.
    ///
    /// Returns:
    ///     bool: True if this is a MATCH query
    fn is_match(&self) -> bool {
        self.inner.is_match_query()
    }

    /// Check if this is a DDL statement (CREATE/DROP COLLECTION).
    ///
    /// Returns:
    ///     bool: True if this is a DDL statement
    fn is_ddl(&self) -> bool {
        self.inner.is_ddl_query()
    }

    /// Check if this is a DML statement that writes (INSERT, UPSERT,
    /// UPDATE, DELETE, INSERT/DELETE EDGE, INSERT NODE).
    ///
    /// ``SELECT EDGES`` reads, so it is not one.
    ///
    /// Returns:
    ///     bool: True if this is a DML statement that writes
    fn is_dml(&self) -> bool {
        self.inner.is_dml_write()
    }

    /// Check if this is a ``SELECT EDGES`` statement: a read of a graph's
    /// edges, which ``is_dml()`` is false for.
    ///
    /// Returns:
    ///     bool: True if this is a ``SELECT EDGES`` statement
    fn is_select_edges(&self) -> bool {
        self.inner.is_select_edges_query()
    }

    /// Every collection this statement reads rows from, in order of first
    /// appearance, each once: the ``FROM`` of the statement and of every
    /// ``UNION`` / ``INTERSECT`` / ``EXCEPT`` operand, each ``JOIN``'s table,
    /// every scalar subquery's ``FROM`` in any clause, every MATCH node's
    /// ``@collection``, the collection of ``SELECT EDGES``, and what an
    /// ``EXPLAIN`` carries. Walked on the engine's own parse, so a keyword
    /// glued to the next word (``SELECTid``, ``UNIONSELECT``) is read as the
    /// engine reads it. A MATCH statement names no collection of its own
    /// (it walks the one it runs on), and ``SHOW COLLECTIONS`` reads none;
    /// ``DESCRIBE`` reads the one it describes. ``UPDATE``, ``DELETE`` and
    /// ``DELETE EDGE`` select what they write, so their target is read;
    /// ``INSERT``, ``UPSERT`` and ``TRUNCATE`` select nothing.
    ///
    /// Returns:
    ///     list[str]: The collection names
    fn read_collections(&self) -> Vec<String> {
        self.inner.read_collections()
    }

    /// Check if this is a DELETE statement.
    ///
    /// Returns:
    ///     bool: True if this is a DELETE or DELETE EDGE statement
    fn is_delete(&self) -> bool {
        matches!(
            &self.inner.dml,
            Some(velesdb_core::velesql::DmlStatement::Delete(_))
                | Some(velesdb_core::velesql::DmlStatement::DeleteEdge(_))
        )
    }

    /// Check if this is an INSERT EDGE statement.
    ///
    /// Returns:
    ///     bool: True if this is an INSERT EDGE statement
    fn is_insert_edge(&self) -> bool {
        matches!(
            &self.inner.dml,
            Some(velesdb_core::velesql::DmlStatement::InsertEdge(_))
        )
    }

    /// Get the collection name from the FROM clause, DDL, or DML statement.
    ///
    /// Returns:
    ///     str or None: Collection name, or None for MATCH queries
    #[getter]
    fn collection_name(&self) -> Option<String> {
        if let Some(ddl) = &self.inner.ddl {
            return Some(match ddl {
                velesdb_core::velesql::DdlStatement::CreateCollection(s) => s.name.clone(),
                velesdb_core::velesql::DdlStatement::DropCollection(s) => s.name.clone(),
                velesdb_core::velesql::DdlStatement::CreateIndex(s) => s.collection.clone(),
                velesdb_core::velesql::DdlStatement::DropIndex(s) => s.collection.clone(),
                velesdb_core::velesql::DdlStatement::Analyze(s) => s.collection.clone(),
                velesdb_core::velesql::DdlStatement::Truncate(s) => s.collection.clone(),
                velesdb_core::velesql::DdlStatement::AlterCollection(s) => s.collection.clone(),
                _ => return None,
            });
        }
        if let Some(name) = Self::dml_collection_name(&self.inner) {
            return Some(name);
        }
        let from = &self.inner.select.from;
        if from.is_empty() {
            None
        } else {
            Some(from.clone())
        }
    }

    /// Get the alias of the FROM collection, never a JOIN's.
    ///
    /// Returns:
    ///     str or None: The FROM alias, or None when the FROM collection is
    ///     not aliased (even if a JOIN is: ``FROM docs JOIN tags t`` gives None)
    #[getter]
    fn table_alias(&self) -> Option<String> {
        velesdb_core::velesql::base_alias(&self.inner.select).map(str::to_owned)
    }

    /// Get the FROM alias, if present, followed by each declared JOIN alias.
    /// Repeated names occupy one entry per declaration.
    ///
    /// Returns:
    ///     list[str]: All aliases, empty if none
    #[getter]
    fn table_aliases(&self) -> Vec<String> {
        self.inner.select.from_alias.clone()
    }

    /// Get the list of selected columns — one entry per SELECT-list item.
    ///
    /// The returned list covers every item in the SELECT list, in grammar
    /// order: regular columns, aggregate calls, `similarity()` expressions,
    /// qualified wildcards (`alias.*`), and window functions.
    ///
    /// Returns:
    ///     list[str]: Column identifiers, one per SELECT-list item. Use
    ///     the literal `'*'` for `SELECT *`. Qualified wildcards appear as
    ///     `'alias.*'`. Aliased expressions use the alias (or the bare
    ///     default for un-aliased similarity / window calls).
    ///
    /// Example:
    ///     >>> parsed = VelesQL.parse("SELECT id, name FROM users")
    ///     >>> parsed.columns
    ///     ['id', 'name']
    ///
    ///     >>> parsed = VelesQL.parse(
    ///     ...     "SELECT title, similarity() AS score, "
    ///     ...     "ROW_NUMBER() OVER (ORDER BY score DESC) AS rn FROM docs"
    ///     ... )
    ///     >>> parsed.columns
    ///     ['title', 'score', 'rn']
    ///
    /// Note (v1.13.0 contract completion):
    ///     Versions prior to v1.13.0 silently omitted `similarity()`
    ///     expressions and qualified wildcards from this list for mixed
    ///     SELECT statements. The full list is now returned. Callers that
    ///     relied on the shorter length must update their expectations.
    #[getter]
    fn columns(&self) -> Vec<String> {
        self.inner.select.columns.to_display_names()
    }

    /// Check if DISTINCT modifier is present.
    ///
    /// Returns:
    ///     bool: True if SELECT DISTINCT
    fn has_distinct(&self) -> bool {
        !matches!(
            self.inner.select.distinct,
            velesdb_core::velesql::DistinctMode::None
        )
    }

    /// Check if the query has a WHERE clause.
    ///
    /// Returns:
    ///     bool: True if WHERE clause is present
    fn has_where_clause(&self) -> bool {
        self.inner.select.where_clause.is_some()
    }

    /// Check if the query has an ORDER BY clause.
    ///
    /// Returns:
    ///     bool: True if ORDER BY clause is present
    fn has_order_by(&self) -> bool {
        self.inner.select.order_by.is_some()
    }

    /// Check if the query has a GROUP BY clause.
    ///
    /// Returns:
    ///     bool: True if GROUP BY clause is present
    fn has_group_by(&self) -> bool {
        self.inner.select.group_by.is_some()
    }

    /// Check if this statement is an aggregation: aggregate functions
    /// (``COUNT``, ``SUM``, ``AVG``, ``MIN``, ``MAX``) or a ``GROUP BY``, but
    /// not a vector ``GROUP BY`` (``GROUP BY`` over a ``NEAR`` search, which
    /// groups search hits). The engine's own verdict (core's
    /// ``Query::is_aggregation``): ``Database.execute_query`` refuses such a
    /// statement and every surface routes it to the aggregate engine by it.
    /// A column merely named ``count`` is no aggregate, and a MATCH or an
    /// aggregate inside a subquery only makes no aggregation.
    ///
    /// Returns:
    ///     bool: True if the statement is an aggregation
    fn is_aggregation(&self) -> bool {
        self.inner.is_aggregation()
    }

    /// Check if the query has a HAVING clause.
    ///
    /// Returns:
    ///     bool: True if HAVING clause is present
    fn has_having(&self) -> bool {
        self.inner.select.having.is_some()
    }

    /// Check if the query has JOINs.
    ///
    /// Returns:
    ///     bool: True if query contains JOIN clauses
    fn has_joins(&self) -> bool {
        !self.inner.select.joins.is_empty()
    }

    /// Check if the query uses FUSION (hybrid search).
    ///
    /// Returns:
    ///     bool: True if USING FUSION is present
    fn has_fusion(&self) -> bool {
        self.inner.select.fusion_clause.is_some()
    }

    /// Check if the query contains vector search (NEAR clause).
    ///
    /// Returns:
    ///     bool: True if query contains vector search
    fn has_vector_search(&self) -> bool {
        if let Some(ref cond) = self.inner.select.where_clause {
            Self::condition_has_vector_search(cond)
        } else {
            false
        }
    }

    /// Get the LIMIT value if present.
    ///
    /// Returns:
    ///     int or None: LIMIT value, or None if not specified
    #[getter]
    fn limit(&self) -> Option<u64> {
        self.inner.select.limit
    }

    /// Get the OFFSET value if present.
    ///
    /// Returns:
    ///     int or None: OFFSET value, or None if not specified
    #[getter]
    fn offset(&self) -> Option<u64> {
        self.inner.select.offset
    }

    /// Get the ORDER BY columns and directions.
    ///
    /// Returns:
    ///     list[tuple[str, str]]: List of (column, direction) tuples
    ///
    /// Example:
    ///     >>> parsed = VelesQL.parse("SELECT * FROM docs ORDER BY date DESC, name ASC")
    ///     >>> print(parsed.order_by)
    ///     [('date', 'DESC'), ('name', 'ASC')]
    #[getter]
    fn order_by(&self) -> Vec<(String, String)> {
        self.inner
            .select
            .order_by
            .as_deref()
            .map_or_else(Vec::new, |items| {
                items.iter().map(|item| item.to_display_pair()).collect()
            })
    }

    /// Get the GROUP BY columns.
    ///
    /// Returns:
    ///     list[str]: List of GROUP BY column names
    #[getter]
    fn group_by(&self) -> Vec<String> {
        match &self.inner.select.group_by {
            Some(gb) => gb.columns.clone(),
            None => Vec::new(),
        }
    }

    /// Get the number of JOIN clauses.
    ///
    /// Returns:
    ///     int: Number of JOINs in the query
    #[getter]
    fn join_count(&self) -> usize {
        self.inner.select.joins.len()
    }

    /// Get a string representation of the parsed query.
    fn __repr__(&self) -> String {
        let query_type = self.query_type_label();
        let coll = self
            .collection_name()
            .unwrap_or_else(|| "<graph>".to_string());
        format!("ParsedStatement({query_type} FROM {coll})")
    }

    /// Get a detailed string representation.
    fn __str__(&self) -> String {
        let mut parts = Vec::new();

        parts.push(format!("Type: {}", self.query_type_label()));

        if let Some(coll) = self.collection_name() {
            parts.push(format!("Collection: {}", coll));
        }

        let cols = self.columns();
        if cols.len() == 1 && cols[0] == "*" {
            parts.push("Columns: *".to_string());
        } else {
            parts.push(format!("Columns: {}", cols.join(", ")));
        }

        if self.has_where_clause() {
            parts.push("WHERE: present".to_string());
        }

        if self.has_vector_search() {
            parts.push("Vector search: yes".to_string());
        }

        if let Some(limit) = self.limit() {
            parts.push(format!("LIMIT: {}", limit));
        }

        parts.join("\n")
    }
}

// Private helpers and module registration are in velesql_helpers.rs

#[cfg(test)]
#[path = "velesql_tests.rs"]
mod tests;
