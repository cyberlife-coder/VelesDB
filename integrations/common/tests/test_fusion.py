"""Tests for the shared fusion strategy builder (`velesdb_common.fusion`).

The grammar is core's, through ``velesdb.FusionStrategy.from_name``: these
tests check what reaches it and that nothing here stands in for it.
"""

import pytest
import velesdb

from velesdb_common import fusion
from velesdb_common.fusion import build_fusion_strategy


def _same(left, right) -> bool:
    return repr(left) == repr(right)


def test_the_name_is_read_by_cores_grammar():
    built = build_fusion_strategy("AVG")

    assert _same(built, velesdb.FusionStrategy.from_name("average"))


def test_weighted_rrf_weights_reach_from_name():
    """``weighted_rrf`` is useless without its per-vector weights."""
    built = build_fusion_strategy("weighted_rrf", {"weights": [0.7, 0.3], "k": 30})

    assert _same(built, velesdb.FusionStrategy.weighted_rrf([0.7, 0.3], k=30))


def test_an_unset_weight_is_left_to_core():
    """No default is filled in here: this package once defaulted the
    ``weighted`` strategy to other weights than core's (#1545)."""
    assert _same(build_fusion_strategy("weighted"), velesdb.FusionStrategy.from_name("weighted"))
    assert _same(
        build_fusion_strategy("weighted", {"avg_weight": 0.6}),
        velesdb.FusionStrategy.from_name("weighted", avg_weight=0.6),
    )


@pytest.mark.parametrize(
    "fusion, params, key",
    [
        # The review's cases: each used to build the strategy's defaults.
        ("rrf", {"K": 10}, "K"),
        ("rrf", {"rrf_k": 10}, "rrf_k"),
        ("rrf", {"weights": [1, 2]}, "weights"),
        ("rsf", {"vector_weight": 0.9}, "vector_weight"),
        ("weighted", {"dense_weight": 0.9}, "dense_weight"),
        ("AVG", {"k": 30}, "k"),
        ("max", {"avg_weight": 0.5}, "avg_weight"),
        ("rrf", {"bogus": 1}, "bogus"),
        ("weighted_rrf", {"weights": [0.5, 0.5], "unrelated": 1}, "unrelated"),
    ],
)
def test_a_key_the_strategy_does_not_read_is_refused_by_name(fusion, params, key):
    """Before: a key of another strategy, or of none, was dropped and the
    strategy built with its defaults."""
    with pytest.raises(ValueError) as refusal:
        build_fusion_strategy(fusion, params)

    message = str(refusal.value)
    assert repr(key) in message and "fusion_params" in message


def test_the_keys_each_strategy_reads_are_accepted():
    for fusion, params in [
        ("rrf", {"k": 30}),
        ("weighted_rrf", {"weights": [0.6, 0.4], "k": 30}),
        ("average", {}),
        ("maximum", {}),
        ("weighted", {"avg_weight": 0.5, "max_weight": 0.3, "hit_weight": 0.2}),
        ("relative_score", {"dense_weight": 0.7, "sparse_weight": 0.3}),
    ]:
        assert isinstance(build_fusion_strategy(fusion, params), velesdb.FusionStrategy)


def test_relative_score_takes_its_weights_one_way():
    """A binding that reads per-branch ``weights`` for ``relative_score``
    lets them win over ``dense_weight`` silently; one that does not ignores
    them. Both ways at once is refused on every binding."""
    with pytest.raises(ValueError) as refusal:
        build_fusion_strategy("rsf", {"weights": [0.25, 0.75], "dense_weight": 0.9})

    assert "'weights'" in str(refusal.value)


def test_fusion_params_without_a_fusion_are_refused():
    from velesdb_common.fusion import optional_fusion_strategy

    with pytest.raises(ValueError) as refusal:
        optional_fusion_strategy(None, {"k": 10})

    assert "fusion_params" in str(refusal.value) and "fusion" in str(refusal.value)
    assert optional_fusion_strategy(None, None) is None


def test_this_module_keeps_no_copy_of_cores_defaults_or_names():
    assert not hasattr(fusion, "_literal_fusion_strategy")
    assert not [name for name in vars(fusion) if name.startswith("DEFAULT_WEIGHTED")]


def test_the_real_binding_accepts_cores_aliases_and_refuses_unknown_names():
    assert isinstance(build_fusion_strategy("Max"), velesdb.FusionStrategy)
    assert isinstance(build_fusion_strategy("rsf", {"dense_weight": 0.8}), velesdb.FusionStrategy)
    assert isinstance(build_fusion_strategy("weighted"), velesdb.FusionStrategy)
    with pytest.raises(ValueError):
        build_fusion_strategy("nope")
