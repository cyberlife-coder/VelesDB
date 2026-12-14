"""An argument a method accepts is honoured or refused — one rule, one module."""

from __future__ import annotations

import math

import pytest

from velesdb_common.arguments import (
    refuse_unknown_kwargs,
    require_one_per_item,
    validate_score_threshold,
)


def test_no_keyword_left_over_is_fine():
    refuse_unknown_kwargs("similarity_search", {})
    refuse_unknown_kwargs("add_texts", {"batch_size": 10}, allowed=("batch_size",))


def test_an_unknown_keyword_is_refused_by_name():
    with pytest.raises(TypeError) as refusal:
        refuse_unknown_kwargs("similarity_search", {"fliter": {}, "k2": 1}, allowed=("filter",))

    message = str(refusal.value)
    assert message.startswith("similarity_search() got unexpected keyword arguments 'fliter', 'k2'")
    assert "'filter'" in message


def test_the_refusal_of_a_method_that_takes_no_option_says_so():
    with pytest.raises(TypeError, match=r"delete\(\) got an unexpected keyword argument 'where'"):
        refuse_unknown_kwargs("delete", {"where": 1})


@pytest.mark.parametrize("value", [None, 0, 0.5, 1, -0.25])
def test_a_number_is_a_score_threshold(value):
    assert validate_score_threshold(value) == value


@pytest.mark.parametrize("value", ["0.5", True, [0.5], {"min": 0.5}])
def test_a_score_threshold_is_a_number(value):
    with pytest.raises(TypeError, match="score_threshold must be a number"):
        validate_score_threshold(value)


@pytest.mark.parametrize("value", [math.nan, math.inf, -math.inf])
def test_a_score_threshold_is_finite(value):
    with pytest.raises(ValueError, match="score_threshold must be a finite number"):
        validate_score_threshold(value)


def test_one_entry_per_item_passes_and_an_absent_list_is_not_counted():
    require_one_per_item("text", 2, metadatas=[{}, {}], ids=None, sparse_vectors=["a", "b"])


@pytest.mark.parametrize("count", [1, 3])
def test_a_list_of_another_length_than_the_items_is_refused(count):
    with pytest.raises(ValueError) as refusal:
        require_one_per_item("text", 2, metadatas=[{}] * count, ids=["a", "b"])

    assert str(refusal.value) == (
        f"metadatas has {count} entries for 2 texts: pass exactly one per text, or none"
    )
