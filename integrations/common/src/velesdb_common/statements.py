"""What a VelesQL statement does, read from its parse — once, for every adapter.

An adapter method that returns documents, nodes or rows runs read
statements. ``Collection.query`` is not where that is decided: a ``velesdb``
wheel at the floor runs ``DELETE`` or ``DROP COLLECTION`` there, answers an
aggregate with the collection's points, and reads the store's collection
whatever the ``FROM`` names. So the statement is parsed here first
(``velesdb.VelesQL.parse``, the engine's own grammar) and each of those is
refused, or raised, by name — the same on every binding.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Any, List, Optional, Tuple

from velesdb_common._binding import load_binding
from velesdb_common.aggregates import is_aggregate_row

READ = "read"
AGGREGATE = "aggregate"
WRITE = "write"
DDL = "ddl"
OTHER = "other"

# How the parser names an aggregate in ``ParsedStatement.columns``. A plain
# column may carry the same name, so the SELECT list is also read for the call.
_AGGREGATE_COLUMNS = frozenset({"Count", "Sum", "Avg", "Min", "Max"})
_SELECT_LIST = re.compile(r"\bselect\b(.*?)\bfrom\b", re.IGNORECASE | re.DOTALL)

_NOT_A_READ = {
    WRITE: "writes",
    DDL: "changes the schema",
    OTHER: "is not a SELECT or a MATCH",
}


@dataclass(frozen=True)
class Statement:
    """A parsed statement: what it does and the collection it names."""

    kind: str
    collection: Optional[str]


def _parse(query_str: str) -> Any:
    velesdb = load_binding()
    try:
        return velesdb.VelesQL.parse(query_str)
    except velesdb.VelesQLSyntaxError as exc:
        raise ValueError(str(exc)) from exc


def _calls_an_aggregate(query_str: str, columns: List[str]) -> bool:
    """Whether a column the parser names like an aggregate is one, called."""
    names = _AGGREGATE_COLUMNS.intersection(columns)
    select_list = _SELECT_LIST.search(query_str)
    if not names or select_list is None:
        return False
    return any(
        re.search(rf"\b{name}\s*\(", select_list.group(1), re.IGNORECASE) for name in names
    )


def _kind(query_str: str, parsed: Any) -> str:
    if parsed.is_ddl():
        return DDL
    if parsed.is_dml():
        return WRITE
    if parsed.is_match():
        return READ
    if not parsed.is_select():
        return OTHER
    if parsed.has_group_by() or _calls_an_aggregate(query_str, parsed.columns):
        return AGGREGATE
    return READ


def classify(query_str: str) -> Statement:
    """Parse ``query_str`` and say what it does.

    Returns:
        A :class:`Statement`: ``kind`` is :data:`READ` (a ``SELECT`` of
        points, a ``MATCH``), :data:`AGGREGATE` (``COUNT``, ``SUM``,
        ``AVG``, ``MIN``, ``MAX`` or ``GROUP BY``), :data:`WRITE`
        (``INSERT``, ``UPDATE``, ``DELETE``, edges included), :data:`DDL`
        or :data:`OTHER` (``SHOW``, ``DESCRIBE``, ``EXPLAIN``, ``FLUSH``,
        ``TRAIN``); ``collection`` is the name the statement gives, or
        ``None`` when it names none.

    Raises:
        ValueError: the statement does not parse; carries the engine's message.
    """
    parsed = _parse(query_str)
    return Statement(kind=_kind(query_str, parsed), collection=parsed.collection_name)


def admit_read_statement(method: str, query_str: str, collection_name: str) -> Statement:
    """Classify ``query_str`` and refuse what ``method`` must not run.

    Raises:
        ValueError: the statement writes, changes the schema, is neither a
            ``SELECT`` nor a ``MATCH``, or names another collection than
            ``collection_name``.
    """
    statement = classify(query_str)
    reason = _NOT_A_READ.get(statement.kind)
    if reason is not None:
        raise ValueError(
            f"{method}() runs SELECT and MATCH statements only, and this one "
            f"{reason}: run it through Database.execute_query"
        )
    require_own_collection(method, statement.collection, collection_name, "the statement")
    return statement


def require_own_collection(
    method: str, named: Optional[str], collection_name: str, what: str = "collection"
) -> None:
    """Refuse a collection name that is not the store's own.

    A store reads one collection. A statement's ``FROM``, or a
    ``collection=`` argument, that names another one used to be answered
    from the store's own collection.

    Args:
        method: The public method's name, for the message.
        named: The name given; ``None`` when none was.
        collection_name: The store's collection.
        what: What carries the name (``"the statement"``, ``"collection"``).

    Raises:
        ValueError: naming both collections.
    """
    if named is not None and named != collection_name:
        raise ValueError(
            f"{method}() runs on this store's collection {collection_name!r}, and "
            f"{what} names {named!r}: open a store on that collection to read it"
        )


def run_read_statement(
    collection: Any,
    collection_name: str,
    query_str: str,
    params: Optional[dict],
    *,
    method: str,
) -> Tuple[str, List[dict]]:
    """Run a read statement on ``collection`` and return its kind and rows.

    The one path of the adapters' ``query()`` / ``velesql()`` /
    ``aggregate()``.

    Returns:
        ``(kind, rows)``: :data:`READ` with point rows, or
        :data:`AGGREGATE` with the aggregate's rows of values.

    Raises:
        ValueError: from :func:`admit_read_statement`; nothing was run.
        RuntimeError: the statement is an aggregate and the installed
            ``velesdb`` answered it with points — a wheel older than the
            aggregate routing of ``Collection.query``. The points are not
            the answer, so they are not returned.
    """
    statement = admit_read_statement(method, query_str, collection_name)
    rows = collection.query(query_str, params)
    if statement.kind == AGGREGATE and not all(is_aggregate_row(row) for row in rows):
        version = getattr(load_binding(), "__version__", "unknown")
        raise RuntimeError(
            f"velesdb {version} answered the aggregate statement with points "
            f"instead of the aggregate's rows: {method}() cannot return the "
            "values with this wheel. Upgrade velesdb to a release after 8.2.0."
        )
    return statement.kind, rows


def quote_identifier(name: str) -> str:
    """Render ``name`` as one VelesQL identifier, whatever it holds.

    The engine admits collection names the grammar does not admit bare — a
    hyphen (``my-docs``), a leading digit, a VelesQL word — so every name an
    adapter writes into a statement goes through here: double-quoted, its
    own double quotes doubled.
    """
    return '"' + name.replace('"', '""') + '"'


def quote_column(path: str) -> str:
    """Render a payload path (``meta.lang``) as a VelesQL column, each key quoted."""
    return ".".join(quote_identifier(key) for key in path.split("."))


__all__ = [
    "AGGREGATE",
    "DDL",
    "OTHER",
    "READ",
    "WRITE",
    "Statement",
    "admit_read_statement",
    "classify",
    "quote_column",
    "quote_identifier",
    "require_own_collection",
    "run_read_statement",
]
