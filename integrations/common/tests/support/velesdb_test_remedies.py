"""Follow a store's statement refusals as a user would: the remedy as written.

The adapters' ``test_remedies_followed`` suites share this. A refusal ends
with its remedy, worded from :data:`velesdb_common.statements.CHANGES`;
:func:`read_remedy` reads it back by that table (every key, nothing else),
and :data:`FOLLOW` makes, for each key, the change it asks for. A remedy
that matches no key, or a key without a way to follow it, fails, so a new
remedy cannot ship without being followed. :class:`Follower` calls a
store's method, follows each refusal's remedy, step after step, to the
answers it gives, and records every step. A refusal with no remedy ends
the trail where it is: a statement that does not parse as written, or a
write handed to ``explain()``/``explain_query()``, which plan reads only
and name no remedy that would run it. A shape handed a ``_collection``
parameter (:data:`PARAM_SHAPES`) is followed from every method that takes
parameters, whatever its kind: naming another collection, its remedy opens
a store on that one (``Follower(open_store=)``) and runs the statement
there with that collection as its own; naming the store's own, it drops
the parameter. Either way the rows it ends with must be the named
collection's, read off each row's ``src`` (:func:`problem`).
Every remedy is one change, with no
alternative after it: :func:`read_remedy` reads exactly one key, so a
remedy with another change after it fails.
"""

from __future__ import annotations

import inspect
import re
from contextlib import ExitStack
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, List, Optional, Tuple

from velesdb_common import statements
from velesdb_common.aggregates import is_aggregate_row
from velesdb_common.statements import CHANGES, NO_PLAN
from velesdb_test_bindings import WithoutVerdicts, parsed_as

__all__ = [
    "FOLLOW", "OTHER", "PARAM_SHAPES", "REACHED", "SHAPES", "SHAPES_ON", "Follower", "ListsOnly", "Outcome", "Remedy",
    "follow_all", "problem", "problems", "read_remedy", "row_sources",
]

