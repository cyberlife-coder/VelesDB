"""Tests for the shared fusion strategy builder (`velesdb_common.fusion`).

The grammar is core's, through ``velesdb.FusionStrategy.from_name``: these
tests check what reaches it and that nothing here stands in for it.
"""

import pytest
import velesdb

from velesdb_common import fusion
from velesdb_common.fusion import build_fusion_strategy


class _RecordingStrategy:
    calls = []

    @staticmethod
    def from_name(name, **params):
        _RecordingStrategy.calls.append((name, params))
        return ("from_name", name, params)


@pytest.fixture
def recorded(monkeypatch):
    _RecordingStrategy.calls = []
    monkeypatch.setattr(fusion, "_FusionStrategy", _RecordingStrategy)
    return _RecordingStrategy.calls


def test_the_name_is_read_by_cores_grammar(recorded):
    built = build_fusion_strategy("AVG", {"k": 30, "dense_weight": 0.7, "unrelated": 1})

    assert built == ("from_name", "AVG", {"k": 30, "dense_weight": 0.7})
    assert recorded == [("AVG", {"k": 30, "dense_weight": 0.7})]


def test_weighted_rrf_weights_reach_from_name(recorded):
    """``weighted_rrf`` is useless without its per-vector weights — the
    param filter must not drop them on the floor."""
    built = build_fusion_strategy(
        "weighted_rrf", {"weights": [0.7, 0.3], "k": 30, "unrelated": 1}
    )

    assert built == (
        "from_name",
        "weighted_rrf",
        {"k": 30, "weights": [0.7, 0.3]},
    )


def test_an_unset_weight_is_left_to_core(recorded):
    """No default is filled in here: this package once defaulted the
    ``weighted`` strategy to other weights than core's (#1545)."""
    build_fusion_strategy("weighted")
    build_fusion_strategy("weighted", {"avg_weight": 0.9})

    assert recorded == [("weighted", {}), ("weighted", {"avg_weight": 0.9})]


def test_this_module_keeps_no_copy_of_cores_defaults_or_names():
    assert not hasattr(fusion, "_literal_fusion_strategy")
    assert not [name for name in vars(fusion) if name.startswith("DEFAULT_WEIGHTED")]


def test_the_real_binding_accepts_cores_aliases_and_refuses_unknown_names():
    assert isinstance(build_fusion_strategy("Max"), velesdb.FusionStrategy)
    assert isinstance(build_fusion_strategy("rsf", {"dense_weight": 0.8}), velesdb.FusionStrategy)
    assert isinstance(build_fusion_strategy("weighted"), velesdb.FusionStrategy)
    with pytest.raises(ValueError):
        build_fusion_strategy("nope")
