"""Score direction shared across VelesDB Python integrations.

A VelesDB search score is a *similarity* (higher is closer) under some metrics
and a *distance* (lower is closer) under others. Which one is velesdb-core's
``DistanceMetric::higher_is_better``, the order core sorts results by, read
through the compiled binding (``velesdb.metric_higher_is_better``) rather
than restated here: Jaccard, a similarity, was once listed among the
distances by a hand-written table, which inverted every Jaccard ranking.

A fused score has a direction of its own, which depends on the strategy as
well as the metric: core's ``FusionStrategy::fused_direction``, read through
``velesdb.FusionStrategy.fused_higher_is_better``. Rank-based (RRF) and
normalised (relative score) fusions are higher-is-better under every metric;
average, maximum and weighted keep a distance metric's units.

Neither is restated here: this package keeps no table of directions.
"""

from __future__ import annotations

from typing import Any

from velesdb_common._binding import binding_names

(_core_higher_is_better,) = binding_names("metric_higher_is_better")


def metric_higher_is_better(metric: str) -> bool:
    """Whether a higher score is a closer match under ``metric``.

    Raises:
        ValueError: from the binding, for a metric core does not know.
    """
    return _core_higher_is_better(metric)


def fused_higher_is_better(strategy: Any, fusion: str, metric: str) -> bool:
    """Whether a higher fused score is a closer match.

    The direction of the scores ``Collection.multi_query_search`` returns when
    ``strategy`` fuses branches scored by ``metric``.

    Args:
        strategy: The ``velesdb.FusionStrategy`` the search ran with.
        fusion: The name it was built from. Not read: the strategy answers.
        metric: The collection's distance metric.

    Raises:
        ValueError: from the binding, for a metric core does not know.
    """
    return strategy.fused_higher_is_better(metric)


def to_similarity(score: float, higher_is_better: bool) -> float:
    """A VelesDB score of known direction as a higher-is-closer similarity.

    A higher-is-better score passes through unchanged. A lower-is-better one
    is mapped through a strictly decreasing function, so the order of the
    results is kept: a distance ``d >= 0`` becomes ``1 / (1 + d)``, in
    ``(0, 1]``; a negative score, which ``weighted`` fusion over distances
    produces for very close matches (it subtracts a hit bonus), becomes
    ``2 - 1 / (1 - d)``, in ``(1, 2)``, instead of collapsing to ``1.0``.
    """
    if higher_is_better:
        return score
    if score >= 0.0:
        return 1.0 / (1.0 + score)
    return 2.0 - 1.0 / (1.0 - score)


def score_to_similarity(metric: str, score: float) -> float:
    """A raw single-metric VelesDB score as a higher-is-closer similarity.

    For the score of a plain search under ``metric``; a fused score takes its
    direction from :func:`fused_higher_is_better` instead.
    """
    return to_similarity(score, metric_higher_is_better(metric))


__all__ = [
    "fused_higher_is_better",
    "metric_higher_is_better",
    "score_to_similarity",
    "to_similarity",
]
