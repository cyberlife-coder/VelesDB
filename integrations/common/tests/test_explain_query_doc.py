"""``explain_query()`` documents what ``explain()`` refuses (review r7 N1).

It is ``explain()`` under a more discoverable name and runs the same
admission, but its ``Raises`` listed only a missing collection.
"""

from __future__ import annotations

import inspect

from velesdb_common.graph_ops_base import GraphOpsBase


def _raises(method) -> str:
    doc = inspect.getdoc(method) or ""
    return doc[doc.index("Raises:"):]


def test_explain_query_raises_what_explain_raises():
    assert _raises(GraphOpsBase.explain_query) == _raises(GraphOpsBase.explain)
