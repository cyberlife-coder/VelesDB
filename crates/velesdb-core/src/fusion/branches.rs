//! The shape of a multi-vector fusion's input, shared by every engine that
//! fuses (`Collection::multi_query_search`, the WASM `NEAR_FUSED` executor):
//! how many query vectors one fusion takes, and how deep each per-vector
//! ranking (a *branch*) goes before the branches are fused.

/// The most query vectors one fusion accepts.
pub const MAX_FUSED_VECTORS: usize = 10;

/// Refuses a fusion of `count` query vectors that is not between one and
/// [`MAX_FUSED_VECTORS`].
///
/// # Errors
///
/// [`Error::Config`](crate::Error::Config) (`VELES-009`) for no vector, or
/// more than [`MAX_FUSED_VECTORS`].
pub fn validate_fused_vector_count(count: usize) -> crate::error::Result<()> {
    if count == 0 {
        return Err(crate::Error::Config(
            "multi_query_search requires at least one vector".into(),
        ));
    }
    if count > MAX_FUSED_VECTORS {
        return Err(crate::Error::Config(format!(
            "multi_query_search supports at most {MAX_FUSED_VECTORS} vectors, got {count}"
        )));
    }
    Ok(())
}

/// The fewest rows a ranked, approximate or fused read takes as candidates,
/// before its oversampling: every page whose `OFFSET + LIMIT` is within it
/// ranks the same pool, so it is a window of one ranking (ties broken by
/// ascending id). A deeper page ranks the pool of its own depth.
pub(crate) const CANDIDATE_FLOOR: usize = 100;

/// How many candidates per branch a multi-vector fusion (`NEAR_FUSED`,
/// `multi_query_search`) takes for each row of its depth.
pub(crate) const FUSED_OVERSAMPLING: usize = 5;

/// How many candidates per branch a hybrid dense + sparse (or dense + text)
/// fusion takes for each row of its depth.
pub(crate) const HYBRID_OVERSAMPLING: usize = 2;

/// How many candidates a search under `rerank = true` scores on their stored
/// vectors for each row of its depth.
#[cfg(feature = "persistence")]
pub(crate) const RERANK_OVERSAMPLING: usize = 4;

/// How many candidates a filtered batch search judges for each row of its
/// depth: its filters are read on the candidates alone.
#[cfg(feature = "persistence")]
pub(crate) const FILTERED_BATCH_OVERSAMPLING: usize = 4;

/// How many ranked rows a `NEAR` takes for each row of its depth when a
/// graph `MATCH` under `OR` or `NOT` is judged on them after the search.
#[cfg(feature = "persistence")]
pub(crate) const GRAPH_JUDGED_OVERSAMPLING: usize = 10;

/// The candidate depth of a read whose page depends on how many candidates
/// it takes: a product-quantized search's rescoring pool, a forced
/// rerank's, each branch of a hybrid or of a multi-vector fusion, the rows a
/// condition is judged on after the search. It is the rows the page reads
/// down to (`OFFSET + LIMIT`, or `k`), at least [`CANDIDATE_FLOOR`], times
/// the path's `oversampling`.
///
/// A metadata filter's headroom is not one
/// (`collection/search/query/fetch_window.rs`, `filtered_search_depth`).
#[must_use]
pub(crate) fn candidate_depth(rows: usize, oversampling: usize) -> usize {
    rows.max(CANDIDATE_FLOOR).saturating_mul(oversampling)
}

/// How many of a branch's best points enter the fusion when `top_k` fused
/// results are wanted: a branch is overfetched, so a point ranked just past
/// `top_k` by one query vector but near the top by another still counts.
/// The depth every ranked read takes: `top_k`, at least the candidate floor
/// of 100 rows, times the fusion's oversampling.
#[must_use]
pub fn branch_depth(top_k: usize) -> usize {
    candidate_depth(top_k, FUSED_OVERSAMPLING)
}

/// How many of each branch's best points enter a hybrid dense + sparse
/// fusion when `limit` fused results are wanted. The depth every ranked
/// read takes: `limit`, at least the candidate floor of 100 rows, times the
/// hybrid's oversampling.
///
/// Both the dense and the sparse branch can independently miss the globally
/// optimal result; fetching more candidates from each compensates for the
/// blind spots of the other. A filter does not deepen it: each branch admits
/// only the rows the filter matches (core's sparse branch,
/// `Collection::ranked_rows`), so this depth works at the fusion level, not
/// as a filter's headroom. Every engine running the hybrid search reads its
/// depth here — core's query pipeline and the WASM executor alike.
#[must_use]
pub fn dense_sparse_candidate_k(limit: usize) -> usize {
    candidate_depth(limit, HYBRID_OVERSAMPLING)
}

#[cfg(test)]
#[path = "branches_tests.rs"]
mod tests;