_P = "SELECT * FROM docs WHERE cat = 'a' LIMIT 5"
_PU = "SELECT * FROM docs WHERE cat = 'a'"
_A = "SELECT COUNT(*) FROM docs WHERE cat = 'a'"
_G = "SELECT cat, COUNT(*) FROM docs GROUP BY cat"
_M = "MATCH (a)-[:R]->(b) RETURN a LIMIT 5"
_HAVING = "HAVING COUNT(*)<-- c\n 3"
#: The statement shapes followed, by name: what the statement asks for
#: ("points", "aggregate", "match", "plan", "write") and the statement. The first
#: 33 are the reviewed set; the rest reach the remedies those do not (a
#: name with no quoted form, a write) and a ``LET`` before a glued ``SELECT``.
SHAPES: Dict[str, Tuple[str, str]] = {
    "P--": ("points", _P + " -- note"),
    "P-mid": ("points", "SELECT * FROM docs WHERE cat = 'a' -- note\nLIMIT 5"),
    "Parrow": ("points", "SELECT * FROM docs WHERE MATCH (a)<--(b) LIMIT 5"),
    "Parrow--": ("points", "SELECT * FROM docs WHERE MATCH (a)<--(b) LIMIT 5 -- note"),
    "Parrow-sp": ("points", "SELECT * FROM docs WHERE MATCH (a) <-- (b) LIMIT 5"),
    "Punion": ("points", f"{_PU} UNION {_PU}"),
    "Pintersect": ("points", f"{_PU} INTERSECT {_PU}"),
    "Pexcept": ("points", f"{_PU} EXCEPT {_PU}"),
    "Pjoin": ("points", "SELECT * FROM docs JOIN other ON docs.id = other.id LIMIT 5"),
    "Psub": ("points", "SELECT * FROM docs WHERE pin < (SELECT MAX(pin) FROM docs) LIMIT 5"),
    "Pglued": ("points", "SELECT * FROM docs WHERE joined = 1 LIMIT 5"),
    "Pexplain": ("plan", "EXPLAIN " + _P),
    "A--": ("aggregate", _A + " -- note"),
    "Aarrow": ("aggregate", "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b)"),
    "Aunion": ("aggregate", f"{_A} UNION {_A.replace(chr(39) + 'a', chr(39) + 'b')}"),
    "Ajoin": ("aggregate", "SELECT COUNT(*) FROM docs JOIN other ON docs.id = other.id"),
    "Asub": ("aggregate", "SELECT COUNT(*) FROM docs WHERE pin < (SELECT MAX(pin) FROM docs)"),
    "Aglued": ("aggregate", "SELECT COUNT(*) FROM docs WHERE joined = 1"),
    "Aexplain": ("plan", "EXPLAIN " + _A),
    "G--": ("aggregate", _G + " -- note"),
    "Gunion": ("aggregate", f"{_G} UNION {_G}"),
    "C--": ("points", "SELECT Count FROM docs LIMIT 5 -- it's a column"),
    "Cglued-sel": ("aggregate", "SELECTCOUNT(*) FROM docs"),
    "Cglued-sel--": ("aggregate", "SELECTCOUNT(*) FROM docs -- c"),
    "M--": ("match", _M + " -- note"),
    "Marrow": ("match", "MATCH (a)<--(b) RETURN a LIMIT 5"),
    "Marrow-nl": ("match", "MATCH (a)<--\n(b) RETURN a LIMIT 5"),
    "Msub": ("match", "MATCH (a)-[:R]->(b) WHERE a.pin < (SELECT MAX(pin) FROM docs) RETURN a LIMIT 5"),
    "Mglued": ("match", "MATCH (a)-[:R]->(b) WHERE a.joined = 1 RETURN a LIMIT 5"),
    "Mexplain": ("plan", "EXPLAIN " + _M),
    "Fsim-arrowlike": ("aggregate", f"SELECT * FROM docs WHERE MATCH (a)-[:R]->(b) AND pin = 1 GROUP BY cat {_HAVING}"),
    "Fhaving-agg": ("aggregate", f"SELECT cat, COUNT(*) FROM docs WHERE MATCH (a)-[:R]->(b) GROUP BY cat {_HAVING}"),
    "Fhaving-nomatch": ("aggregate", f"{_G} {_HAVING}"),
    "Mlabel": ("match", "MATCH (a:SELECTED)-[:R]->(b) RETURN a LIMIT 5"),
    "Wdelete": ("write", "DELETE FROM docs WHERE id = 99"),
    "Cglued-let": ("aggregate", "LET x = 1 SELECTCOUNT(*) FROM docs"),
}

#: The parameters that name another collection, and the shapes handed a
#: ``_collection`` parameter (from the methods that take parameters): the
#: kind, the statement and the collection the parameter names, another
#: (``other``) or the store's own (``docs``). Each row of either collection
#: carries its name as ``src``, so a followed trail's rows say whose they are.
OTHER = {statements.COLLECTION_PARAM: "other"}
_AS = "SELECT src, COUNT(*) FROM docs GROUP BY src"
_MS = "MATCH (a) RETURN a.src LIMIT 5"
PARAM_SHAPES: Dict[str, Tuple[str, str, str]] = {
    "Pparam": ("points", _P, "other"),
    "Aparam": ("aggregate", _AS, "other"),
    "Mparam": ("match", _MS, "other"),
    "Pown": ("points", _P, "docs"),
    "Aown": ("aggregate", _AS, "docs"),
    "Mown": ("match", _MS, "docs"),
}

#: How a placeholder of a :data:`CHANGES` template reads back.
_GROUPS = {
    "mark!r": r"'(?P<mark>[^']+)'",
    "word!r": r"'(?P<word>[^']+)'",
    "word": r"(?P<word>[^`]+)",
    "first": r"(?P<first>[^` ]+)",
    "second": r"(?P<second>[^`]+)",
    "method": r"(?P<method>\w+)",
    "operator": r"(?P<operator>[A-Z]+)",
    "side": r"(?P<side>after|before)",
    "keyword": r"(?P<keyword>[A-Z]+)",
    "place": r"(?P<place>.+?)",
    "collection!r": r"'(?P<collection>[^']+)'",
}
#: The call ``Database.execute_query`` in a followed trail.
ENGINE = "execute_query"
_TARGET = r"(?: and run it through (?P<target>\w+)\(\))?"


