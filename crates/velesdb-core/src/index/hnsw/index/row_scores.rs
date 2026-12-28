//! Which scorer gives a search's rows their score, decided in one place, and
//! the scores of individual mapped rows when a SQL order reads an entire
//! ranking.
//!
//! A graph walk ranks its candidates by the graph's own distance. Unless the
//! caller asks for that score, or the index was built without exact
//! distances, a row leaves the index with the score of the vector the index
//! stores for it — whatever the depth the search read to, so the same row
//! carries the same score on a short page, on a page past half the index and
//! in an ordered scan of every row. [`HnswIndex::row_scores`] is that rule:
//! every search asks it which scorer to run, and every reader of a search's
//! rows asks it which scorer ran.

use super::HnswIndex;
use crate::scored_result::ScoredResult;
use crate::SearchQuality;

/// The native scorer that gives a NEAR result its primary score.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IndexRowScores {
    /// The graph's distance, turned into the metric's score.
    Graph,
    /// The stored vector's score, as the exhaustive scan computes it.
    Arena,
    /// The stored vector's score, as a search restricted to a bitmap
    /// computes it, on the host.
    Bitmap,
    /// The stored vector's score, as a rescoring of the walk's candidates
    /// computes it — on the device when the pool the search rescores is
    /// large enough ([`HnswIndex::rescores_on_device`]). The search passes
    /// `device` down to the rescoring, which decides nothing of its own.
    Rerank { device: bool },
}

/// Which of the index's searches runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeSearch {
    /// The search of a quality profile, nothing else asked.
    Automatic,
    /// The caller asked for the stored vectors' scores (`rerank = true`).
    #[cfg(feature = "persistence")]
    Reranked,
    /// The caller asked for the graph's scores (`rerank = false`).
    #[cfg(feature = "persistence")]
    GraphOnly,
}

/// Which of the index's searches restricted to a bitmap of admitted ids
/// runs. None of them scores on a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BitmapSearch {
    /// The graph walk among the admitted ids, nothing else asked.
    Walk,
    /// The caller asked for the graph's scores (`rerank = false`).
    #[cfg(feature = "persistence")]
    GraphOnly,
    /// The exact scan of the bitmap's rows, and a walk whose caller asked
    /// for the stored vectors' scores (`rerank = true`).
    #[cfg(feature = "persistence")]
    Stored,
}

#[cfg(feature = "persistence")]
impl NativeSearch {
    /// The unrestricted search a `rerank` option asks for.
    pub(crate) const fn of(rerank: Option<bool>) -> Self {
        match rerank {
            None => Self::Automatic,
            Some(true) => Self::Reranked,
            Some(false) => Self::GraphOnly,
        }
    }
}

#[cfg(feature = "persistence")]
impl BitmapSearch {
    /// The search restricted to a bitmap a `rerank` option asks for: the
    /// exact `scan` of its rows, or the graph walk among them.
    pub(crate) const fn of(rerank: Option<bool>, scan: bool) -> Self {
        match (rerank, scan) {
            (Some(false), _) => Self::GraphOnly,
            (Some(true), _) | (None, true) => Self::Stored,
            (None, false) => Self::Walk,
        }
    }
}

impl HnswIndex {
    /// The scorer of the `k` rows `search` returns at `quality`, and for a
    /// rescoring the device it runs on, decided for the pool the search
    /// rescores to return them ([`Self::rescored_pool`]).
    ///
    /// | search | scorer |
    /// |---|---|
    /// | `GraphOnly` | the graph (`Perfect` still reads every row) |
    /// | `Reranked` | the stored vectors, rescored |
    /// | `Automatic` | the stored vectors: the exhaustive scan under `Perfect` or on an index small enough to scan, else rescored; the graph with exact distances off |
    ///
    /// `Perfect` scans every stored vector, so its rows carry their stored
    /// vector's score on every index, exact distances on or off.
    ///
    /// Neither `k` nor the index's size against it is an input: a default
    /// search returns the stored vector's score at any depth.
    pub(crate) fn row_scores(
        &self,
        search: NativeSearch,
        quality: SearchQuality,
        k: usize,
    ) -> IndexRowScores {
        match search {
            #[cfg(feature = "persistence")]
            NativeSearch::GraphOnly => IndexRowScores::Graph,
            #[cfg(feature = "persistence")]
            NativeSearch::Reranked => self.rerank_row_scores(quality, k),
            NativeSearch::Automatic => self.automatic_scores(quality, k),
        }
    }

