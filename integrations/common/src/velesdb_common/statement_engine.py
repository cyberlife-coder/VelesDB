"""What the binding's parse says about a statement, where it says.

The engine seams of :mod:`velesdb_common.statements`: a ``ParsedStatement``
that names the collections a statement reads (``read_collections()``) or
says whether it aggregates (``is_aggregation()``, core's
``Query::is_aggregation``) is the one verdict on that question. A binding
without the method gives none (``None``), and the caller's fallback decides;
a method of the wrong shape, or an answer of the wrong type, is refused by
name, never read as a verdict.
"""

from __future__ import annotations

import inspect
from dataclasses import dataclass
from typing import Any, List, Optional


class NotChecked(ValueError):
    """A statement no check could be run on; its message completes a refusal
    that opens with the method and its kinds (``query() runs ... , and``)."""


_ABSENT = object()


@dataclass(frozen=True)
class _Seam:
    """One verdict of the binding's parse: its method, what it decides, and its answer."""

    name: str
    decides: str
    answers: str


_READS = _Seam("read_collections", "the collections the statement reads cannot be checked", "a list of names")
_AGGREGATES = _Seam("is_aggregation", "the statement cannot be classified", "True or False")


class EngineRefusal(NotChecked):
    """A verdict the binding's parse gives wrongly, named: ``problem`` (what
    it answered, and what cannot be decided for it) and ``reinstall`` (the
    velesdb that answers it). Its message is both; a method whose rows
    ``Database.execute_query`` returns names that instead, as the one
    change (``statements._Refused``)."""

    def __init__(self, problem: str, reinstall: str) -> None:
        super().__init__(f"{problem}: {reinstall}")
        self.problem = problem
        self.reinstall = reinstall


def engine_read_collections(parsed: Any) -> Optional[List[str]]:
    """The collections the engine's parse says a statement reads, if it says.

    A binding whose ``ParsedStatement`` has ``read_collections()`` names
    every collection a statement reads (``FROM``, ``JOIN``, subqueries in
    any clause, compound branches, ``MATCH`` annotations); ``None`` on a
    binding without it, such as the published 8.2.0 wheel.

    Raises:
        ValueError: ``read_collections`` is there but is not a method, the
            call raised, or its answer is not a list (or tuple) of non-empty
            ``str`` names — named, never read as a verdict.
    """
    answer = _engine_answer(parsed, _READS)
    return None if answer is _ABSENT else _engine_names(answer)


def engine_is_aggregation(parsed: Any) -> Optional[bool]:
    """Whether the engine's parse says a statement aggregates, if it says.

    A binding whose ``ParsedStatement`` has ``is_aggregation()`` (a method,
    like ``has_group_by()``) answers with core's ``Query::is_aggregation``,
    the predicate every surface routes an aggregation by — a ``GROUP BY``
    over a vector search is not one; ``None`` on a binding without it, such
    as the published 8.2.0 wheel. Where it answers, it is the one
    classification of a ``SELECT`` as an aggregate or a read.

    Raises:
        ValueError: ``is_aggregation`` is there but is not a method, the
            call raised, or its answer is not ``True`` or ``False`` —
            named, never read as a verdict.
    """
    answer = _engine_answer(parsed, _AGGREGATES)
    if answer is _ABSENT:
        return None
    if not isinstance(answer, bool):
        raise _engine_refusal(_AGGREGATES, f"is_aggregation() answered {answer!r}, not True or False")
    return answer


def _engine_answer(parsed: Any, seam: _Seam) -> Any:
    """What the binding's ``seam`` method answers; ``_ABSENT`` without one."""
    static = inspect.getattr_static(parsed, seam.name, _ABSENT)
    if static is _ABSENT:
        return _ABSENT
    if inspect.isdatadescriptor(static):
        raise _engine_refusal(seam, f"{seam.name} is an attribute, not a method")
    method = getattr(parsed, seam.name)
    if not callable(method):
        raise _engine_refusal(seam, f"{seam.name} is a {type(method).__name__}, not a method")
    try:
        return method()
    except Exception as exc:
        raise _engine_refusal(seam, f"{seam.name}() raised {type(exc).__name__}: {exc}") from exc


def _engine_names(answer: Any) -> List[str]:
    """``answer`` as collection names, or a refusal naming what is wrong."""
    if not isinstance(answer, (list, tuple)):
        raise _engine_refusal(_READS, f"read_collections() answered {answer!r}, not a list of collection names")
    for name in answer:
        if not isinstance(name, str) or not name:
            raise _engine_refusal(
                _READS, f"read_collections() answered {list(answer)!r}, and {name!r} is not a collection name"
            )
    return list(answer)


def _engine_refusal(seam: _Seam, problem: str) -> EngineRefusal:
    return EngineRefusal(
        f"velesdb's ParsedStatement.{problem}, so {seam.decides}",
        f"reinstall a velesdb whose {seam.name}() answers {seam.answers}",
    )
