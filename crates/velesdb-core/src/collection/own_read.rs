//! The statement a collection's own query API runs: that collection's rows,
//! and nothing a collection cannot answer for.
//!
//! `VectorCollection`, `GraphCollection`, `MetadataCollection` and
//! `AnyCollection` run a statement on one collection, with no database
//! behind them to read another collection, resolve a scalar subquery or run
//! the aggregate engine. Their `execute_query` and `execute_query_str` go
//! through [`Collection::own_read`], their `execute_aggregate` through
//! [`Collection::own_rows`] — the boundary every binding's handle uses too
//! ([`scope_to_collection`](crate::velesql::scope_to_collection)) — and
//! refuse, with `VELES-010` naming where to run it, what they used to answer
//! with the wrong rows:
//!
//! - a statement that is neither a SELECT nor a MATCH (the collection's
//!   rows, a `DELETE` having deleted none);
//! - an aggregation given to the query API (its scanned rows);
//! - a JOIN, of the collection itself included (its own rows, joined to
//!   nothing);
//! - an operand or a MATCH `@collection` on another collection (its own
//!   rows, or none);
//! - a scalar subquery (left unresolved, so it compared against nothing).

use std::borrow::Cow;

use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::velesql::{Query, ReadSite};

impl Collection {
    /// `query` as this collection's own query API runs it (module docs).
    ///
    /// # Errors
    ///
    /// `VELES-010` for an aggregation, and [`Self::own_rows`]' refusals.
    pub(crate) fn own_read<'q>(&self, query: &'q Query) -> Result<Cow<'q, Query>> {
        if query.is_aggregation() {
            return Err(Error::Query(format!(
                "the query API of collection '{}' returns rows, and this statement is an \
                 aggregation (COUNT, SUM, AVG, MIN, MAX or GROUP BY): run it through the \
                 collection's execute_aggregate, or Database::execute_statement",
                self.config().name
            )));
        }
        self.own_rows(query)
    }

    /// `query` reading this collection's rows alone, whether it returns or
    /// aggregates them.
    ///
    /// # Errors
    ///
    /// `VELES-010` for a statement that is neither a SELECT nor a MATCH, a
    /// scalar subquery, a JOIN, and every read
    /// [`scope_to_collection`](crate::velesql::scope_to_collection) refuses.
    pub(crate) fn own_rows<'q>(&self, query: &'q Query) -> Result<Cow<'q, Query>> {
        let name = self.config().name;
        if !query.is_select_query() && !query.is_match_query() {
            return Err(Error::Query(format!(
                "the query API of collection '{name}' runs a SELECT or a MATCH, and this \
                 statement is neither: run it through Database::execute_statement"
            )));
        }
        let sites = query.read_sites();
        if let Some(site) = sites
            .iter()
            .find(|site| matches!(site, ReadSite::Subquery { .. }))
        {
            return Err(Error::Query(format!(
                "the query API of collection '{name}' resolves no scalar subquery, and this \
                 statement reads one on '{}': run it through Database::execute_query",
                site.collection()
            )));
        }
        let own = crate::velesql::scope_to_collection(query, &name)?;
        let mut operands = query.compound.iter().flat_map(|c| &c.operations);
        if !query.select.joins.is_empty() || operands.any(|(_, s)| !s.joins.is_empty()) {
            return Err(Error::Query(format!(
                "the query API of collection '{name}' runs no JOIN, and this statement joins \
                 '{name}' to itself: run it through Database::execute_statement"
            )));
        }
        Ok(own)
    }
}