    /// The scorer of the rows a search restricted to a bitmap returns at
    /// `quality`, whatever their number: the graph's or the stored vectors',
    /// clamped, always on the host.
    ///
    /// | search | scorer |
    /// |---|---|
    /// | `GraphOnly` | the graph (`Perfect` still reads every admitted row) |
    /// | `Stored` | the stored vectors |
    /// | `Walk` | the stored vectors: the scan of the bitmap under `Perfect` or on an index small enough to scan, else the walk; the graph with exact distances off |
    pub(crate) fn bitmap_row_scores(
        &self,
        search: BitmapSearch,
        quality: SearchQuality,
    ) -> IndexRowScores {
        match search {
            #[cfg(feature = "persistence")]
            BitmapSearch::GraphOnly => IndexRowScores::Graph,
            #[cfg(feature = "persistence")]
            BitmapSearch::Stored => IndexRowScores::Bitmap,
            BitmapSearch::Walk => self.bitmap_walk_scores(quality),
        }
    }

    fn bitmap_walk_scores(&self, quality: SearchQuality) -> IndexRowScores {
        if self.scans_bitmap_rows(quality) || self.enable_vector_storage {
            IndexRowScores::Bitmap
        } else {
            IndexRowScores::Graph
        }
    }

    fn automatic_scores(&self, quality: SearchQuality, k: usize) -> IndexRowScores {
        if self.scans_every_row(quality) {
            return IndexRowScores::Arena;
        }
        if !self.enable_vector_storage {
            return IndexRowScores::Graph;
        }
        self.rerank_row_scores(quality, k)
    }

    /// Whether a default search at `quality` scans every stored vector
    /// rather than walk the graph: `Perfect` on every index, any quality on
    /// one small enough to scan.
    pub(super) fn scans_every_row(&self, quality: SearchQuality) -> bool {
        self.exact_small_index() || quality == SearchQuality::Perfect
    }

    /// Whether a bitmap search at `quality` scans every row of its bitmap
    /// rather than walk the graph.
    pub(super) fn scans_bitmap_rows(&self, quality: SearchQuality) -> bool {
        quality == SearchQuality::Perfect || self.exact_small_index()
    }

    fn rerank_row_scores(&self, quality: SearchQuality, k: usize) -> IndexRowScores {
        let device = self.rescores_on_device(self.rescored_pool(quality, k));
        IndexRowScores::Rerank { device }
    }

    /// The rows a rescoring search for `k` rows at `quality` rescores: its
    /// oversampled pool ([`Self::oversampled_pool`]), or the `k` rows its
    /// walk read.
    fn rescored_pool(&self, quality: SearchQuality, k: usize) -> usize {
        let ef_search = quality.ef_search_for_scale(k, self.len());
        self.oversampled_pool(quality, k, ef_search).unwrap_or(k)
    }

    /// Whether a rescoring of `pool` rows runs on the device: the one
    /// decision of the device, made once for the pool a search rescores
    /// ([`Self::row_scores`], or the caller of an explicit rerank, which
    /// names its own pool) and passed down to the rescoring.
    pub(super) fn rescores_on_device(&self, pool: usize) -> bool {
        #[cfg(feature = "gpu")]
        let device = crate::gpu::GpuAccelerator::should_rerank_gpu(pool, self.dimension);
        #[cfg(not(feature = "gpu"))]
        let device = {
            let _ = (self, pool);
            false
        };
        device
    }

    /// `rows`, each with the score the graph gives the vector it stores for
    /// it, in their order. A row the index no longer maps is dropped.
    pub(super) fn graph_scored(&self, query: &[f32], rows: &[ScoredResult]) -> Vec<ScoredResult> {
        let inner = self.inner.read();
        let graph = inner.scoring_graph();
        let scored = graph.with_prepared_query(query, |prepared| {
            graph.with_vectors_read(|vectors| {
                rows.iter()
                    .filter_map(|row| {
                        let stored = vectors.get(self.mappings.get_idx(row.id)?)?;
                        let distance = graph.compute_distance(prepared, stored);
                        Some(ScoredResult::new(row.id, graph.transform_score(distance)))
                    })
                    .collect::<Vec<_>>()
            })
        });
        drop(inner);
        scored
    }
}

