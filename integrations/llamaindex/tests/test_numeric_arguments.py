"""A numeric argument is read the same way by every method (review r2 L7).

Before: ``contains_text_search`` wrote ``k`` into the statement as given
(``LIMIT True``, ``LIMIT 1.5``: a VelesQL parse error that named nothing).
"""

from __future__ import annotations

import pytest

np = pytest.importorskip("numpy")

from conftest import text_node  # noqa: E402
from velesdb_common.security import SecurityError  # noqa: E402


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node("1", "a t"), text_node("2", "b t"), text_node("3", "c")])
    return built


@pytest.mark.parametrize("k", [True, 1.5, 2.0, 0], ids=["bool", "fraction", "float", "zero"])
def test_contains_text_search_refuses_a_k_that_is_not_a_count(store, k):
    with pytest.raises(SecurityError, match="k must be"):
        store.contains_text_search("docs", "text", "t", k=k)


def test_contains_text_search_takes_a_numpy_count(store):
    assert len(store.contains_text_search("docs", "text", "t", k=np.int64(1)).ids) == 1
