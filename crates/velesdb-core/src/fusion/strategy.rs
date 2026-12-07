//! Fusion strategies for combining multi-query search results.

#![allow(clippy::unnecessary_wraps)]

use std::collections::HashMap;

/// Error type for fusion operations.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum FusionError {
    /// Weights do not sum to 1.0 (within tolerance).
    InvalidWeightSum {
        /// The actual sum of weights.
        sum: f32,
    },
    /// Negative weight provided.
    NegativeWeight {
        /// The negative weight value.
        weight: f32,
    },
    /// Non-finite weight or smoothing constant provided (NaN or +/-infinity).
    ///
    /// Ordering comparisons against NaN are all false, so a NaN slips through
    /// every `< 0.0` / `<= 0.0` guard and then poisons the fused score of
    /// every document the branch touches. Rejecting it here keeps the range
    /// checks meaningful.
    NonFiniteWeight {
        /// The non-finite value.
        weight: f32,
    },
    /// Weight slice length does not match the number of result branches.
    WeightCountMismatch {
        /// Number of weights provided.
        weights: usize,
        /// Number of branches passed to fuse.
        branches: usize,
    },
    /// Direction slice length does not match the number of result branches.
    DirectionCountMismatch {
        /// Number of directions provided.
        directions: usize,
        /// Number of branches passed to fuse.
        branches: usize,
    },
    /// A strategy name [`FusionStrategy::from_name`] does not know.
    UnknownStrategy {
        /// The name as the caller gave it.
        name: String,
    },
    /// A strategy name that requires weights was given none.
    ///
    /// `weighted_rrf` is the only named strategy whose weights have no
    /// default: it needs exactly one per branch, and the branch count is not
    /// known until fuse time. Last variant: keeps every earlier
    /// discriminant stable for `as`-cast consumers.
    MissingWeights {
        /// The name as the caller gave it.
        name: String,
    },
}

impl std::fmt::Display for FusionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidWeightSum { sum } => {
                write!(f, "Weights must sum to 1.0, got {sum:.4}")
            }
            Self::NegativeWeight { weight } => {
                write!(f, "Weights must be non-negative, got {weight:.4}")
            }
            Self::NonFiniteWeight { weight } => {
                write!(f, "Weights must be finite, got {weight}")
            }
            Self::WeightCountMismatch { weights, branches } => write!(
                f,
                "WeightedRRF requires one weight per branch: {weights} weights for {branches} branches",
            ),
            Self::DirectionCountMismatch {
                directions,
                branches,
            } => write!(
                f,
                "fuse_with_directions requires one direction per branch: {directions} directions for {branches} branches",
            ),
            Self::MissingWeights { name } => write!(
                f,
                "'{name}' requires one weight per branch and none were provided",
            ),
            Self::UnknownStrategy { name } => write!(
                f,
                "Unknown fusion strategy '{name}'. Valid values: {}",
                super::name::FUSION_STRATEGY_NAMES,
            ),
        }
    }
}

impl std::error::Error for FusionError {}

/// Polarity of a branch's raw scores.
///
/// Score-level fusion (average, maximum, weighted, relative-score) is only
/// meaningful when every branch agrees on which end of the scale is "better".
/// Distance metrics (Euclidean, Hamming) produce lower-is-better streams, so
/// they must be declared as such — fusing them as if higher were better
/// silently inverts the ranking (#2102).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoreDirection {
    /// Similarity-like scores: higher is better (`Cosine`, `DotProduct`,
    /// `Jaccard`, BM25/text relevance).
    HigherIsBetter,
    /// Distance-like scores: lower is better (`Euclidean`, `Hamming`).
    LowerIsBetter,
}

/// Canonical default weight for the average-score component of
/// [`FusionStrategy::Weighted`] when a caller does not supply explicit
/// weights.
///
/// This is the single source of truth for the "weighted" default: every
/// surface that offers a default `weighted` fusion (WASM's `fuse_results`,
/// the `velesdb_common` Python fusion builder, etc.) must derive its default
/// from this constant rather than hardcoding its own value, so the three
/// components never drift out of sync again.
pub const DEFAULT_WEIGHTED_AVG_WEIGHT: f32 = 0.6;

/// Canonical default weight for the maximum-score component of
/// [`FusionStrategy::Weighted`]. See [`DEFAULT_WEIGHTED_AVG_WEIGHT`].
pub const DEFAULT_WEIGHTED_MAX_WEIGHT: f32 = 0.3;

