"""Haystack filters, translated to the engine's filter JSON.

The meaning of a Haystack filter is the one
``haystack.utils.filters.document_matches_filter`` gives it: a document
without a field holds ``None`` there, ``!=`` and ``not in`` select it, and
``NOT`` is plain two-valued negation. The engine's own reading of an absent
field is not that one and is not the same from one ``velesdb`` release to the
next, so no comparison is handed over as it stands: every condition is built
by :mod:`velesdb_common.filters`, which owns the engine-independent forms.

A document is stored flat: ``id`` as ``_doc_id``, ``content`` as ``content``,
and each ``meta`` key under its own name.
"""

from __future__ import annotations

from typing import Any, Callable, Dict, Optional

from haystack.errors import FilterError

from velesdb_common import filters as conditions

__all__ = [
    "InvalidFilterError",
    "UnsupportedFilterError",
    "payload_field",
    "translate_filters",
]


class InvalidFilterError(FilterError, ValueError):
    """A filter the store refuses: malformed, or asking what it cannot answer.

    Haystack's ``FilterError``, the type its stores raise; still a
    ``ValueError``, the type this store raised before.
    """


class UnsupportedFilterError(FilterError, NotImplementedError):
    """A filter operator Haystack does not define.

    Haystack's ``FilterError``; still a ``NotImplementedError``, the type
    this store raised before.
    """

_ORDERINGS = {">": "gt", ">=": "gte", "<": "lt", "<=": "lte"}
_LOGICAL = ("AND", "OR", "NOT")
_OWN_FIELDS = {"id": "_doc_id", "content": "content"}
# ``Document`` attributes that are not payload fields of a stored point.
_NOT_FILTERABLE = frozenset({"blob", "embedding", "meta", "score", "sparse_embedding"})


def payload_field(field: Any, operator: Any = None) -> str:
    """The payload field a Haystack filter field names.

    ``meta.<key>`` (and a legacy bare ``<key>``) is the key itself, ``id`` and
    ``content`` are the document's own.

    Raises:
        ValueError: For an empty field, or a ``Document`` attribute the store
            does not keep as a payload field.
    """
    if not isinstance(field, str) or not field or field == "meta.":
        raise ValueError(f"Haystack comparison '{operator}' requires non-empty 'field'")
    if field.startswith("meta."):
        return field[len("meta."):]
    if field in _NOT_FILTERABLE:
        raise ValueError(
            f"The document field '{field}' cannot be filtered on: the store "
            "keeps a document's 'id', 'content' and 'meta.<key>' as filterable "
            "payload fields."
        )
    return _OWN_FIELDS.get(field, field)


def _equal(field: str, value: Any, exact: bool) -> dict:
    return conditions.compare("eq", field, value, exact=exact)


def _not_equal(field: str, value: Any, exact: bool) -> dict:
    return conditions.differs(field, value, absent_matches=True)


def _ordering(operator: str) -> Callable[[str, Any, bool], dict]:
    def build(field: str, value: Any, exact: bool) -> dict:
        if isinstance(value, list):
            raise ValueError(
                f"Haystack '{operator}' cannot compare '{field}' with a list"
            )
        return conditions.compare(_ORDERINGS[operator], field, value, exact=exact)

    return build


def _values(operator: str, value: Any) -> list:
    if not isinstance(value, list):
        raise ValueError(f"Haystack '{operator}' operator requires 'value' to be a list")
    return value


def _in(field: str, value: Any, exact: bool) -> dict:
    return conditions.member(field, _values("in", value), exact=exact)


def _not_in(field: str, value: Any, exact: bool) -> dict:
    return conditions.negate(
        conditions.member(field, _values("not in", value), exact=True)
    )


_COMPARISONS: Dict[str, Callable[[str, Any, bool], dict]] = {
    "==": _equal,
    "!=": _not_equal,
    "in": _in,
    "not in": _not_in,
    **{operator: _ordering(operator) for operator in _ORDERINGS},
}


def _unknown_operator(operator: Any) -> NotImplementedError:
    supported = sorted(set(_COMPARISONS) | set(_LOGICAL))
    return NotImplementedError(
        f"Unsupported Haystack filter operator: {operator!r}. Supported: {supported}"
    )


def _comparison(node: Dict[str, Any], exact: bool) -> dict:
    operator = node.get("operator")
    if operator not in _COMPARISONS:
        raise _unknown_operator(operator)
    field = payload_field(node["field"], operator)
    if "value" not in node:
        raise ValueError(
            f"Haystack comparison '{operator}' on '{node['field']}' requires a 'value'"
        )
    return _COMPARISONS[operator](field, node["value"], exact)


def _children(operator: str, node: Dict[str, Any]) -> list:
    children = node.get("conditions")
    if not isinstance(children, list) or not children:
        raise ValueError(f"Haystack {operator} requires non-empty 'conditions' list")
    return children


def _logical(node: Dict[str, Any], exact: bool) -> dict:
    operator = node.get("operator")
    if operator in _COMPARISONS:
        raise ValueError(f"Haystack comparison '{operator}' requires non-empty 'field'")
    if operator not in _LOGICAL:
        raise _unknown_operator(operator)
    children = _children(operator, node)
    if operator == "NOT":
        # The reference's NOT is "not all of them", whatever their number.
        return conditions.negate(
            conditions.all_of([_node(child, True) for child in children])
        )
    combine = conditions.all_of if operator == "AND" else conditions.any_of
    return combine([_node(child, exact) for child in children])


def _node(node: Any, exact: bool) -> dict:
    """Translate one node; ``exact`` is true once a negation encloses it."""
    if not isinstance(node, dict):
        raise ValueError(f"Haystack filter must be a dict, got {type(node).__name__}")
    if "field" in node:
        return _comparison(node, exact)
    return _logical(node, exact)


def translate_filters(filters: Optional[Dict[str, Any]]) -> Optional[Dict[str, Any]]:
    """Translate a Haystack filter to the filter object the binding takes.

    ``None`` and ``{}`` both mean "no filter" and give ``None``.

    Every refusal is Haystack's ``FilterError``:

    Raises:
        UnsupportedFilterError: For an operator Haystack does not define (a
            ``NotImplementedError`` too).
        InvalidFilterError: For a malformed filter (no ``operator``, no
            ``field``, no ``value``, an empty ``conditions`` list, ``in``
            without a list), an ordering against a list or a boolean, or a
            ``Document`` attribute that is not a payload field (a
            ``ValueError`` too).
    """
    if filters is None or filters == {}:
        return None
    try:
        return conditions.as_filter(_node(filters, exact=False))
    except NotImplementedError as error:
        raise UnsupportedFilterError(str(error)) from error
    except ValueError as error:
        raise InvalidFilterError(str(error)) from error
