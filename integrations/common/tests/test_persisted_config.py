"""A store is built with its collection's settings, or it says which one differs.

Before: only the metric was compared. A store asking ``storage_mode="sq8"``
of a collection stored in ``full``, or Haystack's ``embedding_dim=99`` on a
collection of dimension 4, was accepted: the store kept answering as if its
own setting held, and ``get_collection_info`` still said otherwise.
"""

from __future__ import annotations

import pytest

from velesdb_common.collection_admin import check_persisted_config


class _Stored:
    def __init__(self, **info):
        self._info = {"dimension": 4, "metric": "cosine", "storage_mode": "full", **info}

    def info(self):
        return dict(self._info)


def test_the_same_settings_pass():
    check_persisted_config(
        _Stored(),
        "docs",
        [("metric", "metric", "cosine"), ("storage_mode", "storage_mode", "full"), ("dimension", "embedding_dim", 4)],
    )


@pytest.mark.parametrize(
    "field, argument, asked, stored",
    [
        ("metric", "metric", "euclidean", "cosine"),
        ("storage_mode", "storage_mode", "sq8", "full"),
        ("dimension", "embedding_dim", 99, 4),
    ],
)
def test_a_setting_the_collection_does_not_have_is_refused_by_name(field, argument, asked, stored):
    with pytest.raises(ValueError) as refusal:
        check_persisted_config(_Stored(), "docs", [(field, argument, asked)])

    message = str(refusal.value)
    assert "'docs'" in message
    assert repr(stored) in message and repr(asked) in message
    assert f"{argument}={stored!r}" in message


def test_every_differing_setting_is_named_at_once():
    with pytest.raises(ValueError) as refusal:
        check_persisted_config(
            _Stored(),
            "docs",
            [("metric", "metric", "dot"), ("storage_mode", "storage_mode", "sq8")],
        )

    message = str(refusal.value)
    assert "metric='cosine'" in message and "storage_mode='full'" in message


def test_a_collection_that_stores_no_vector_has_no_setting_to_differ_from():
    check_persisted_config(
        _Stored(dimension=0),
        "notes",
        [("metric", "metric", "dot"), ("storage_mode", "storage_mode", "sq8"), ("dimension", "embedding_dim", 99)],
    )