/// Canonical default weight for the hit-ratio component of
/// [`FusionStrategy::Weighted`]. See [`DEFAULT_WEIGHTED_AVG_WEIGHT`].
pub const DEFAULT_WEIGHTED_HIT_WEIGHT: f32 = 0.1;

/// Canonical default ranking constant of [`FusionStrategy::RRF`]:
/// [`FusionStrategy::rrf_default`], [`FusionStrategy::default`], and `rrf`
/// named without a `k` ([`FusionStrategy::from_name`]).
pub const DEFAULT_RRF_K: u32 = 60;

/// Canonical default dense-branch weight of [`FusionStrategy::RelativeScore`]
/// when a caller names `relative_score` without weights
/// ([`FusionStrategy::from_name`]).
pub const DEFAULT_RELATIVE_SCORE_DENSE_WEIGHT: f32 = 0.5;

/// Canonical default sparse-branch weight of [`FusionStrategy::RelativeScore`].
/// See [`DEFAULT_RELATIVE_SCORE_DENSE_WEIGHT`].
pub const DEFAULT_RELATIVE_SCORE_SPARSE_WEIGHT: f32 = 0.5;

/// Strategy for fusing results from multiple vector searches.
///
/// Each strategy combines results differently, optimizing for various use cases:
/// - `Average`: Good for general-purpose fusion
/// - `Maximum`: Emphasizes documents that score very high in any query
/// - `RRF`: Position-based fusion, robust to score scale differences
/// - `Weighted`: Custom combination with explicit control over factors
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum FusionStrategy {
    /// Average score across all queries where the document appears.
    ///
    /// Score = mean(scores for this document across queries)
    Average,

    /// Maximum score across all queries.
    ///
    /// Score = max(scores for this document across queries)
    Maximum,

    /// Reciprocal Rank Fusion.
    ///
    /// Score = Σ 1/(k + `rank_i`) for each query where document appears.
    /// Standard k=60 provides good balance between emphasizing top ranks
    /// while still considering lower-ranked results.
    RRF {
        /// Ranking constant (default: 60).
        k: u32,
    },

    /// Weighted combination of average, maximum, and hit ratio.
    ///
    /// Score = `avg_weight` × `avg_score` + `max_weight` × `max_score` + `hit_weight` × `hit_ratio`
    /// where `hit_ratio` = (number of queries containing doc) / (total queries)
    Weighted {
        /// Weight for average score component.
        avg_weight: f32,
        /// Weight for maximum score component.
        max_weight: f32,
        /// Weight for hit ratio component.
        hit_weight: f32,
    },

    /// Relative Score Fusion.
    ///
    /// Each branch is min-max normalized independently, then combined via
    /// weighted sum; a doc absent from a branch gets 0 from it. Two branches
    /// (dense + sparse) take `dense_weight` and `sparse_weight`:
    /// `final = dense_weight * norm_dense + sparse_weight * norm_sparse`.
    /// More branches (one per query vector of a multi-query search) weigh
    /// equally, `1/N` each, which equal weights mean; unequal weights name
    /// two branches and are refused there.
    RelativeScore {
        /// Weight for the dense (vector) branch.
        dense_weight: f32,
        /// Weight for the sparse branch.
        sparse_weight: f32,
    },

    /// Weighted Reciprocal Rank Fusion with 0-based ranks.
    ///
    /// Score for document `d` = Σᵢ `weights[i] / (rank_i(d) + k)` where
    /// `rank_i` is the 0-based position of `d` in branch `i`, and `k` is a
    /// smoothing constant (default 60.0).  Documents absent from a branch
    /// contribute nothing from that branch.
    ///
    /// Unlike [`FusionStrategy::RRF`] (which is unweighted and uses 1-based
    /// ranks), this variant gives explicit per-branch control and is the
    /// correct strategy for hybrid dense + text search where branches carry
    /// different retrieval precision characteristics.
    WeightedRRF {
        /// Per-branch non-negative weights; must equal the number of branches
        /// passed to [`FusionStrategy::fuse`].
        weights: Vec<f32>,
        /// Smoothing constant (default 60.0). Higher values dampen the
        /// advantage of the top rank.
        k: f32,
    },

    /// Relative Score Fusion with one weight per branch.
    ///
    /// Each branch is min-max normalized independently, then weighed by its
    /// own weight: `final = Σᵢ weights[i] * norm_i`. A doc absent from a
    /// branch gets 0 from it. What `relative_score` / `rsf` builds from
    /// per-branch weights, e.g. one per query vector of a multi-query search.
    WeightedRelativeScore {
        /// Per-branch non-negative weights summing to 1.0; one per branch
        /// passed to [`FusionStrategy::fuse`].
        weights: Vec<f32>,
    },
}