def _pattern(template: str) -> "re.Pattern[str]":
    """The remedy a :data:`CHANGES` template words, read back: its fields as
    named groups, then the method named after it. Nothing else: a remedy is
    one change, with no alternative after it."""
    text = re.escape(template)
    for name, group in _GROUPS.items():
        first, *later = text.split(re.escape("{" + name + "}"))
        again = re.sub(r"\(\?P<(\w+)>[^)]*\)", r"(?P=\1)", group)  # a field named twice is the same word
        text = first + "".join((group if index == 0 else again) + part for index, part in enumerate(later))
    assert "\\{" not in text, f"a placeholder of {template!r} has no reading"
    return re.compile(f"{text}{_TARGET}", re.S)


_PATTERNS = {key: _pattern(template) for key, template in CHANGES.items()}
#: A plan method's refusal of what is not a read: no remedy, the end.
_NO_PLAN = re.compile(
    re.escape(NO_PLAN)
    .replace(re.escape("{method}"), r"(?P<method>\w+)")
    .replace(re.escape("{what}"), r"(?P<what>.+?)")
    + "$"
)


@dataclass(frozen=True)
class Remedy:
    """A remedy read back: the :data:`CHANGES` key, its fields, and the
    method it names to run the changed statement (``None``: the same one)."""

    key: str
    fields: Dict[str, str]
    target: Optional[str]


def read_remedy(message: str) -> Remedy:
    """The remedy that ends a refusal ``message`` (the text after its last
    ``": "``), read by exactly one :data:`CHANGES` key."""
    remedy = message.rsplit(": ", 1)[-1]
    read = [(key, found) for key, pattern in _PATTERNS.items() for found in [pattern.fullmatch(remedy)] if found]
    assert len(read) == 1, f"the remedy {remedy!r} reads as {[key for key, _found in read]}, not one change"
    key, found = read[0]
    fields = {name: value for name, value in found.groupdict().items() if value is not None}
    return Remedy(key, fields, fields.pop("target", None))


def _without_comment(statement: str) -> str:
    """The statement with its first ``--`` and the rest of that line removed."""
    return re.sub(r"[ \t]*--[^\n]*", "", statement, count=1)


#: Where a call is made: the store, and the parameters handed it.
Where = Tuple[Any, Optional[dict]]
#: A call a remedy asks for: the method and the statement, and where when
#: it is not where the refused call was made.
Step = Tuple[Any, ...]


def _keep(change: Callable[[str], str]) -> Callable[["Follower", Remedy, str, str], List[Tuple[str, str]]]:
    """A change made to the statement, run through the method it names."""
    return lambda follower, remedy, method, statement: [(remedy.target or method, change(statement))]


def _each_select(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Tuple[str, str]]:
    operator = f" {remedy.fields['operator']} "
    return [(remedy.fields["method"], part) for part in statement.split(operator)]


def _spaced(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Tuple[str, str]]:
    first, second = remedy.fields["first"], remedy.fields["second"]
    assert first + second in statement, f"{first + second!r} is not in {statement!r}"
    return [(remedy.target or method, statement.replace(first + second, f"{first} {second}", 1))]


def _quoted(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Tuple[str, str]]:
    word = remedy.fields["word"]
    return [(remedy.target or method, re.sub(rf"(?<![`\w]){re.escape(word)}(?![`\w])", f"`{word}`", statement))]


def _renamed(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Tuple[str, str]]:
    word = remedy.fields["word"]
    return [(remedy.target or method, re.sub(rf"\b{re.escape(word)}\b", "x1", statement))]


def _with_its_value(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Tuple[str, str]]:
    """The subquery replaced by the value it selects, read through
    ``aggregate()``; that read itself where this binding refuses it."""
    inner = re.search(r"\((SELECT [^()]*(?:\([^()]*\)[^()]*)*)\)", statement)
    try:
        value = next(iter(follower.store.aggregate(inner.group(1))[0].values()))
    except RuntimeError:  # this binding cannot read the value: that refusal is the answer
        return [("aggregate", inner.group(1))]
    return [(remedy.target or method, statement.replace(inner.group(0), repr(value)))]


def _named(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Tuple[str, str]]:
    return [(remedy.fields["method"], statement)]


def _engine(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Tuple[str, str]]:
    return [(ENGINE, statement)]


