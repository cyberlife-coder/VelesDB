//! Which search quality a statement's vector search runs at.
//!
//! An explicit `ef_search` wins over `mode` (or `quality`), as
//! `docs/VELESQL_SPEC.md` documents and REST resolves (#2274). The executor
//! (`QuerySearchOptions::resolved_quality`, the quality an index read runs
//! and the perfect cap guards) and the `WITH` reader (`validation_with.rs`,
//! which refuses a `rerank` beside a search that runs `perfect`) both ask
//! [`quality_that_runs`], so the reader never refuses an option on a
//! statement the executor runs another way.

use crate::SearchQuality;

/// The quality an explicit `ef_search` runs at: exactly that ef, as
/// `Custom(ef)`, never snapped to a coarser named profile.
#[must_use]
pub(crate) const fn ef_to_quality(ef_search: usize) -> SearchQuality {
    SearchQuality::Custom(ef_search)
}

/// The quality a search runs at when the statement names `ef_search` and
/// `mode`: `ef_search` when given, else `mode`; `None` when it names
/// neither, and the collection's configured quality applies.
#[must_use]
pub(crate) fn quality_that_runs(
    ef_search: Option<usize>,
    mode: Option<SearchQuality>,
) -> Option<SearchQuality> {
    ef_search.map(ef_to_quality).or(mode)
}