impl FusionStrategy {
    /// Creates an RRF strategy with the standard k=60 parameter
    /// ([`DEFAULT_RRF_K`]).
    #[must_use]
    pub fn rrf_default() -> Self {
        Self::RRF { k: DEFAULT_RRF_K }
    }

    /// Creates a `WeightedRRF` strategy with validation.
    ///
    /// # Errors
    ///
    /// Returns an error if any weight or `k` is non-finite, if any weight is
    /// negative, or if `k` ≤ 0.
    pub fn weighted_rrf(weights: Vec<f32>, k: f32) -> Result<Self, FusionError> {
        validate_non_negative(&weights)?;
        validate_smoothing_constant(k)?;
        Ok(Self::WeightedRRF { weights, k })
    }

    /// Creates a `WeightedRelativeScore` strategy with validation.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no weight, if any weight is negative or
    /// non-finite, or if the weights do not sum to 1.0 (within 0.001).
    pub fn weighted_relative_score(weights: Vec<f32>) -> Result<Self, FusionError> {
        validate_relative_score_weights(&weights)?;
        Ok(Self::WeightedRelativeScore { weights })
    }

    /// Creates a `RelativeScore` strategy with validation.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - Weights do not sum to 1.0 (within 0.001 tolerance)
    /// - Any weight is negative
    /// - Any weight is non-finite (NaN or +/-infinity)
    pub fn relative_score(dense_weight: f32, sparse_weight: f32) -> Result<Self, FusionError> {
        validate_non_negative(&[dense_weight, sparse_weight])?;
        validate_weight_sum(dense_weight + sparse_weight)?;
        Ok(Self::RelativeScore {
            dense_weight,
            sparse_weight,
        })
    }

    /// Creates a Weighted strategy with validation.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - Weights do not sum to 1.0 (within 0.001 tolerance)
    /// - Any weight is negative
    /// - Any weight is non-finite (NaN or +/-infinity)
    pub fn weighted(
        avg_weight: f32,
        max_weight: f32,
        hit_weight: f32,
    ) -> Result<Self, FusionError> {
        validate_non_negative(&[avg_weight, max_weight, hit_weight])?;
        validate_weight_sum(avg_weight + max_weight + hit_weight)?;

        Ok(Self::Weighted {
            avg_weight,
            max_weight,
            hit_weight,
        })
    }

    /// Creates a Weighted strategy using the canonical default weights
    /// ([`DEFAULT_WEIGHTED_AVG_WEIGHT`], [`DEFAULT_WEIGHTED_MAX_WEIGHT`],
    /// [`DEFAULT_WEIGHTED_HIT_WEIGHT`]).
    ///
    /// Infallible: the default weights are constructed to always sum to 1.0.
    #[must_use]
    pub fn weighted_default() -> Self {
        Self::Weighted {
            avg_weight: DEFAULT_WEIGHTED_AVG_WEIGHT,
            max_weight: DEFAULT_WEIGHTED_MAX_WEIGHT,
            hit_weight: DEFAULT_WEIGHTED_HIT_WEIGHT,
        }
    }

