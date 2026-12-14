"""One reading of a number for every numeric argument (review r2 L7).

Before: each validator had its own ``isinstance`` test. A ``numpy.float32``
weight or threshold was "not a number" (a ``numpy.float64`` was one, being a
``float``); ``validate_k`` took ``True`` for 1; ``numpy.int64`` was not an
integer; a fusion ``k`` of ``True`` reached the engine and one of ``1.5``
failed there without its name; and ``score_threshold=10**400`` raised an
``OverflowError`` that named nothing. Now a real number (numpy's included)
is a number, a ``bool`` never is, an integer argument takes an integral
type only, and every refusal names the argument.
"""

from __future__ import annotations

import pytest

np = pytest.importorskip("numpy")
pytest.importorskip("velesdb")

from velesdb_common.arguments import require_count, validate_score_threshold  # noqa: E402
from velesdb_common.fusion import build_fusion_strategy  # noqa: E402
from velesdb_common.numeric import integer, real  # noqa: E402
from velesdb_common.security import (  # noqa: E402
    SecurityError,
    validate_k,
    validate_sparse_vector,
    validate_weight,
)


@pytest.mark.parametrize("value", [np.float32(0.5), np.float64(0.5), np.float16(0.5), 0.5, 1])
def test_a_real_number_is_a_weight(value):
    weight = validate_weight(value, "lambda_mult")

    assert weight == float(value) and type(weight) is float


def test_a_numpy_threshold_is_a_threshold():
    assert validate_score_threshold(np.float32(0.25)) == 0.25


@pytest.mark.parametrize("value", [True, False, np.bool_(True)], ids=["true", "false", "numpy-bool"])
def test_a_bool_is_never_a_number(value):
    with pytest.raises(SecurityError, match="lambda_mult"):
        validate_weight(value, "lambda_mult")
    with pytest.raises(TypeError, match="score_threshold"):
        validate_score_threshold(value)
    with pytest.raises(SecurityError, match="top_k must be an integer"):
        validate_k(value, "top_k")
    with pytest.raises(TypeError, match="batch_size"):
        require_count("batch_size", value)


@pytest.mark.parametrize("value", [np.int64(3), np.int32(3), np.uint8(3), 3])
def test_an_integral_type_is_an_integer(value):
    assert validate_k(value) == 3 and type(validate_k(value)) is int
    assert require_count("batch_size", value) == 3


@pytest.mark.parametrize("value", [1.5, 2.0, np.float32(2.0), "2"])
def test_an_integer_argument_takes_an_integral_type_only(value):
    with pytest.raises(SecurityError, match="k must be an integer"):
        validate_k(value)


@pytest.mark.parametrize("huge", [10**400, -(10**400)])
def test_a_number_too_large_for_a_float_is_refused_by_name(huge):
    with pytest.raises(ValueError, match="score_threshold") as refusal:
        validate_score_threshold(huge)
    assert not isinstance(refusal.value, OverflowError)
    with pytest.raises(SecurityError, match="lambda_mult") as refusal:
        validate_weight(huge, "lambda_mult")
    assert len(str(refusal.value)) < 200


@pytest.mark.parametrize("value", [float("nan"), float("inf"), np.float32("nan")])
def test_a_weight_that_is_not_finite_is_refused_by_name(value):
    with pytest.raises(SecurityError, match="lambda_mult"):
        validate_weight(value, "lambda_mult")


def test_a_sparse_vector_takes_numpy_terms_and_weights():
    read = validate_sparse_vector({np.int64(3): np.float32(0.5), 4: 1})

    assert read == {3: 0.5, 4: 1.0}
    assert [(type(term), type(weight)) for term, weight in read.items()] == [(int, float)] * 2


@pytest.mark.parametrize("entry", [{True: 0.5}, {3: True}, {1.5: 0.5}], ids=["bool-term", "bool-weight", "float-term"])
def test_a_sparse_vector_refuses_a_bool_or_a_fraction(entry):
    with pytest.raises(SecurityError):
        validate_sparse_vector(entry)


@pytest.mark.parametrize(
    "fusion, params, name",
    [
        ("rrf", {"k": True}, "'k'"),
        ("rrf", {"k": 1.5}, "'k'"),
        ("weighted", {"avg_weight": True, "max_weight": 0.0, "hit_weight": 0.0}, "'avg_weight'"),
        ("weighted_rrf", {"weights": [0.5, True]}, "'weights'"),
        ("rsf", {"dense_weight": "0.5"}, "'dense_weight'"),
    ],
    ids=["bool-k", "fraction-k", "bool-weight", "bool-in-weights", "text-weight"],
)
def test_a_fusion_parameter_that_is_not_its_number_is_refused_by_name(fusion, params, name):
    with pytest.raises(TypeError, match=name):
        build_fusion_strategy(fusion, params)


def test_numpy_fusion_parameters_build_the_strategy_plain_numbers_build():
    plain = build_fusion_strategy("weighted_rrf", {"weights": [0.25, 0.75], "k": 10})
    numpy = build_fusion_strategy(
        "weighted_rrf", {"weights": [np.float32(0.25), np.float64(0.75)], "k": np.int64(10)}
    )
    assert repr(numpy) == repr(plain)


def test_the_primitives_name_the_argument_and_return_python_numbers():
    assert type(integer("n", np.int64(2))) is int
    assert type(real("w", np.float32(0.5))) is float
    with pytest.raises(TypeError, match="n must be an integer, got bool"):
        integer("n", True)
    with pytest.raises(ValueError, match="n must be at least 1, got 0"):
        integer("n", 0, minimum=1)
    with pytest.raises(ValueError, match="w must be a finite number"):
        real("w", float("nan"))


@pytest.mark.parametrize("k", [-1, 2**32, 10**30], ids=["negative", "over-u32", "huge"])
def test_a_fusion_k_outside_the_engine_s_range_is_refused_by_name(k):
    """Before: the binding raised an ``OverflowError`` that named nothing."""
    with pytest.raises(ValueError, match="'k'"):
        build_fusion_strategy("rrf", {"k": k})


@pytest.mark.parametrize("depth", [2**32, 10**30], ids=["over-u32", "huge"])
def test_a_max_depth_outside_the_engine_s_range_is_refused_by_name(depth):
    from velesdb_common.graph import validate_expansion

    with pytest.raises(ValueError, match="max_depth must be at most 4294967295"):
        validate_expansion(3, 10, depth)
    validate_expansion(3, 10, 2**32 - 1)