def _dropped(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Step]:
    """The same call on the same store, without its parameters."""
    return [(remedy.target or method, statement, (follower.where[0], None))]


def _elsewhere(follower: "Follower", remedy: Remedy, method: str, statement: str) -> List[Step]:
    """The same call, without its parameters, on a store opened on the
    collection the remedy names, the statement's ``FROM`` naming it (a
    ``MATCH`` names none)."""
    named = remedy.fields["collection"]
    moved = re.sub(r"\bFROM\s+\w+", f"FROM {named}", statement, count=1)
    return [(remedy.target or method, moved, (follower.open_store(named), None))]


def _unexplained(statement: str) -> str:
    return re.sub(r"^EXPLAIN\s+", "", statement)


#: What following each :data:`CHANGES` key does: the calls it asks for.
FOLLOW: Dict[str, Callable[["Follower", Remedy, str, str], List[Step]]] = {
    "comment": _keep(_without_comment),
    "arrow": _keep(lambda statement: statement.replace("<--", "<-[]-")),
    "set operation": _each_select,
    "join": _keep(lambda statement: re.sub(r"\s+JOIN\s+\w+\s+ON\s+\S+\s*=\s*\S+", "", statement)),
    "subquery": _with_its_value,
    "keywords run together": _spaced,
    "name": _quoted,
    "name without a quoted form": _renamed,
    "unclassified": _keep(_without_comment),
    "explain": lambda follower, remedy, method, statement: [(remedy.fields["method"], _unexplained(statement))],
    "explained elsewhere": lambda follower, remedy, method, statement: [("explain", _unexplained(statement))],
    "another kind": _named,
    "not a read": _engine,
    "engine": _engine,
    "collection parameter": _dropped,
    "collection parameter naming another": _elsewhere,
}


@dataclass
class Outcome:
    """Where following one call ends: each call made (method, statement,
    the remedy key that led to the next), and the answer or the error."""

    calls: List[Tuple[str, str, Optional[str]]] = field(default_factory=list)
    answer: Any = None
    error: Optional[BaseException] = None
    #: The store the last call ran on.
    store: Any = None

    def methods(self) -> List[str]:
        return [method for method, _statement, _key in self.calls]


class Follower:
    """Calls a store's methods and follows every refusal's remedy as written.

    ``engine`` runs a statement through ``Database.execute_query`` with no
    parameters; ``open_store`` opens a store on a collection, by name. A
    call is made on a store with parameters (``where``): those the trail
    started with, until a remedy drops them. A refusal is a ``ValueError`` that starts with the method's
    name (``"query() runs ..."``) and is not a parse error; any other error
    ends the trail as the answer it is. ``reached`` gathers the :data:`CHANGES` keys followed.
    """

    def __init__(
        self, store: Any, engine: Callable[[str], Any], steps: int = 5, open_store: Optional[Callable[[str], Any]] = None
    ) -> None:
        self.store, self.engine, self.steps, self.open_store = store, engine, steps, open_store
        self.reached: Dict[str, int] = {}
        self.where: Where = (store, None)

    def call(self, method: str, statement: str, where: "Where") -> Any:
        store, params = where
        if method == ENGINE:
            return self.engine(statement)
        return getattr(store, method)(statement, params=params) if params else getattr(store, method)(statement)

    def follow(self, method: str, statement: str, params: Optional[dict] = None) -> List[Outcome]:
        """Every outcome of calling ``method`` with ``statement`` (and
        ``params``) and following its refusals; a refusal past ``steps``
        fails (a loop)."""
        return self._follow(method, statement, [], self.steps, (self.store, params))

    def _follow(self, method: str, statement: str, calls: list, steps: int, where: "Where") -> List[Outcome]:
        message = self._refusal(method, statement, calls, where)
        if not isinstance(message, str):
            return [message]
        assert steps, f"still refused after {self.steps} steps: {calls}"
        remedy = read_remedy(message)
        self.reached[remedy.key] = self.reached.get(remedy.key, 0) + 1
        done = calls + [(method, statement, remedy.key)]
        followed: List[Outcome] = []
        self.where = where
        for step in FOLLOW[remedy.key](self, remedy, method, statement):
            next_method, next_statement, next_where = (*step, where)[:3]
            followed += self._follow(next_method, next_statement, done, steps - 1, next_where)
        return followed

    def _refusal(self, method: str, statement: str, calls: list, where: "Where") -> Any:
        """The refusal's message, or the outcome where the call ends."""
        ended = Outcome(calls + [(method, statement, None)], store=where[0])
        try:
            ended.answer = self.call(method, statement, where)
        except ValueError as exc:
            if str(exc).startswith(f"{method}() ") and not _terminal(str(exc)):
                return str(exc)
            ended.error = exc
        except Exception as exc:  # noqa: BLE001 - the engine's own answer ends the trail
            ended.error = exc
        return ended