    /// Fuses branches whose raw scores may not all be higher-is-better.
    ///
    /// `directions[i]` declares the polarity of `results[i]`. Lower-is-better
    /// branches are negated on the way in — an order-preserving map into
    /// higher-is-better space — so every strategy combines and ranks them
    /// correctly. When **all** branches are lower-is-better and the strategy
    /// preserves the input score space (`Average`, `Maximum`, `Weighted`),
    /// the fused scores are negated back so the output is lower-is-better
    /// again (best first, ascending): in the metric's own units for
    /// `Average` and `Maximum`; for `Weighted`, its `hit_weight` bonus is
    /// subtracted, so a very close match can score below `0`. Rank-based strategies (`RRF`,
    /// `WeightedRRF`) only consume the best-first order, and `RelativeScore`
    /// outputs normalized `[0, 1]` similarities; neither is negated back.
    ///
    /// # Arguments
    ///
    /// * `results` - One branch per entry, each `(document_id, raw_score)`
    ///   sorted best-first.
    /// * `directions` - The polarity of each branch, same length as `results`.
    ///
    /// # Returns
    ///
    /// A single best-first `(document_id, fused_score)` list.
    ///
    /// # Errors
    ///
    /// Returns [`FusionError::DirectionCountMismatch`] if `directions.len()`
    /// differs from `results.len()`, plus any error [`Self::fuse`] returns.
    pub fn fuse_with_directions(
        &self,
        mut results: Vec<Vec<(u64, f32)>>,
        directions: &[ScoreDirection],
    ) -> Result<Vec<(u64, f32)>, FusionError> {
        if directions.len() != results.len() {
            return Err(FusionError::DirectionCountMismatch {
                directions: directions.len(),
                branches: results.len(),
            });
        }
        if self.is_rank_based() {
            // Rank-based strategies consume the best-first order only; the
            // raw score values (and thus their polarity) never enter the math.
            return self.fuse(results);
        }

        for (branch, direction) in results.iter_mut().zip(directions) {
            if *direction == ScoreDirection::LowerIsBetter {
                for entry in branch.iter_mut() {
                    entry.1 = -entry.1;
                }
            }
        }
        let mut fused = self.fuse(results)?;

        if self.fused_direction(directions) == ScoreDirection::LowerIsBetter {
            // Restore metric units; descending negated order is ascending
            // distance, so the list stays best-first.
            for entry in &mut fused {
                entry.1 = -entry.1;
            }
        }
        Ok(fused)
    }

    /// The polarity of the scores [`Self::fuse_with_directions`] returns for
    /// branches of the given `directions`.
    ///
    /// `LowerIsBetter` only when **every** branch is lower-is-better and the
    /// strategy keeps the input score space (`Average`, `Maximum`,
    /// `Weighted`): the fused scores are then still in the metric's own
    /// units, a distance. Rank-based strategies (`RRF`, `WeightedRRF`),
    /// `RelativeScore` (normalized `[0, 1]`) and any mixed or empty set of
    /// branches produce higher-is-better scores.
    ///
    /// A caller that maps fused scores to a similarity, such as the Python
    /// integrations, reads the direction here instead of keeping its own
    /// list of score-space strategies.
    #[must_use]
    pub fn fused_direction(&self, directions: &[ScoreDirection]) -> ScoreDirection {
        let all_lower = !directions.is_empty()
            && directions
                .iter()
                .all(|d| *d == ScoreDirection::LowerIsBetter);
        if all_lower && self.preserves_score_space() {
            ScoreDirection::LowerIsBetter
        } else {
            ScoreDirection::HigherIsBetter
        }
    }

    /// True for strategies that rank purely by input order, ignoring raw scores.
    fn is_rank_based(&self) -> bool {
        matches!(self, Self::RRF { .. } | Self::WeightedRRF { .. })
    }

    /// True for strategies whose output stays in the input score space.
    fn preserves_score_space(&self) -> bool {
        matches!(self, Self::Average | Self::Maximum | Self::Weighted { .. })
    }

    /// Fuses results from multiple queries into a single ranked list.
    ///
    /// # Arguments
    ///
    /// * `results` - Vec of search results, one per query. Each inner Vec
    ///   contains `(document_id, score)` tuples, assumed sorted by score descending.
    ///   Raw scores are combined as **higher-is-better**; for distance-metric
    ///   branches use [`Self::fuse_with_directions`] instead.
    ///
    /// # Returns
    ///
    /// A single Vec of `(document_id, fused_score)` sorted by score descending.
    ///
    /// # Errors
    ///
    /// Currently infallible, but returns Result for future extensibility.
    pub fn fuse(&self, results: Vec<Vec<(u64, f32)>>) -> Result<Vec<(u64, f32)>, FusionError> {
        if results.is_empty() {
            return Ok(Vec::new());
        }
        // Checked before the empty-result shortcut below, so a request this
        // strategy refuses fails whether or not any branch found a point.
        self.validate_branch_count(results.len())?;

        // Filter out empty query results for counting
        let non_empty_count = results.iter().filter(|r| !r.is_empty()).count();
        if non_empty_count == 0 {
            return Ok(Vec::new());
        }

        let total_queries = results.len();

        match self {
            Self::Average => Self::fuse_average(results),
            Self::Maximum => Self::fuse_maximum(results),
            Self::RRF { k } => Self::fuse_rrf(results, *k),
            Self::Weighted {
                avg_weight,
                max_weight,
                hit_weight,
            } => Self::fuse_weighted(
                results,
                *avg_weight,
                *max_weight,
                *hit_weight,
                total_queries,
            ),
            Self::RelativeScore {
                dense_weight,
                sparse_weight,
            } => Self::fuse_relative_score(&results, *dense_weight, *sparse_weight),
            Self::WeightedRRF { weights, k } => Self::fuse_weighted_rrf(results, weights, *k),
            Self::WeightedRelativeScore { weights } => Ok(fuse_normalized(&results, weights)),
        }
    }

