//! The defaults of a graph traversal, compiled in every build.
//!
//! `graph::traversal` re-exports them (`collection::graph::DEFAULT_MAX_DEPTH`
//! and `DEFAULT_TRAVERSAL_LIMIT`, the public paths) and
//! `TraversalConfig::default` reads them; the cost model in `query_cost`,
//! which compiles without the `persistence` feature that gates `graph`,
//! reads them here. One definition, so the two cannot drift.

/// Default maximum depth for unbounded traversals.
pub const DEFAULT_MAX_DEPTH: u32 = 3;

/// Default number of results a traversal returns when the caller sets no
/// limit: what `TraversalConfig::default` uses, and what every surface
/// that fills a request's missing `limit` reads, so they cannot drift.
pub const DEFAULT_TRAVERSAL_LIMIT: usize = 100;