def _terminal(message: str) -> bool:
    """Whether a refusal ends the trail with no remedy: the statement as
    written does not parse, or a plan method, which plans reads only, was
    handed something else."""
    return "does not parse" in message or _NO_PLAN.search(message) is not None


class ListsOnly(WithoutVerdicts):
    """A parse that names the collections a statement reads (``docs``) and
    not whether it aggregates: what a velesdb with ``read_collections()``
    and no ``is_aggregation()`` answers, for a statement that reads
    ``docs`` only. Under it the engine checks the statement, and only a
    ``SELECT`` it cannot classify is refused."""

    def read_collections(self) -> List[str]:
        return ["docs"]


#: The methods that answer with a plan.
PLANS = ("explain", "explain_query")
#: The shapes that do not parse as written: every method says so at once.
UNPARSED = frozenset({"Mexplain"})
#: The ``SELECT`` method that answers an aggregate with its rows converted
#: (LangChain's ``query()``, a ``Document`` per row); LlamaIndex's
#: ``velesql()`` refuses one and names ``aggregate()``.
SELECTS = ("query",)
#: The engine's own answer that ends a followed trail, by shape: the
#: statement's error, not a remedy's. A ``GROUP BY`` that selects no
#: aggregate, which 8.2.0 refuses and core now groups; an aggregate as a ``UNION`` operand, which a binding that
#: names the collections read hands the engine as written; a subquery in a
#: graph clause, which such a binding hands it too (8.2.0 runs it).
ENGINE_ANSWERS = {
    "Fsim-arrowlike": "execute_aggregate requires aggregation functions in SELECT",
    "Aunion": "cannot be an operand of a compound query",
    "Gunion": "cannot be an operand of a compound query",
    "Msub": "which runs no subquery",
}


#: The rows ``Collection.query`` returns on a store's collection.
Raw = Callable[[Any, str], list]


def problem(shape: str, start: str, outcome: Outcome, answers_aggregates: bool, raw: Raw) -> Optional[str]:
    """What is wrong with where following ``start`` on ``shape`` ended:
    ``None``, or why it is not what was asked for. ``raw`` gives the rows
    ``Collection.query`` returns for a statement on a store's collection,
    which a ``SELECT`` method converts. A shape handed a ``_collection`` parameter must end
    with rows, every one of the collection it names (:func:`_named_problem`)."""
    return _problem_of(shape, start, outcome, answers_aggregates, raw) or _named_problem(shape, start, outcome)


def _named_problem(shape: str, start: str, outcome: Outcome) -> Optional[str]:
    """Whose rows a trail handed ``_collection`` ended with: each row's
    ``src``, which must all be the collection the parameter named. An error
    (checked by :func:`_problem_of`) and a plan have no rows."""
    if shape not in PARAM_SHAPES or outcome.error is not None or start in PLANS:
        return None
    named = PARAM_SHAPES[shape][2]
    found = row_sources(outcome.answer)
    return None if found == {named} else f"rows of {sorted(found)}, not of {named!r}, the collection the parameter named"


def row_sources(answer: Any) -> "set":
    """Every ``src`` (or ``<alias>.src``) a row of ``answer`` holds: in a
    row, its payload or projection, a document's or a node's metadata."""
    if isinstance(answer, dict):
        return _own_sources(answer).union(*(row_sources(value) for value in answer.values()))
    if isinstance(answer, (list, tuple)):
        return set().union(*(row_sources(item) for item in answer))
    inner = [getattr(answer, name) for name in ("metadata", "nodes") if hasattr(answer, name)]
    return set().union(*(row_sources(item) for item in inner))