    /// Whether this strategy's weights fit `branches` branches: one per
    /// branch for the per-branch strategies, equal dense and sparse weights
    /// beyond two for `RelativeScore`.
    ///
    /// # Errors
    ///
    /// The validation error of the strategy's weights, or
    /// [`FusionError::WeightCountMismatch`].
    fn validate_branch_count(&self, branches: usize) -> Result<(), FusionError> {
        let per_branch = match self {
            Self::RelativeScore {
                dense_weight,
                sparse_weight,
            } => {
                validate_non_negative(&[*dense_weight, *sparse_weight])?;
                validate_weight_sum(dense_weight + sparse_weight)?;
                return rsf_branch_weights(branches, *dense_weight, *sparse_weight).map(drop);
            }
            Self::WeightedRelativeScore { weights } => {
                validate_relative_score_weights(weights)?;
                weights.len()
            }
            Self::WeightedRRF { weights, .. } => weights.len(),
            _ => return Ok(()),
        };
        if per_branch == branches {
            Ok(())
        } else {
            Err(FusionError::WeightCountMismatch {
                weights: per_branch,
                branches,
            })
        }
    }

    /// Collects per-document best scores across queries (deduplicates within each query).
    ///
    /// Returns a map from document ID to the list of its best scores (one per query
    /// where it appeared).
    fn collect_doc_scores(results: Vec<Vec<(u64, f32)>>) -> HashMap<u64, Vec<f32>> {
        let mut doc_scores: HashMap<u64, Vec<f32>> = HashMap::new();

        for query_results in results {
            let mut query_best: HashMap<u64, f32> = HashMap::new();
            for (id, score) in query_results {
                query_best
                    .entry(id)
                    .and_modify(|s| *s = s.max(score))
                    .or_insert(score);
            }

            for (id, score) in query_best {
                doc_scores.entry(id).or_default().push(score);
            }
        }

        doc_scores
    }

    /// Average fusion: mean of scores for each document.
    #[allow(clippy::cast_precision_loss)]
    // Reason: scores.len() is the number of queries a document appeared in;
    // this is a small count that fits exactly in f32.
    fn fuse_average(results: Vec<Vec<(u64, f32)>>) -> Result<Vec<(u64, f32)>, FusionError> {
        let mut fused: Vec<(u64, f32)> = Self::collect_doc_scores(results)
            .into_iter()
            .map(|(id, scores)| {
                let avg = scores.iter().sum::<f32>() / scores.len() as f32;
                (id, avg)
            })
            .collect();

        sort_fused_results(&mut fused);
        Ok(fused)
    }

    /// Maximum fusion: best score for each document.
    fn fuse_maximum(results: Vec<Vec<(u64, f32)>>) -> Result<Vec<(u64, f32)>, FusionError> {
        let mut doc_max: HashMap<u64, f32> = HashMap::new();

        for query_results in results {
            for (id, score) in query_results {
                doc_max
                    .entry(id)
                    .and_modify(|s| *s = s.max(score))
                    .or_insert(score);
            }
        }

        let mut fused: Vec<(u64, f32)> = doc_max.into_iter().collect();
        sort_fused_results(&mut fused);
        Ok(fused)
    }

