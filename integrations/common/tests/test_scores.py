import pytest

from velesdb_common import scores
from velesdb_common.scores import (
    fused_higher_is_better,
    metric_higher_is_better,
    score_to_similarity,
    to_similarity,
)


def test_the_direction_is_read_from_core():
    assert metric_higher_is_better("jaccard") is True
    assert metric_higher_is_better("euclidean") is False
    with pytest.raises(ValueError):
        metric_higher_is_better("manhattan")


def test_every_metric_has_cores_direction():
    import velesdb

    for metric in velesdb.DISTANCE_METRICS:
        assert metric_higher_is_better(metric) == velesdb.metric_higher_is_better(metric)


def test_this_module_keeps_no_table_of_directions():
    assert not [name for name in vars(scores) if name.startswith("_FALLBACK")]


@pytest.mark.parametrize("metric", ["cosine", "dot", "jaccard"])
def test_a_similarity_passes_through(metric):
    assert score_to_similarity(metric, 0.9) == 0.9
    assert score_to_similarity(metric, 0.9) > score_to_similarity(metric, 0.5)


@pytest.mark.parametrize("metric", ["euclidean", "hamming"])
def test_a_distance_becomes_a_decreasing_bounded_similarity(metric):
    assert score_to_similarity(metric, 0.0) == 1.0
    assert score_to_similarity(metric, 0.1) > score_to_similarity(metric, 2.0) > 0.0


@pytest.mark.parametrize("score", [0.0, 0.5, 3.0])
def test_a_higher_is_better_score_passes_through(score):
    assert to_similarity(score, higher_is_better=True) == score


def test_a_lower_is_better_score_becomes_a_decreasing_bounded_similarity():
    assert to_similarity(0.0, higher_is_better=False) == 1.0
    assert to_similarity(0.1, higher_is_better=False) > to_similarity(2.0, higher_is_better=False) > 0.0


# Fused scores: their direction depends on the strategy as well as the metric
# (core's ``FusionStrategy::fused_direction``), read from the binding's
# ``FusionStrategy.fused_higher_is_better``.

_FUSION_NAMES = ("average", "maximum", "rrf", "weighted", "relative_score", "rsf")


def _real_strategy(name):
    from velesdb_common.fusion import build_fusion_strategy

    return build_fusion_strategy(name)


def test_the_fused_direction_is_read_from_core():
    assert fused_higher_is_better(_real_strategy("average"), "average", "euclidean") is False
    assert fused_higher_is_better(_real_strategy("rrf"), "rrf", "euclidean") is True
    assert fused_higher_is_better(_real_strategy("rsf"), "rsf", "hamming") is True
    assert fused_higher_is_better(_real_strategy("maximum"), "maximum", "cosine") is True


def test_the_strategy_answers_not_its_name():
    class _Strategy:
        def fused_higher_is_better(self, metric):
            return metric == "sentinel"

    assert fused_higher_is_better(_Strategy(), "average", "sentinel") is True
    assert fused_higher_is_better(_Strategy(), "rrf", "cosine") is False


def test_a_strategy_that_cannot_answer_is_not_answered_for():
    """A ``FusionStrategy`` without the direction method is older than the
    floor: no table of strategy names stands in for it."""
    with pytest.raises(AttributeError):
        fused_higher_is_better(object(), "rrf", "cosine")