def _own_sources(row: Dict[str, Any]) -> "set":
    """The ``src`` (or ``<alias>.src``) values ``row`` holds itself."""
    return {value for key, value in row.items() if key.split(".")[-1] == "src" and isinstance(value, str)}


def _problem_of(shape: str, start: str, outcome: Outcome, answers_aggregates: bool, raw: Raw) -> Optional[str]:
    """:func:`problem`, before the rows of a ``_collection`` shape are read."""
    if outcome.error is not None:
        return _error_problem(shape, outcome, answers_aggregates)
    kind = _kind_of(shape)
    if kind == "write":  # run where it runs; a plan method refuses it (an error)
        final = outcome.calls[-1][0]
        ran = final == ENGINE and start not in PLANS
        return None if ran else f"a write from {start}() ended at {final}()"
    if start in PLANS or kind == "plan":
        return _plan_problem(outcome)
    return (_aggregate_problem if kind == "aggregate" else _rows_problem)(outcome, raw)


def _plan_problem(outcome: Outcome) -> Optional[str]:
    answer = outcome.answer
    return None if isinstance(answer, dict) and "tree" in answer else f"{outcome.calls[-1][0]}() gave no plan: {answer!r}"


def _aggregate_problem(outcome: Outcome, raw: Raw) -> Optional[str]:
    """An aggregate's rows: from ``aggregate()``, or the rows a ``SELECT``
    method converted (``raw``), never points. A change to an aggregate
    handed to a ``SELECT`` method names ``aggregate()`` to run it."""
    final, statement, _key = outcome.calls[-1]
    if final != "aggregate" and (final not in SELECTS or _rewritten_on_the_same_method(outcome)):
        return f"an aggregate answered by {final}() after {len(outcome.calls) - 1} remedies"
    rows = outcome.answer if final == "aggregate" else raw(outcome.store, statement)
    return None if all(is_aggregate_row(row) for row in rows) else f"points for an aggregate from {final}()"


def _rewritten_on_the_same_method(outcome: Outcome) -> bool:
    """Whether the last remedy changed the statement and kept the method:
    an aggregate a change kept on a ``SELECT`` method instead of naming
    ``aggregate()``. A ``_collection`` remedy moves the call, as it was, to
    the collection named (dropping the parameter changes nothing else)."""
    if len(outcome.calls) < 2:
        return False
    (before, was, key), (final, statement, _) = outcome.calls[-2], outcome.calls[-1]
    return before == final and was != statement and not key.startswith("collection parameter")


def _rows_problem(outcome: Outcome, raw: Raw) -> Optional[str]:
    """Points or a ``MATCH``'s rows: never an aggregate's, and through
    ``Database.execute_query`` those ``Collection.query`` returns, unless
    it refuses the statement for reading another collection: the database
    is then the one place that answers it."""
    final, statement, _key = outcome.calls[-1]
    if final == ENGINE:
        if _reads_past_the_handle(outcome, raw):
            return None
        same = sorted(map(_point_id, outcome.answer)) == sorted(map(_point_id, raw(outcome.store, statement)))
        return None if same else f"Database.execute_query answered {outcome.answer!r}, not the method's rows"
    return None if final != "aggregate" and not isinstance(outcome.answer, dict) else f"rows answered by {final}()"


def _reads_past_the_handle(outcome: Outcome, raw: Raw) -> bool:
    """Whether ``Collection.query`` refuses the last statement because it
    reads another collection than the handle's (8.2.0 runs it)."""
    try:
        raw(outcome.store, outcome.calls[-1][1])
    except ValueError as exc:
        return "reads its own rows only" in str(exc)
    return False


def _point_id(row: Dict[str, Any]) -> Any:
    return row.get("id", row.get("node_id"))