    /// RRF fusion: reciprocal rank fusion.
    #[allow(clippy::cast_precision_loss)]
    // Reason: k (u32, typically 60) and rank+1 (small loop index) both fit
    // exactly in f32 (exact up to 2^24).
    fn fuse_rrf(results: Vec<Vec<(u64, f32)>>, k: u32) -> Result<Vec<(u64, f32)>, FusionError> {
        let mut doc_rrf: HashMap<u64, f32> = HashMap::new();
        // Reason: k is the RRF constant (default 60, max u32); u32 → f32 is
        // exact for values <= 16_777_216, so no precision loss in practice.
        let k_f32 = k as f32;

        for query_results in results {
            // Deduplicate and get rank order
            let mut seen: HashMap<u64, usize> = HashMap::new();
            for (rank, (id, _score)) in query_results.into_iter().enumerate() {
                // Only count first occurrence (best rank) for each doc in this query
                seen.entry(id).or_insert(rank);
            }

            for (id, rank) in seen {
                let rrf_score = 1.0 / (k_f32 + (rank + 1) as f32);
                *doc_rrf.entry(id).or_insert(0.0) += rrf_score;
            }
        }

        let mut fused: Vec<(u64, f32)> = doc_rrf.into_iter().collect();
        sort_fused_results(&mut fused);
        Ok(fused)
    }

    /// Weighted fusion: combination of avg, max, and hit ratio.
    ///
    /// # Errors
    ///
    /// Returns an error if the weights are negative or do not sum to 1.0
    /// (within 0.001 tolerance). Validation runs here as well as in the
    /// `weighted()` constructor so that direct enum-literal construction
    /// (e.g. from server/CLI request fields) cannot bypass it.
    #[allow(clippy::cast_precision_loss)]
    // Reason: total_queries and scores.len() are small counts (number of
    // queries/hits per document); both fit exactly in f32.
    fn fuse_weighted(
        results: Vec<Vec<(u64, f32)>>,
        avg_weight: f32,
        max_weight: f32,
        hit_weight: f32,
        total_queries: usize,
    ) -> Result<Vec<(u64, f32)>, FusionError> {
        validate_non_negative(&[avg_weight, max_weight, hit_weight])?;
        validate_weight_sum(avg_weight + max_weight + hit_weight)?;

        let total_q = total_queries as f32;

        let mut fused: Vec<(u64, f32)> = Self::collect_doc_scores(results)
            .into_iter()
            .map(|(id, scores)| {
                let avg = scores.iter().sum::<f32>() / scores.len() as f32;
                let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let hit_ratio = scores.len() as f32 / total_q;

                let combined = avg_weight * avg + max_weight * max + hit_weight * hit_ratio;
                (id, combined)
            })
            .collect();

        sort_fused_results(&mut fused);
        Ok(fused)
    }

    /// Relative Score Fusion: per-branch min-max normalization + weighted sum,
    /// a document absent from a branch getting `0` from it. Every branch is
    /// fused ([`rsf_branch_weights`]).
    ///
    /// # Errors
    ///
    /// Returns an error if the weights are negative or do not sum to 1.0
    /// (within 0.001 tolerance), or if they differ while more than two
    /// branches are fused. Validation runs here as well as in the
    /// `relative_score()` constructor so that direct enum-literal construction
    /// (e.g. from server/CLI request fields) cannot bypass it.
    fn fuse_relative_score(
        results: &[Vec<(u64, f32)>],
        dense_weight: f32,
        sparse_weight: f32,
    ) -> Result<Vec<(u64, f32)>, FusionError> {
        validate_non_negative(&[dense_weight, sparse_weight])?;
        validate_weight_sum(dense_weight + sparse_weight)?;
        let weights = rsf_branch_weights(results.len(), dense_weight, sparse_weight)?;
        Ok(fuse_normalized(results, &weights))
    }

    /// Weighted 0-based RRF: Σᵢ `weight_i / (rank_i + k)`.
    ///
    /// Rank is 0-based (top result has rank 0). Duplicate document IDs within a
    /// branch are deduplicated — only the best (lowest) rank is used.
    ///
    /// # Errors
    ///
    /// Returns [`FusionError::WeightCountMismatch`] if `weights.len()` ≠
    /// `branches.len()`, or [`FusionError::NegativeWeight`] if any weight is
    /// negative or `k` ≤ 0. Validation runs here as well as in the
    /// `weighted_rrf()` constructor so that direct enum-literal construction
    /// cannot bypass it (same rationale as `fuse_weighted`) — `k = 0` with a
    /// rank-0 hit would otherwise produce an infinite score.
    #[allow(clippy::cast_precision_loss)]
    // Reason: rank and k are small positive values; f32 is sufficient.
    fn fuse_weighted_rrf(
        branches: Vec<Vec<(u64, f32)>>,
        weights: &[f32],
        k: f32,
    ) -> Result<Vec<(u64, f32)>, FusionError> {
        validate_non_negative(weights)?;
        validate_smoothing_constant(k)?;
        if weights.len() != branches.len() {
            return Err(FusionError::WeightCountMismatch {
                weights: weights.len(),
                branches: branches.len(),
            });
        }

        let mut doc_scores: HashMap<u64, f32> = HashMap::new();

        for (branch, &weight) in branches.into_iter().zip(weights.iter()) {
            // Deduplicate within branch: keep only the best (first) rank.
            let mut best_rank: HashMap<u64, usize> = HashMap::new();
            for (rank, (id, _)) in branch.into_iter().enumerate() {
                best_rank.entry(id).or_insert(rank);
            }
            for (id, rank) in best_rank {
                let contribution = weight / (rank as f32 + k);
                *doc_scores.entry(id).or_insert(0.0) += contribution;
            }
        }

        let mut fused: Vec<(u64, f32)> = doc_scores.into_iter().collect();
        sort_fused_results(&mut fused);
        Ok(fused)
    }
}

