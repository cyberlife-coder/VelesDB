"""Filter conditions that select the same points on every engine the floor admits.

The ``velesdb`` releases these packages admit do not agree on a comparison
with a field a point does not have (or holds as ``null``):

* ``velesdb`` 8.2.0 answers *false* — *true* for ``neq`` — and a ``not``
  around it turns that into *true*;
* later engines answer SQL's *unknown*, which a ``not`` leaves unknown, so
  the point is selected by neither the comparison nor its negation.

A framework's filter has one meaning, whatever engine is installed. The
adapters therefore do not write comparison conditions themselves: they build
them here, where the one difference is closed.

* Outside a negation a bare comparison selects the same points on both
  readings (*false* and *unknown* both leave the point out), so
  ``exact=False`` returns the engine's own condition.
* Under a negation the caller asks for ``exact=True``: the comparison is
  guarded by ``is_not_null``, which makes it plainly *false* on an absent
  field on every engine, and its negation plainly *true*.
* "Differs" is the one comparison whose bare form already disagrees, so it is
  guarded whatever the caller asks, and the caller says on which side an
  absent field falls (:func:`differs`).
* The two engines do not order booleans the same way, so an ordering against
  a boolean is refused rather than answered differently.

``None`` stands for "no value": equal to it is :func:`is_null`, different from
it is :func:`is_not_null`, ordered against it is :func:`never`.

Everything here is a plain condition dict of the engine's filter JSON; nothing
is specific to a framework.
"""

from __future__ import annotations

from typing import Any, Iterable, Optional, Set

from velesdb_common.security import ALLOWED_CONDITION_TYPES

__all__ = [
    "EMITTED_CONDITION_TYPES",
    "ORDERINGS",
    "all_of",
    "always",
    "any_of",
    "as_filter",
    "compare",
    "contains_text_ignoring_case",
    "differs",
    "fields_read",
    "given_filter",
    "holds",
    "is_not_null",
    "is_null",
    "member",
    "negate",
    "never",
]

ORDERINGS = ("gt", "gte", "lt", "lte")
_COMPARISONS = frozenset(("eq", "neq", "contains", "array_contains") + ORDERINGS)

# Every ``type`` tag this module writes. Checked against the engine's own
# vocabulary at import, so the module cannot drift from it unnoticed.
EMITTED_CONDITION_TYPES = _COMPARISONS | frozenset(
    {"and", "or", "not", "in", "ilike", "is_null", "is_not_null"}
)
_UNKNOWN = EMITTED_CONDITION_TYPES - ALLOWED_CONDITION_TYPES
if _UNKNOWN:
    raise RuntimeError(
        "velesdb_common.filters emits condition types unknown to velesdb-core: "
        f"{sorted(_UNKNOWN)}"
    )


def _field(field: Any) -> str:
    if not isinstance(field, str) or not field:
        raise ValueError(f"A filter field must be a non-empty string, got {field!r}")
    return field


def is_null(field: str) -> dict:
    """The point has no ``field``, or holds it as ``null``."""
    return {"type": "is_null", "field": _field(field)}


def is_not_null(field: str) -> dict:
    """The point holds a value in ``field``."""
    return {"type": "is_not_null", "field": _field(field)}


def never(field: str) -> dict:
    """A condition no point holds, on every engine."""
    return {"type": "and", "conditions": [is_null(field), is_not_null(field)]}


def always(field: str) -> dict:
    """A condition every point holds, on every engine."""
    return {"type": "or", "conditions": [is_null(field), is_not_null(field)]}


def _combine(tag: str, conditions: Iterable[dict]) -> dict:
    items = list(conditions)
    if not items:
        raise ValueError(f"'{tag}' needs at least one condition")
    if len(items) == 1:
        return items[0]
    return {"type": tag, "conditions": items}


def all_of(conditions: Iterable[dict]) -> dict:
    """Every one of ``conditions`` holds."""
    return _combine("and", conditions)


def any_of(conditions: Iterable[dict]) -> dict:
    """At least one of ``conditions`` holds."""
    return _combine("or", conditions)


def negate(condition: dict) -> dict:
    """``condition`` does not hold.

    The same on every engine only for a condition that is plainly true or
    false: build what goes under it with ``exact=True``.
    """
    return {"type": "not", "condition": condition}


def fields_read(engine_filter: Optional[dict]) -> Set[str]:
    """Every payload field an engine filter (or condition) reads."""
    if not engine_filter:
        return set()
    found = {engine_filter["field"]} if isinstance(engine_filter.get("field"), str) else set()
    children = list(engine_filter.get("conditions") or [])
    if isinstance(engine_filter.get("condition"), dict):
        children.append(engine_filter["condition"])
    for child in children:
        found |= fields_read(child)
    return found


