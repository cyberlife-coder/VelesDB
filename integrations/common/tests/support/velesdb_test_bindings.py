"""The statement checks run as on another binding than the installed one.

A binding whose ``ParsedStatement`` has ``read_collections()`` and
``is_aggregation()`` decides which collections a statement reads and whether
it aggregates; one without them, such as the published 8.2.0 wheel, leaves
both to the packages' own fallback. A test of the fallback's rules or words
runs them whatever wheel is installed.
"""

from __future__ import annotations

from contextlib import AbstractContextManager
from typing import Any, Callable
from unittest import mock

from velesdb_common import statements

__all__ = ["WithoutVerdicts", "parsed_as"]


class WithoutVerdicts:
    """The binding's parse without ``read_collections()`` or ``is_aggregation()``."""

    def __init__(self, parsed: Any) -> None:
        self._parsed = parsed

    def __getattr__(self, name: str) -> Any:
        if name in ("read_collections", "is_aggregation"):
            raise AttributeError(name)
        return getattr(self._parsed, name)


def parsed_as(double: Callable[[Any], Any]) -> "AbstractContextManager[Any]":
    """While entered, every statement the packages parse answers as ``double``."""
    real = statements._parse
    return mock.patch.object(statements, "_parse", lambda query_str: double(real(query_str)))