impl Default for FusionStrategy {
    fn default() -> Self {
        Self::rrf_default()
    }
}

// ---------------------------------------------------------------------------
// Shared validation helpers (extracted from `relative_score` / `weighted`)
// ---------------------------------------------------------------------------

/// Validates that no weight in the slice is negative.
fn validate_non_negative(weights: &[f32]) -> Result<(), FusionError> {
    for &w in weights {
        // Finiteness first: `w < 0.0` is false for NaN, so a NaN would pass
        // the range check and reach the kernel, where it turns the fused
        // score of every document in its branch into NaN.
        if !w.is_finite() {
            return Err(FusionError::NonFiniteWeight { weight: w });
        }
        if w < 0.0 {
            return Err(FusionError::NegativeWeight { weight: w });
        }
    }
    Ok(())
}

/// Validates a rank-smoothing constant: finite and strictly positive.
///
/// `k` sits in the denominator of every reciprocal-rank contribution, so a
/// NaN propagates the same way a NaN weight does, and a zero divides the
/// top-ranked document's contribution by zero.
fn validate_smoothing_constant(k: f32) -> Result<(), FusionError> {
    if !k.is_finite() {
        return Err(FusionError::NonFiniteWeight { weight: k });
    }
    if k <= 0.0 {
        return Err(FusionError::NegativeWeight { weight: k });
    }
    Ok(())
}

/// How far two weights, or a weight sum and 1.0, may differ and still count
/// as equal.
const WEIGHT_SUM_TOLERANCE: f32 = 0.001;

/// Validates that a weight sum is 1.0 (within 0.001 tolerance).
fn validate_weight_sum(sum: f32) -> Result<(), FusionError> {
    if (sum - 1.0).abs() > WEIGHT_SUM_TOLERANCE {
        return Err(FusionError::InvalidWeightSum { sum });
    }
    Ok(())
}

/// Orders fused `(id, score)` pairs: score descending, then id ascending.
///
/// The id is what makes the order a total one. A fused set is gathered in a
/// hash map, whose iteration order changes from one map to the next, so
/// sorting by score alone returned equal scores in a different order from
/// one identical call to the next (#2297). Every fusion path follows this
/// rule, core's strategies, its hybrid search and `velesdb-wasm`'s
/// relative-score fusion alike, so every surface returns ties in the same
/// order.
///
/// Scores compare with [`f32::total_cmp`], as core's strategies always did,
/// except that `-0.0` and `0.0` tie, so the id decides. A positive NaN
/// sorts first and a negative NaN last. That differs from
/// [`crate::distance::rank_scores`], which ranks a NaN worst; a fused NaN
/// comes only from a NaN input score.
pub fn sort_fused_results(fused: &mut [(u64, f32)]) {
    fused.sort_unstable_by(|a, b| fused_score_cmp(b.1, a.1).then(a.0.cmp(&b.0)));
}

/// The order of two fused scores: [`f32::total_cmp`] with `-0.0` read as
/// `0.0`. The two are one score, so they must tie and leave the order to the
/// id; `total_cmp` alone ranks `0.0` above `-0.0`, which a mixed-direction
/// fusion produces side by side (a zero distance negated next to a zero
/// similarity). The order [`sort_fused_results`] sorts by.
pub(crate) fn fused_score_cmp(a: f32, b: f32) -> std::cmp::Ordering {
    // `==` folds `-0.0` into `0.0` and leaves every other value bit-exact.
    // Arithmetic would not: `x + 0.0` quiets a signalling NaN and gives a NaN
    // result an unspecified sign, which moves it in `total_cmp`'s order.
    let unsigned_zero = |x: f32| if x == 0.0 { 0.0 } else { x };
    unsigned_zero(a).total_cmp(&unsigned_zero(b))
}

