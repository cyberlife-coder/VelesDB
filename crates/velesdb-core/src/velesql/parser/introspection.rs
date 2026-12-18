//! Introspection statement parsing (SHOW COLLECTIONS, DESCRIBE, EXPLAIN).

use super::{extract_identifier, Rule};
use crate::velesql::ast::{DescribeCollectionStatement, IntrospectionStatement, Query};
use crate::velesql::error::ParseError;
use crate::velesql::Parser;

impl Parser {
    /// Parses a `SHOW COLLECTIONS` statement.
    ///
    /// Grammar:
    /// ```text
    /// SHOW COLLECTIONS
    /// ```
    ///
    /// Returns `Result` for `dispatch_statement()` uniformity even though
    /// this particular variant never fails.
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn parse_show_collections_stmt(
        _pair: pest::iterators::Pair<Rule>,
    ) -> Result<Query, ParseError> {
        Ok(Query::new_introspection(
            IntrospectionStatement::ShowCollections,
        ))
    }

    /// Parses a `DESCRIBE [COLLECTION] <name>` statement.
    ///
    /// Grammar:
    /// ```text
    /// DESCRIBE [COLLECTION] identifier
    /// ```
    pub(crate) fn parse_describe_stmt(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<Query, ParseError> {
        let name = pair
            .into_inner()
            .find(|p| p.as_rule() == Rule::identifier)
            .map(|p| extract_identifier(&p))
            .ok_or_else(|| ParseError::syntax(0, "", "DESCRIBE requires a collection name"))?;

        Ok(Query::new_introspection(
            IntrospectionStatement::DescribeCollection(DescribeCollectionStatement { name }),
        ))
    }

    /// Parses an `EXPLAIN <read>` statement: the read is parsed by the
    /// parser of the statement it is, so `EXPLAIN` plans exactly what the
    /// engine runs.
    ///
    /// Grammar:
    /// ```text
    /// EXPLAIN (match_query | select_edges_stmt | compound_query)
    /// ```
    pub(crate) fn parse_explain_stmt(
        pair: pest::iterators::Pair<Rule>,
    ) -> Result<Query, ParseError> {
        let read = pair.into_inner().next().ok_or_else(|| {
            ParseError::syntax(0, "", "EXPLAIN requires a query (e.g. EXPLAIN SELECT ...)")
        })?;
        let inner_query = match read.as_rule() {
            Rule::match_query => Self::parse_match_query(read)?,
            Rule::select_edges_stmt => Self::parse_select_edges_stmt(read)?,
            _ => Self::parse_compound_query(read)?,
        };

        Ok(Query::new_introspection(IntrospectionStatement::Explain(
            Box::new(inner_query),
        )))
    }
}