def given_filter(value: Any, argument: str = "filter") -> Optional[dict]:
    """An engine filter a caller passed, or ``None`` for "no filter".

    The one rule of every search method that hands a caller's filter to the
    engine: ``None`` (never a falsy test) is "no filter"; an empty dict or
    anything that is not a dict filters nothing and is refused here, the
    same way whether or not the store has a collection yet — not read as
    "no filter" by one method and handed to the engine by the next.

    Raises:
        ValueError: ``value`` is ``{}`` or not a dict.
    """
    if value is None:
        return None
    if not isinstance(value, dict) or not value:
        raise ValueError(
            f"{argument}={value!r} is no filter: leave {argument} out (or pass None) "
            "for no filter, or give the engine's filter object "
            "({'condition': {...}})."
        )
    return value


def as_filter(condition: Optional[dict]) -> Optional[dict]:
    """The filter object the binding takes; ``None`` stays "no filter"."""
    if condition is None:
        return None
    return {"condition": condition}


def _and_present(field: str, condition: dict) -> dict:
    return {"type": "and", "conditions": [is_not_null(field), condition]}


def differs(field: str, value: Any, *, absent_matches: bool) -> dict:
    """``field`` does not hold ``value``.

    Args:
        absent_matches: Whether a point without the field is selected. The
            frameworks disagree on it and so do the engines; the caller says
            which it means, and the condition means it on every engine.
    """
    if value is None:
        return is_not_null(field)
    neq = {"type": "neq", "field": _field(field), "value": value}
    if absent_matches:
        return {"type": "or", "conditions": [is_null(field), neq]}
    return _and_present(field, neq)


def _refuse_boolean_ordering(operator: str, field: str, value: Any) -> None:
    if isinstance(value, bool):
        raise ValueError(
            f"An ordering comparison ({operator!r}) of {field!r} with the boolean "
            f"{value!r} is refused: the velesdb releases this package admits do "
            "not order booleans the same way. Compare with eq / neq, or store "
            "the field as a number."
        )


def _compare_with_none(operator: str, field: str) -> dict:
    if operator == "eq":
        return is_null(field)
    if operator == "neq":
        return is_not_null(field)
    if operator in ORDERINGS:
        return never(field)
    raise ValueError(f"A {operator!r} test on {field!r} needs a value, got None")


def compare(operator: str, field: str, value: Any, *, exact: bool) -> dict:
    """``field`` holds a value that stands in ``operator`` to ``value``.

    False on a point without the field — for ``neq`` too.

    Args:
        operator: ``eq``, ``neq``, ``gt``, ``gte``, ``lt``, ``lte``,
            ``contains`` (substring of a string field) or ``array_contains``
            (member of a list field).
        exact: ``True`` when the condition goes under :func:`negate`.

    Raises:
        ValueError: For an unknown operator, an ordering against a boolean,
            or a substring test whose value is not a string.
    """
    field = _field(field)
    if operator not in _COMPARISONS:
        raise ValueError(
            f"Unknown comparison {operator!r}; expected one of {sorted(_COMPARISONS)}"
        )
    if value is None:
        return _compare_with_none(operator, field)
    if operator == "neq":
        return differs(field, value, absent_matches=False)
    if operator in ORDERINGS:
        _refuse_boolean_ordering(operator, field, value)
    if operator == "contains" and not isinstance(value, str):
        raise ValueError(
            f"A 'contains' test on {field!r} needs a string, got {type(value).__name__}"
        )
    condition = {"type": operator, "field": field, "value": value}
    return _and_present(field, condition) if exact else condition


def member(field: str, values: Any, *, exact: bool) -> dict:
    """``field`` holds one of ``values``; ``None`` among them is "no value".

    Raises:
        ValueError: If ``values`` is not a list.
    """
    field = _field(field)
    if not isinstance(values, list):
        raise ValueError(
            f"A membership test on {field!r} needs a list of values, "
            f"got {type(values).__name__}"
        )
    present = [value for value in values if value is not None]
    condition = {"type": "in", "field": field, "values": present}
    if len(present) != len(values):
        return any_of([is_null(field), condition] if present else [is_null(field)])
    return _and_present(field, condition) if exact else condition


def holds(field: str, value: Any, *, exact: bool) -> dict:
    """``field`` holds ``value`` the way Python's ``value in field`` reads it.

    A list field holds it as a member; a string field holds a string value as
    a substring. False on a point without the field.

    Raises:
        ValueError: If ``value`` is ``None``.
    """
    member_test = compare("array_contains", field, value, exact=exact)
    if not isinstance(value, str):
        return member_test
    return any_of([member_test, compare("contains", field, value, exact=exact)])


_LIKE_SPECIAL = str.maketrans({"\\": "\\\\", "%": "\\%", "_": "\\_"})


def contains_text_ignoring_case(field: str, text: Any, *, exact: bool) -> dict:
    """``field`` is a string that has ``text`` as a substring, case ignored.

    ``%``, ``_`` and ``\\`` in ``text`` are matched as themselves. False on a
    point without the field.

    Raises:
        ValueError: If ``text`` is not a string.
    """
    field = _field(field)
    if not isinstance(text, str):
        raise ValueError(
            f"A case-insensitive substring test on {field!r} needs a string, "
            f"got {type(text).__name__}"
        )
    pattern = f"%{text.translate(_LIKE_SPECIAL)}%"
    condition = {"type": "ilike", "field": field, "pattern": pattern}
    return _and_present(field, condition) if exact else condition
