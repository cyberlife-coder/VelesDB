"""``filter_documents`` returns every matching document, or says why not (review r2 L3).

Before: it stopped at ``scroll_limit`` documents (10 000 by default) and
returned them as if they were all: a collection of 10 001 documents
answered 10 000, and nothing said one was missing. Now it pages through
every match; ``scroll_limit`` is an optional cap, and a filter that matches
more than it raises a ``RuntimeError`` naming it.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack import Document  # noqa: E402

from .conftest import DIMENSION  # noqa: E402

VECTOR = [0.5] * DIMENSION


def _documents(count, **meta):
    return [Document(id=f"d{i}", content=f"d{i}", embedding=VECTOR, meta=dict(meta)) for i in range(count)]


def test_every_document_comes_back_past_the_old_default_cap(make_store):
    store = make_store()
    store.write_documents(_documents(10_001))

    assert len(store.filter_documents()) == 10_001


def test_a_filter_that_matches_more_than_the_cap_raises_naming_it(make_store):
    store = make_store(scroll_limit=10)
    store.write_documents(_documents(25, lang="en"))

    with pytest.raises(RuntimeError, match="scroll_limit=10"):
        store.filter_documents({"field": "meta.lang", "operator": "==", "value": "en"})


def test_a_filter_within_the_cap_returns_its_documents(make_store):
    store = make_store(scroll_limit=10)
    store.write_documents(_documents(10))

    assert sorted(doc.id for doc in store.filter_documents()) == sorted(f"d{i}" for i in range(10))


def test_no_cap_is_the_default_and_survives_serialisation(make_store):
    store = make_store()

    assert store.to_dict()["init_parameters"]["scroll_limit"] is None
    assert type(store).from_dict(store.to_dict())._scroll_limit is None


@pytest.mark.parametrize("cap, error", [(0, ValueError), (-1, ValueError), (True, TypeError), (1.5, TypeError)])
def test_a_cap_that_is_not_a_count_is_refused_by_name(make_store, cap, error):
    with pytest.raises(error, match="scroll_limit"):
        make_store(scroll_limit=cap)