/// Relative Score Fusion of `results` by `weights`, one per branch (extra
/// branches or weights unused): each branch min-max normalized, a document
/// absent from a branch getting `0` from it.
fn fuse_normalized(results: &[Vec<(u64, f32)>], weights: &[f32]) -> Vec<(u64, f32)> {
    let mut fused: HashMap<u64, f32> = HashMap::new();
    for (branch, weight) in results.iter().zip(weights) {
        for (id, normalized) in min_max_normalize(branch) {
            *fused.entry(id).or_insert(0.0) += weight * normalized;
        }
    }
    let mut fused: Vec<(u64, f32)> = fused.into_iter().collect();
    sort_fused_results(&mut fused);
    fused
}

/// Per-branch RSF weights: at least one, each finite and non-negative,
/// summing to 1.0.
fn validate_relative_score_weights(weights: &[f32]) -> Result<(), FusionError> {
    if weights.is_empty() {
        return Err(FusionError::InvalidWeightSum { sum: 0.0 });
    }
    validate_non_negative(weights)?;
    validate_weight_sum(weights.iter().sum())
}

/// The weight of each of `branches` RSF branches: `dense_weight` and
/// `sparse_weight` for one or two (dense, then sparse), `1/N` each beyond.
///
/// # Errors
///
/// [`FusionError::WeightCountMismatch`] when more than two branches meet
/// unequal weights: they name two branches, and N branches weigh equally.
#[allow(clippy::cast_precision_loss)] // Reason: a branch count is small.
fn rsf_branch_weights(
    branches: usize,
    dense_weight: f32,
    sparse_weight: f32,
) -> Result<Vec<f32>, FusionError> {
    if branches <= 2 {
        return Ok(vec![dense_weight, sparse_weight]);
    }
    if (dense_weight - sparse_weight).abs() > WEIGHT_SUM_TOLERANCE {
        return Err(FusionError::WeightCountMismatch {
            weights: 2,
            branches,
        });
    }
    Ok(vec![1.0 / branches as f32; branches])
}

/// Min-max normalize a branch of `(id, score)` pairs to the `[0, 1]` range.
///
/// An id repeated within the branch keeps its best (highest) score, the same
/// rule every other fusion strategy applies to a repeated id; the range is
/// taken over those best scores, so a superseded duplicate moves no other
/// document's normalized score.
///
/// If the score range is smaller than `f32::EPSILON` (all scores effectively
/// equal), every item receives `0.5` rather than dividing by (near) zero.
///
/// The arithmetic runs in `f64`: the difference of two finite `f32` scores
/// can exceed `f32::MAX` (`f32::MAX - -f32::MAX`), and in `f32` that range
/// overflows to infinity, turning the top score's `inf / inf` into NaN and
/// ranking the best document last. In `f64` it is always finite.
///
/// This is the single canonical implementation of min-max normalization for
/// `VelesDB` fusion. It is `pub` specifically so other engines that need the
/// same per-branch normalization semantics can call it directly instead of
/// maintaining a second copy of this math that could silently drift (see
/// issue #1545).
#[must_use]
// Reason: the `f64` quotient lies in `[0, 1]`, so narrowing it to `f32` only rounds.
#[allow(clippy::cast_possible_truncation)]
pub fn min_max_normalize(branch: &[(u64, f32)]) -> HashMap<u64, f32> {
    let mut out: HashMap<u64, f32> = HashMap::with_capacity(branch.len());
    for &(id, s) in branch {
        out.entry(id)
            .and_modify(|best| *best = best.max(s))
            .or_insert(s);
    }
    // Single pass to find both min and max.
    let (min, max) = out
        .values()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &s| {
            (lo.min(s), hi.max(s))
        });
    let (min, max) = (f64::from(min), f64::from(max));
    let range = max - min;
    for s in out.values_mut() {
        *s = if range < f64::from(f32::EPSILON) {
            0.5
        } else {
            ((f64::from(*s) - min) / range) as f32
        };
    }
    out
}
