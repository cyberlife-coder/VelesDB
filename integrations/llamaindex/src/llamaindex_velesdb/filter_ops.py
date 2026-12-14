"""LlamaIndex ``MetadataFilters``, translated to the engine's filter JSON.

The meaning of a filter is the one LlamaIndex's reference gives it
(``llama_index.core.vector_stores.utils.build_metadata_filter_fn``): a node
without the key is selected by ``!=`` and by nothing else, and
``FilterCondition.NOT`` selects the nodes none of its filters selects. The
engine's own reading of an absent field is not that one and is not the same
from one ``velesdb`` release to the next, so no comparison is handed over as
it stands: every condition is built by :mod:`velesdb_common.filters`, which
owns the engine-independent forms.
"""

from __future__ import annotations

from typing import Any, Callable, Dict, Optional

from velesdb_common import filters as conditions

# Every spelling of an operator this store translates → its canonical name.
_OPERATOR_NAMES = {
    "eq": "eq", "==": "eq", "=": "eq",
    "neq": "neq", "ne": "neq", "!=": "neq",
    "gt": "gt", ">": "gt",
    "gte": "gte", ">=": "gte",
    "lt": "lt", "<": "lt",
    "lte": "lte", "<=": "lte",
    "in": "in",
    "contains": "contains",
    "text_match": "text_match",
    "is_null": "is_null", "null": "is_null",
    "is_not_null": "is_not_null", "not_null": "is_not_null",
}
_CONDITION_MODES = ("and", "or", "not")


def _spelling(raw: Any, default: str) -> str:
    """The lower-case spelling of an enum member, a string or ``None``."""
    if raw is None:
        return default
    return str(getattr(raw, "value", raw)).strip().lower()


def _equal(key: str, value: Any, exact: bool) -> dict:
    if value is None:
        # The reference: no metadata value equals None, an absent one included.
        return conditions.never(key)
    return conditions.compare("eq", key, value, exact=exact)


def _not_equal(key: str, value: Any, exact: bool) -> dict:
    if value is None:
        return conditions.always(key)
    return conditions.differs(key, value, absent_matches=True)


def _ordering(operator: str) -> Callable[[str, Any, bool], dict]:
    def build(key: str, value: Any, exact: bool) -> dict:
        if value is None:
            raise ValueError(
                f"Metadata filter operator '{operator}' on '{key}' needs a value"
            )
        return conditions.compare(operator, key, value, exact=exact)

    return build


def _in(key: str, value: Any, exact: bool) -> dict:
    if not isinstance(value, list):
        raise ValueError("Metadata filter operator 'in' requires a list value")
    # The reference: an absent key is in no list, so a None in it selects nothing.
    present = [item for item in value if item is not None]
    return conditions.member(key, present, exact=exact)


def _contains(key: str, value: Any, exact: bool) -> dict:
    return conditions.compare("array_contains", key, value, exact=exact)


def _text_match(key: str, value: Any, exact: bool) -> dict:
    if not isinstance(value, str):
        raise ValueError("Metadata filter operator 'text_match' requires a string value")
    return conditions.compare("contains", key, value, exact=exact)


_LEAVES: Dict[str, Callable[[str, Any, bool], dict]] = {
    "eq": _equal,
    "neq": _not_equal,
    "in": _in,
    "contains": _contains,
    "text_match": _text_match,
    "is_null": lambda key, value, exact: conditions.is_null(key),
    "is_not_null": lambda key, value, exact: conditions.is_not_null(key),
    **{operator: _ordering(operator) for operator in conditions.ORDERINGS},
}


def _leaf(metadata_filter: Any, exact: bool) -> dict:
    """Translate one ``MetadataFilter``."""
    key = getattr(metadata_filter, "key", None)
    if not isinstance(key, str) or not key:
        raise ValueError("Metadata filter key must be a non-empty string")
    spelling = _spelling(getattr(metadata_filter, "operator", None), "eq")
    operator = _OPERATOR_NAMES.get(spelling)
    if operator is None:
        raise ValueError(
            f"Unsupported metadata filter operator: {spelling!r}. "
            f"Supported: {sorted(set(_OPERATOR_NAMES.values()))}"
        )
    return _LEAVES[operator](key, getattr(metadata_filter, "value", None), exact)


def _is_group(item: Any) -> bool:
    """Whether ``item`` is a (nested) ``MetadataFilters`` rather than a leaf."""
    return hasattr(item, "filters")


def _condition_mode(filters: Any) -> str:
    mode = _spelling(getattr(filters, "condition", None), "and")
    if mode not in _CONDITION_MODES:
        raise ValueError(f"Unsupported metadata filter condition mode: {mode!r}")
    return mode


def _group(filters: Any, exact: bool) -> Optional[dict]:
    """Translate a ``MetadataFilters``; ``None`` when it holds no filter."""
    items = list(getattr(filters, "filters", None) or [])
    if not items:
        return None
    mode = _condition_mode(filters)
    exact = exact or mode == "not"
    children = [_child(item, exact) for item in items]
    if mode == "not":
        # The reference: selected when none of the filters selects the node.
        return conditions.negate(conditions.any_of(children))
    return conditions.all_of(children) if mode == "and" else conditions.any_of(children)


def _child(item: Any, exact: bool) -> dict:
    if not _is_group(item):
        return _leaf(item, exact)
    condition = _group(item, exact)
    if condition is None:
        raise ValueError(
            "An empty nested MetadataFilters has no meaning as a condition: "
            "remove it or give it filters"
        )
    return condition


def _dict_to_core_filter(filters: dict) -> Optional[dict]:
    """A plain dict: an engine filter as it is, or one equality per key."""
    if "condition" in filters:
        return filters
    if not filters:
        return None
    return conditions.as_filter(
        conditions.all_of(
            [_equal(key, value, False) for key, value in filters.items()]
        )
    )


def metadata_filters_to_core_filter(filters: Any) -> Optional[dict]:
    """Translate LlamaIndex metadata filters to the filter the binding takes.

    Args:
        filters: A ``MetadataFilters`` (nested ones included), a plain
            ``{key: value}`` dict (one equality per key), an engine filter
            dict (``{"condition": ...}``, passed through as it is), or
            ``None``.

    Returns:
        The engine filter, or ``None`` when there is nothing to filter on.

    Raises:
        ValueError: For an operator or a condition this store does not
            translate (named in the message), an ordering without a value or
            against a boolean, ``in`` without a list, ``text_match`` without
            a string, or an empty nested ``MetadataFilters``.
    """
    if filters is None:
        return None
    if isinstance(filters, dict):
        return _dict_to_core_filter(filters)
    return conditions.as_filter(_group(filters, exact=False))
