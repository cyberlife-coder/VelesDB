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

What core does not expose is the score of one stored vector against another,
which MMR needs for the redundancy between two candidates.
:func:`pair_score` computes it with the formula core ranks with, metric by
metric, and the tests pin each formula against the score a real collection
returns for the same pair, so MMR's relevance and redundancy are one
similarity on one scale.
"""

from __future__ import annotations

import math
from typing import Any, Callable, Dict, Sequence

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


def _cosine(a: Sequence[float], b: Sequence[float]) -> float:
    norms = math.sqrt(sum(x * x for x in a)) * math.sqrt(sum(y * y for y in b))
    return _dot(a, b) / norms if norms else 0.0


def _dot(a: Sequence[float], b: Sequence[float]) -> float:
    return sum(x * y for x, y in zip(a, b))


def _euclidean(a: Sequence[float], b: Sequence[float]) -> float:
    return math.sqrt(sum((x - y) ** 2 for x, y in zip(a, b)))


def _hamming(a: Sequence[float], b: Sequence[float]) -> float:
    # Core reads a component as a set bit above 0.5.
    return float(sum((x > 0.5) != (y > 0.5) for x, y in zip(a, b)))


def _jaccard(a: Sequence[float], b: Sequence[float]) -> float:
    """In 0 to 1, as the engine scores a row: negative components can take
    the ratio out of the metric's range."""
    union = sum(max(x, y) for x, y in zip(a, b))
    ratio = sum(min(x, y) for x, y in zip(a, b)) / union if union else 1.0
    return min(1.0, max(0.0, ratio))


_PAIR_SCORES: Dict[str, Callable[[Sequence[float], Sequence[float]], float]] = {
    "cosine": _cosine,
    "dot": _dot,
    "euclidean": _euclidean,
    "hamming": _hamming,
    "jaccard": _jaccard,
}


def pair_score(metric: str, a: Sequence[float], b: Sequence[float]) -> float:
    """The score a ``metric`` search for ``a`` gives the stored vector ``b``.

    The raw score, in the metric's own direction: read it higher-is-closer
    with :func:`score_to_similarity`, or use :func:`pair_similarity`.

    Raises:
        ValueError: for a metric this module has no formula for.
    """
    formula = _PAIR_SCORES.get(metric)
    if formula is None:
        raise ValueError(
            f"No pair score for metric {metric!r}: known metrics are "
            f"{sorted(_PAIR_SCORES)}"
        )
    return formula(a, b)


def pair_similarity(metric: str, a: Sequence[float], b: Sequence[float]) -> float:
    """:func:`pair_score` read higher-is-closer, like a search score."""
    return score_to_similarity(metric, pair_score(metric, a, b))


__all__ = [
    "fused_higher_is_better",
    "metric_higher_is_better",
    "pair_score",
    "pair_similarity",
    "score_to_similarity",
    "to_similarity",
]