def _error_problem(shape: str, outcome: Outcome, answers_aggregates: bool) -> Optional[str]:
    """Whether the error that ended a trail is an answer: the shape's own
    parse error at once, a plan method's refusal of a write at once (no
    remedy, nothing run), a binding's refusal of an aggregate it answers
    with points, or the engine's answer to the statement itself."""
    error, final = str(outcome.error), outcome.calls[-1][0]
    if _terminal(error):  # the statement as written, never one a remedy gave
        allowed = len(outcome.calls) == 1 and _ends_at_once(shape, outcome.calls[0][0], error)
    elif "answered the aggregate statement" in error:
        allowed = final in ("aggregate",) + SELECTS and not answers_aggregates
    else:
        allowed = ENGINE_ANSWERS.get(shape, "\0") in error
    return None if allowed else f"{type(outcome.error).__name__}: {error}"


def _ends_at_once(shape: str, start: str, error: str) -> bool:
    """Whether a refusal with no remedy is the right end: the shape does not
    parse, or it writes and a plan method was handed it."""
    if "does not parse" in error:
        return shape in UNPARSED
    return _kind_of(shape) == "write" and start in PLANS


def _kind_of(shape: str) -> str:
    """What ``shape`` asks for (:data:`SHAPES`, :data:`PARAM_SHAPES`)."""
    return {**SHAPES, **PARAM_SHAPES}[shape][0]


#: The bindings the shapes are followed on, each the installed one's parse
#: with other verdicts, so the cases are the same whatever wheel it is.
BINDINGS = {"names no collection": WithoutVerdicts, "lists collections": ListsOnly}
#: The shapes followed on each: the one that names no collection, and the
#: :class:`ListsOnly` double, which lists ``docs`` only, so it is not
#: handed a JOIN, which reads another collection, nor a ``_collection``
#: naming another one, whose remedy opens a store on it.
SHAPES_ON = {
    "names no collection": list(SHAPES) + list(PARAM_SHAPES),
    "lists collections": [name for name, (_kind, statement) in SHAPES.items() if " JOIN " not in statement]
    + [name for name, (_kind, _statement, named) in PARAM_SHAPES.items() if named == "docs"],
}
#: The remedies each binding gives. The first refuses a comment
#: before it classifies; the double refuses only what it cannot classify (an
#: edge arrow or a comment the lexer cannot read past, a glued ``SELECT``).
REACHED = {
    "names no collection": set(CHANGES) - {"unclassified"},
    "lists collections": {
        "another kind", "arrow", "explain", "explained elsewhere", "keywords run together", "not a read", "unclassified",
        "collection parameter",
    },
}


def follow_all(binding: str, follower: Follower, methods: Tuple[str, ...]) -> Dict[Tuple[str, str], Any]:
    """Every shape of ``binding`` followed from every method: the outcomes,
    or the ``AssertionError`` of a dead end, by ``(shape, method)``."""
    outcomes: Dict[Tuple[str, str], Any] = {}
    with ExitStack() as stack:
        stack.enter_context(parsed_as(BINDINGS[binding]))
        for shape in SHAPES_ON[binding]:
            for method in methods:
                outcomes[shape, method] = _followed(follower, shape, method)
    return outcomes


def _followed(follower: Follower, shape: str, method: str) -> Any:
    """``shape`` followed from ``method``: the outcomes, the
    ``AssertionError`` of a dead end, or ``None`` for a shape handed
    parameters and a method that takes none (it is never handed them)."""
    params = {statements.COLLECTION_PARAM: PARAM_SHAPES[shape][2]} if shape in PARAM_SHAPES else None
    if params and "params" not in inspect.signature(getattr(follower.store, method)).parameters:
        return None
    try:
        return follower.follow(method, {**SHAPES, **PARAM_SHAPES}[shape][1], params)
    except AssertionError as exc:  # a dead end: the remedy cannot be followed
        return exc


def problems(shape: str, outcomes: Dict[Tuple[str, str], Any], methods: Tuple[str, ...], **check: Any) -> List[str]:
    """Every way following ``shape`` from ``methods`` went wrong (``check``:
    the other arguments of :func:`problem`)."""
    found: List[str] = []
    for method in methods:
        followed = outcomes[shape, method]
        if followed is None:  # a method that takes no parameters is not handed them
            continue
        if isinstance(followed, AssertionError):
            found.append(f"{method}(): {followed}")
            continue
        found += [
            f"{method}() via {outcome.calls}: {wrong}"
            for outcome in followed
            for wrong in [problem(shape, method, outcome, **check)]
            if wrong
        ]
    return found