#[cfg(feature = "persistence")]
impl HnswIndex {
    /// Whether a native prefix can be ranked by a device reduction instead
    /// of the original row's host SIMD calculation. Planning does not need
    /// to allocate GPU resources or assume that a dispatch will succeed.
    #[cfg(feature = "gpu")]
    pub(crate) fn device_scoring_eligible(
        &self,
        quality: SearchQuality,
        rerank: Option<bool>,
    ) -> bool {
        use crate::DistanceMetric;
        if matches!(
            self.metric,
            DistanceMetric::Hamming | DistanceMetric::Jaccard
        ) {
            return false;
        }
        match self.full_depth_row_scores(quality, rerank) {
            IndexRowScores::Rerank { device } => device,
            IndexRowScores::Arena | IndexRowScores::Bitmap => false,
            IndexRowScores::Graph => self.inner.read().gpu_traversal_eligible(self.dimension),
        }
    }

    /// Only a supported metric on the eligible full-precision graph can
    /// expose device distances in the final, non-reranked hits.
    #[cfg(feature = "gpu")]
    pub(crate) fn graph_scores_may_use_device(&self) -> bool {
        matches!(
            self.metric,
            crate::DistanceMetric::Cosine
                | crate::DistanceMetric::Euclidean
                | crate::DistanceMetric::DotProduct
        ) && self.inner.read().gpu_traversal_eligible(self.dimension)
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn has_graph_score_device(&self) -> bool {
        self.graph_scores_may_use_device() && crate::gpu::GpuTraversalContext::global().is_some()
    }

    pub(crate) fn searches_arena_exhaustively(
        &self,
        quality: SearchQuality,
        rerank: Option<bool>,
    ) -> bool {
        self.full_depth_row_scores(quality, rerank) == IndexRowScores::Arena
    }

    /// The scorer of a search that reads every row: the one
    /// [`Self::row_scores`] gives the same search at any other depth.
    pub(crate) fn full_depth_row_scores(
        &self,
        quality: SearchQuality,
        rerank: Option<bool>,
    ) -> IndexRowScores {
        self.row_scores(NativeSearch::of(rerank), quality, self.len())
    }

    /// Scores only the mapped ids in `candidates`, preserving their order.
    /// A missing mapping keeps the caller's current-storage score.
    pub(crate) fn score_admitted_rows(
        &self,
        query: &[f32],
        candidates: &mut [ScoredResult],
        source: IndexRowScores,
    ) {
        if let IndexRowScores::Rerank { device } = source {
            let rescored = self.rerank_candidates(query, candidates, device);
            apply_reranked_scores(candidates, &rescored);
            return;
        }
        let inner = self.inner.read();
        let graph = inner.scoring_graph();
        let mut score_rows = |q: &[f32]| {
            graph.with_vectors_read(|vectors| {
                for row in candidates.iter_mut() {
                    let Some(v) = self.mappings.get_idx(row.id).and_then(|i| vectors.get(i)) else {
                        continue;
                    };
                    row.score = if source == IndexRowScores::Graph {
                        graph.transform_score(graph.compute_distance(q, v))
                    } else {
                        self.compute_distance(q, v)
                    };
                }
            });
        };
        if source == IndexRowScores::Graph {
            graph.with_prepared_query(query, score_rows);
        } else {
            score_rows(query);
        }
        drop(inner);
    }
}

#[cfg(feature = "persistence")]
/// Both rerankers return the mapped rows in input order. An unmapped row
/// retains the caller's current-storage score.
fn apply_reranked_scores(candidates: &mut [ScoredResult], rescored: &[ScoredResult]) {
    let mut next = rescored.iter().peekable();
    for row in candidates {
        if let Some(hit) = next.next_if(|hit| hit.id == row.id) {
            row.score = hit.score;
        }
    }
}

#[cfg(test)]
#[path = "row_scores_tests.rs"]
mod tests;

#[cfg(all(test, feature = "persistence"))]
#[path = "forced_rerank_tests.rs"]
mod forced_rerank_tests;
