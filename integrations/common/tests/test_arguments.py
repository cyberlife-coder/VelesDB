"""An argument a method accepts is honoured or refused — one rule, one module."""

from __future__ import annotations

import math

import pytest

from velesdb_common.arguments import (
    in_batches,
    refuse_unknown_kwargs,
    refuse_vectors_on_metadata_only,
    require_count,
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


def test_a_refusal_can_say_when_the_keyword_is_not_read():
    with pytest.raises(TypeError) as refusal:
        refuse_unknown_kwargs("query", {"ef": 1}, when="in mode 'hybrid'")

    assert str(refusal.value) == "query() in mode 'hybrid' got an unexpected keyword argument 'ef'"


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


# ---------------------------------------------------------------------------
# counts: batch_size, top_k, max_depth
# ---------------------------------------------------------------------------


def test_a_count_at_or_above_its_minimum_is_returned():
    assert require_count("batch_size", 1) == 1
    assert require_count("max_depth", 0, minimum=0) == 0


@pytest.mark.parametrize("value, minimum", [(0, 1), (-1, 1), (-1, 0)])
def test_a_count_below_its_minimum_is_refused_by_name(value, minimum):
    with pytest.raises(ValueError) as refusal:
        require_count("batch_size", value, minimum=minimum)

    assert str(refusal.value) == f"batch_size must be at least {minimum}, got {value}"


@pytest.mark.parametrize("value", [True, 2.0, "3", None])
def test_a_count_is_a_whole_number(value):
    with pytest.raises(TypeError, match="top_k must be an integer, got " + type(value).__name__):
        require_count("top_k", value)


def test_items_come_in_batches_of_the_size_asked_the_last_one_shorter():
    assert list(in_batches([1, 2, 3, 4, 5], 2)) == [[1, 2], [3, 4], [5]]
    assert list(in_batches([], 3)) == []


@pytest.mark.parametrize("batch_size", [0, -1])
def test_a_batch_size_that_holds_nothing_is_refused_before_the_first_batch(batch_size):
    with pytest.raises(ValueError, match="batch_size must be at least 1"):
        in_batches([1, 2], batch_size)


@pytest.mark.parametrize("batch_size", [0, -1])
def test_a_scroll_batch_that_holds_nothing_is_refused_before_the_engine(batch_size):
    from velesdb_common.scroll import scroll_one_batch

    with pytest.raises(ValueError, match=f"batch_size must be at least 1, got {batch_size}"):
        scroll_one_batch(object(), None, batch_size)


def test_a_scroll_that_names_no_batch_size_leaves_it_to_the_engine():
    from velesdb_common.scroll import scroll_one_batch

    class Engine:
        def scroll_batch(self, *args, **kwargs):
            return args, kwargs

    assert scroll_one_batch(Engine(), 7) == ((7,), {"filter": None})
    assert scroll_one_batch(Engine(), 7, 3) == ((7, 3, None), {})


def test_items_with_a_vector_are_refused_for_a_metadata_only_collection():
    with pytest.raises(ValueError) as refusal:
        refuse_vectors_on_metadata_only("rows", "document", ["a", "b"])

    message = str(refusal.value)
    assert "metadata-only collection 'rows'" in message
    assert "2 documents" in message and "['a', 'b']" in message
    assert "nothing was written" in message


def test_no_item_with_a_vector_is_fine():
    refuse_vectors_on_metadata_only("rows", "document", [])
