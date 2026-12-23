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

from dataclasses import dataclass
from typing import Any, Callable, Iterator, List, Optional, Tuple

from velesdb_common._binding import load_binding
from velesdb_common.aggregates import is_aggregate_row
from velesdb_common.statement_engine import EngineRefusal, NotChecked, engine_is_aggregation, engine_read_collections
from velesdb_common.statement_lexer import (
    Token,
    first_mark,
    head,
    is_word,
    keyword_split,
    lex,
    opening_paren,
    opens_node,
    split_word,
    unquoted_place,
    tokens_before_mark,
    tokens_outside_comments,
    words,
)

READ = "read"
AGGREGATE = "aggregate"
WRITE = "write"
DDL = "ddl"
OTHER = "other"
#: A ``SELECT`` this binding cannot classify (no ``is_aggregation()``, and a
#: comment hides whether a column named like an aggregate is one): only
#: ``explain()``, which plans a statement and never reads its rows, admits
#: it (``classifies=False``).
UNCLASSIFIED = "unclassified"

# How the parser names an aggregate in ``ParsedStatement.columns``. A plain
# column may carry the same name, so the SELECT list is also read for the call.
_AGGREGATE_COLUMNS = frozenset({"Count", "Sum", "Avg", "Min", "Max"})
# A compound query's set operators: the parse names the first FROM only.
_SET_OPERATORS = ("UNION", "INTERSECT", "EXCEPT")
#: What runs a ``SELECT`` of points the own-collection fallback cannot
#: check, for a method whose rows ``Database.execute_query`` returns.
_THROUGH_ENGINE = "run the statement through Database.execute_query"
ENGINE_REMEDY = _THROUGH_ENGINE
#: What runs a statement that is no read at all (a write, the schema).
_RUN_ELSEWHERE = "run it through Database.execute_query"
#: Every change a refusal's remedy asks for, by what was refused: the one
#: table they are worded from (``{method}`` is the method that runs the
#: changed statement, filled by :class:`_Refused`). Each is one change, with
#: no alternative after it, that works on every released velesdb. A suite
#: that follows remedies as written reads this table, so a remedy it cannot
#: follow fails.
CHANGES = {
    "comment": "remove the {mark!r} comment",
    "arrow": "write the edge arrow '<--' as '<-[]-'",
    "set operation": "run each SELECT of the {operator} through {method}() on its own",
    "join": "drop the JOIN (a store reads its own collection only)",
    "subquery": "replace the subquery with the value it selects",
    "keywords run together": "put a space {side} {keyword} (`{first} {second}`)",
    "name": "quote it with backticks (`{word}`)",
    "name without a quoted form": "rename the {place} {word!r} so that it holds no VelesQL keyword (it has no quoted form)",
    "unclassified": "write it without the '--' comment",
    "explain": "{method}() adds the EXPLAIN itself, so pass the statement without EXPLAIN",
    "explained elsewhere": "pass the statement it explains to explain()",
    "another kind": "run it through {method}()",
    "not a read": _RUN_ELSEWHERE,
    "engine": ENGINE_REMEDY,
    "collection parameter": "drop the '_collection' parameter",
    "collection parameter naming another": (
        "open a store on {collection!r} and run the statement there, with {collection!r} as its collection"
        " and without the parameter"
    ),
}
#: Why a plan method refuses what is not a read, with no remedy: it plans
#: reads only, and the call that runs the statement would run it instead
#: of planning it.
NO_PLAN = "{method}() plans reads only: {what} is refused, not run"
#: What a plan method names for each statement that is not a read.
_UNPLANNED = {WRITE: "a write", DDL: "a schema change", OTHER: "a statement that is no read"}
#: The methods that answer with a plan.
_PLANS = frozenset({"explain", "explain_query"})
#: The methods whose rows ``Database.execute_query`` returns, for a
#: ``SELECT`` of points only: it answers an aggregate with points on velesdb
#: 8.2.0, and refuses a ``MATCH`` without a target collection.
_ENGINE_ROWS = frozenset({"query", "velesql"})
#: The statement kinds a read method runs, as its refusals name them.
SELECT_AND_MATCH = ("SELECT", "MATCH")
MATCH_ONLY = ("MATCH",)
SELECT_ONLY = ("SELECT",)
#: The query parameter that points a statement at another collection.
COLLECTION_PARAM = "_collection"

_NOT_A_READ = {
    WRITE: "writes",
    DDL: "changes the schema",
}
#: The method that runs a MATCH on every store.
_MATCHES_WITH = "match_query"
#: How the parse names a ``MATCH`` (:func:`_read_kind`).
_MATCH = "MATCH"

#: The keywords of every construct whose collections the parse does not name.
#: The grammar matches a keyword without a word boundary (``UNIONSELECT`` is
#: ``UNION`` then ``SELECT``, ``DESCUNION`` is ``DESC`` then ``UNION``), so a
#: bare word holding one anywhere may be that construct.
_READING_KEYWORDS = ("SELECT", "UNION", "INTERSECT", "EXCEPT", "JOIN")


@dataclass(frozen=True)
class Statement:
    """A parsed statement: what it does, the collection it names, and
    whether it has a ``GROUP BY`` (an aggregate without one has one row)."""

    kind: str
    collection: Optional[str]
    grouped: bool = False


def _statement(
    query_str: str, tokens: Optional[List[Token]], parsed: Any, classifies: Optional[Tuple[str, str]] = ("", "query")
) -> Statement:
    """The statement, classified. ``classifies`` names the method that runs
    it and its ``selects_with``: a ``SELECT`` that cannot be classified is
    refused, its remedy worded for them; ``None`` (``explain()``) admits it."""
    kind = _kind(query_str, tokens, parsed)
    if kind == UNCLASSIFIED and classifies is not None:
        raise _unclassifiable(query_str, parsed, *classifies)
    return Statement(kind=kind, collection=parsed.collection_name, grouped=bool(parsed.has_group_by()))


def _parse(query_str: str) -> Any:
    velesdb = load_binding()
    try:
        return velesdb.VelesQL.parse(query_str)
    except velesdb.VelesQLSyntaxError as exc:
        raise NotChecked(f"the statement does not parse: {exc}") from exc


def _tokens_if_any(query_str: str) -> Optional[List[Token]]:
    """The tokens, or ``None`` when the lexer cannot read the statement.

    Where they only classify a statement the engine parsed (never decide
    its collections), a statement the lexer cannot read is classified from
    the parse alone, where the parse alone can tell, and refused where it
    cannot (:func:`_calls_an_aggregate`).
    """
    try:
        return lex(query_str)
    except ValueError:
        return None


@dataclass(frozen=True)
class _Refused:
    """What a fallback refusal is keyed by: the method, the kind of the
    statement its change asks for, and the method that runs that one."""

    method: str
    kind: str
    selects_with: str

    def engine_answers(self) -> bool:
        """Whether ``Database.execute_query`` returns this method's rows."""
        return self.kind == READ and self.method in _ENGINE_ROWS

    def change(self, change: str) -> str:
        """``change`` (``{method}`` filled), naming the method that runs the
        changed statement when it is not this one: ``aggregate()`` for an
        aggregate handed to ``query()``, ``query()`` for points handed to
        ``aggregate()``."""
        target = self.method
        if self.kind == AGGREGATE and self.method in _ENGINE_ROWS:
            target = "aggregate"
        elif self.kind == READ and self.method == "aggregate":
            target = self.selects_with
        text = change.format(method=target)
        if target != self.method and f"{target}()" not in text:
            text = f"{text} and run it through {target}()"
        return text

    def remedy(self, change: str, *, engine: bool = True, otherwise: str = "") -> str:
        """The one remedy of a refusal, one change with no alternative after
        it: ``Database.execute_query`` where it returns the same rows
        (``engine`` and :meth:`engine_answers`), else the change to make to
        the statement, else ``otherwise`` (the reinstall of a binding whose
        own answer was malformed), else none (``""``)."""
        if engine and self.engine_answers():
            return _THROUGH_ENGINE
        return (self.change(change) if change else "") or otherwise


def _refused(method: str, changed: str, parsed: Any, selects_with: str, tokens: Optional[List[Token]] = None) -> _Refused:
    """The key of a refusal whose change gives ``changed``.

    Its kind is read from ``changed`` with its comments removed, which is
    the statement the change asks for: ``MATCH``, or the ``SELECT``'s kind
    (:data:`UNCLASSIFIED` where even that cannot tell).
    """
    if parsed.is_match():
        return _Refused(method, _MATCH, selects_with)
    try:
        kind = _kind(changed, tokens or tokens_outside_comments(changed), parsed)
    except NotChecked:
        kind = UNCLASSIFIED
    return _Refused(method, kind, selects_with)


def _is_arrow(query_str: str, offset: int) -> bool:
    """Whether the ``--`` at ``offset`` ends an edge arrow: a ``<`` directly
    before it that follows the ``)`` of a node pattern (:func:`opens_node`)."""
    before = tokens_before_mark(query_str)
    return (
        query_str[offset - 1:offset] == "<"
        and before[-2:] == [Token("symbol", ")"), Token("symbol", "<")]
        and opens_node(before, opening_paren(before, len(before) - 2))
    )


def _refuse_unread_text(
    opening: str, method: str, query_str: str, collection_name: str, parsed: Any, selects_with: str
) -> None:
    """Refuse a ``--`` or ``/*`` outside a literal or a quoted name."""
    marked = first_mark(query_str)
    if marked is None:
        return
    offset, mark = marked
    if mark == "--" and _is_arrow(query_str, offset):
        changed = f"{query_str[:offset]}-[]-{query_str[offset + 2:]}"
        remedy = _refused(method, changed, parsed, selects_with).remedy(CHANGES["arrow"], engine=False)
    else:
        remedy = _refused(method, query_str, parsed, selects_with).remedy(CHANGES["comment"].format(mark=mark))
    raise ValueError(
        f"{opening} on this store's collection {collection_name!r}, and the "
        f"statement holds {mark!r} at offset {offset}. This velesdb cannot name the "
        "collections a statement reads, and the check that stands in for it does not "
        "read comments, so it refuses '--' and '/*' outside a literal or a quoted name "
        f"(a comment, or an edge arrow such as '<--'): {remedy}"
    )


def _select_list(tokens: List[Token]) -> List[Token]:
    """The tokens between the first ``SELECT`` and its ``FROM``."""
    start = next((index for index, token in enumerate(tokens) if is_word(token, "SELECT")), None)
    if start is None:
        return []
    listed: List[Token] = []
    depth = 0
    for token in tokens[start + 1:]:
        if depth == 0 and is_word(token, "FROM"):
            break
        if token.kind == "symbol":
            depth += (token.text == "(") - (token.text == ")")
        listed.append(token)
    return listed


def _calls_an_aggregate(tokens: Optional[List[Token]], columns: List[str]) -> Optional[bool]:
    """Whether a column the parser names like an aggregate is one, called.

    The parser names ``COUNT(*)`` and a plain column ``Count`` alike, so
    only the tokens tell them apart; ``None`` when there are none to read
    and a column is named like an aggregate: it cannot tell.
    """
    names = {name.upper() for name in _AGGREGATE_COLUMNS.intersection(columns)}
    if tokens is None:
        return None if names else False
    listed = _select_list(tokens)
    if names and not listed:
        return None  # no SELECT word in the tokens (``SELECTCOUNT(*)``): they cannot tell
    return _calls_one_of(listed, names)


def _calls_one_of(listed: List[Token], names: set) -> bool:
    """Whether a word of ``names`` is called (followed by ``(``) in ``listed``."""
    return any(
        token.kind == "word" and token.text.upper() in names and after.text == "("
        for token, after in zip(listed, listed[1:])
    )


def _unclassifiable(query_str: str, parsed: Any, method: str, selects_with: str) -> NotChecked:
    """Why a ``SELECT`` naming a column like an aggregate cannot be classified,
    and the change that lets it be, worded by :class:`_Refused`: a ``SELECT``
    run together with the next word, or a ``--`` the lexer cannot read
    (:func:`_unread_mark`)."""
    named = sorted(_AGGREGATE_COLUMNS.intersection(parsed.columns))[0]
    tokens = _tokens_if_any(query_str)
    glued = _glued_head(tokens) if tokens is not None else None
    if glued is None:
        why, change, changed = _unread_mark(query_str)
    else:
        word = tokens[glued].text
        why = f"its SELECT is run together with the word after it ({word!r}), so its select list cannot be read"
        change, changed = _spaced(word, len("SELECT"), "SELECT"), split_word(tokens, glued, len("SELECT"))
    refused = _refused(method, query_str, parsed, selects_with, changed)
    return NotChecked(
        f"the statement selects {named!r}, which the parser names alike for an aggregate call "
        f"and for a column, and {why}, so it cannot be classified: {refused.change(change)}"
    )


def _unread_mark(query_str: str) -> Tuple[str, str, Optional[List[Token]]]:
    """Why the lexer cannot read a statement, the change that lets it, and
    the tokens of the changed statement: an edge arrow is rewritten as one
    (removing it as a comment breaks the ``MATCH``), a comment removed."""
    marked = first_mark(query_str)
    if marked is not None and marked[1] == "--" and _is_arrow(query_str, marked[0]):
        offset = marked[0]
        changed = _tokens_if_any(f"{query_str[:offset]}-[]-{query_str[offset + 2:]}")
        return "its edge arrow '<--' keeps the lexer from reading it to tell which", CHANGES["arrow"], changed
    return "its '--' keeps the lexer from reading it to tell which", CHANGES["unclassified"], None


def _glued_head(tokens: List[Token]) -> Optional[int]:
    """The index of the statement's head word when it is ``SELECT`` run together with more."""
    start = head(tokens)
    word = tokens[start].text.upper() if start < len(tokens) else ""
    return start if word.startswith("SELECT") and word != "SELECT" else None


def _kind(query_str: str, tokens: Optional[List[Token]], parsed: Any) -> str:
    """What a statement does (:data:`UNCLASSIFIED` where a ``SELECT`` cannot be told)."""
    read = _read_kind(parsed)
    if read != "SELECT":
        return {"MATCH": READ}.get(read, read)
    return {True: AGGREGATE, False: READ, None: UNCLASSIFIED}[_aggregates(query_str, tokens, parsed)]


def _read_kind(parsed: Any) -> str:
    """What the parse says a statement is: ``SELECT``, ``MATCH``, or its kind."""
    if parsed.is_ddl():
        return DDL
    if parsed.is_dml():
        return WRITE
    if parsed.is_match():
        return _MATCH
    return "SELECT" if parsed.is_select() else OTHER


def _aggregates(query_str: str, tokens: Optional[List[Token]], parsed: Any) -> Optional[bool]:
    """Whether a ``SELECT`` aggregates: the engine's verdict where it gives one.

    Without it (:func:`engine_is_aggregation`), the engine's own rule is
    applied with the parse's predicates: a ``GROUP BY`` over a vector
    search (``has_vector_search()``) groups its scored points and is a
    read; any other ``GROUP BY`` aggregates; and a column the parser names
    like an aggregate is read from the tokens, lexed only then. ``None``
    when a ``--`` keeps the lexer from telling.
    """
    verdict = engine_is_aggregation(parsed)
    if verdict is not None:
        return verdict
    if parsed.has_group_by():
        return not (list(parsed.group_by) and parsed.has_vector_search())
    if not _AGGREGATE_COLUMNS.intersection(parsed.columns):
        return False
    return _calls_an_aggregate(tokens if tokens is not None else _tokens_if_any(query_str), parsed.columns)


def _selects_edges(tokens: List[Token]) -> bool:
    """Whether the statement's head is ``SELECT EDGES``, however it is spelled.

    Its keywords have no word boundary (``SELECTEDGES``, ``SELECT
    EDGESFROM``), and ``LET`` clauses may come first.
    """
    start = head(tokens)
    spelled = "".join(token.text.upper() for token in tokens[start:start + 2] if token.kind == "word")
    return spelled.startswith("SELECTEDGES")


def classify(query_str: str) -> Statement:
    """Parse ``query_str`` and say what it does.

    Returns:
        A :class:`Statement`: ``kind`` is :data:`READ` (a ``SELECT`` of
        points, a ``GROUP BY`` over a vector search, a ``MATCH``),
        :data:`AGGREGATE` (``COUNT``, ``SUM``, ``AVG``, ``MIN``, ``MAX`` or
        any other ``GROUP BY``), :data:`WRITE` (``INSERT``, ``UPDATE``,
        ``DELETE``, edges included), :data:`DDL` or :data:`OTHER`
        (``SHOW``, ``DESCRIBE``, ``EXPLAIN``, ``FLUSH``, ``TRAIN``);
        ``collection`` is the name the statement gives, or ``None`` when
        it names none.

    An aggregate is told from a read by the binding's parse where it can
    say (``is_aggregation()``, :func:`engine_is_aggregation`); the
    statement is not lexed then. Otherwise the engine's rule is applied
    with the parse's predicates (``has_group_by()``, ``group_by``,
    ``has_vector_search()``), and a column the parser names like an
    aggregate (``COUNT(*)`` and a column ``Count`` are both ``Count``) is
    read from the statement's tokens.

    Raises:
        ValueError: the statement does not parse (carrying the engine's
            message); the binding's ``is_aggregation`` is not a method
            answering ``True`` or ``False``; or, without it, the statement
            selects a column named like an aggregate that its tokens cannot
            tell (a ``--`` outside a literal, a ``SELECT`` run together with
            the word after it), so it cannot be classified: the message
            names which, and the change that lets it be.
    """
    return _statement(query_str, None, _parse(query_str))


def _explains(tokens: List[Token]) -> bool:
    """Whether the statement is an ``EXPLAIN`` (glued or not, past any ``LET``)."""
    start = head(tokens)
    return start < len(tokens) and tokens[start].kind == "word" and tokens[start].text.upper().startswith("EXPLAIN")


def _runs(method: str, runs: Tuple[str, ...]) -> str:
    """How a refusal opens: ``query() runs SELECT and MATCH statements``."""
    return f"{method}() runs {' and '.join(runs)} statements"


def _opening(method: str, runs: Optional[Tuple[str, ...]]) -> str:
    """:func:`_runs`, or ``search() runs`` for a method that runs no statement."""
    return _runs(method, runs) if runs else f"{method}() runs"


def _refuse_by_head(opening: str, method: str, query_str: str, parsed: Any) -> None:
    """Refuse, by name, a ``SELECT EDGES`` and an ``EXPLAIN``.

    Only a statement the parse calls neither a ``SELECT`` nor a ``MATCH``
    can be one, and it is refused whatever its head: the head only names
    the refusal, read from the tokens before any comment.
    """
    if parsed.is_select() or parsed.is_match():
        return
    tokens = tokens_before_mark(query_str)
    if _selects_edges(tokens):
        raise ValueError(
            f"{opening} on the store's points, and SELECT EDGES is not supported here: "
            "it reads edges, which this method does not return"
        )
    if _explains(tokens):
        remedy = (
            CHANGES["explain"].format(method=method)
            if method in ("explain", "explain_query")
            else CHANGES["explained elsewhere"]
        )
        raise ValueError(f"{opening} only, and this one is an EXPLAIN: {remedy}")


def _refuse_by_kind(opening: str, method: str, runs: Tuple[str, ...], selects_with: str, parsed: Any) -> None:
    """Refuse a statement that is not one of the kinds ``runs``, by name.

    A plan method refuses what is not a read with no remedy (:data:`NO_PLAN`):
    ``Database.execute_query`` would run it instead of planning it.
    """
    kind = _read_kind(parsed)
    if method in _PLANS and kind in _UNPLANNED:
        why = _NOT_A_READ.get(kind, f"is not a {' or a '.join(runs)}")
        raise ValueError(f"{opening} only, and this one {why}: {NO_PLAN.format(method=method, what=_UNPLANNED[kind])}")
    if kind in _NOT_A_READ:
        raise ValueError(f"{opening} only, and this one {_NOT_A_READ[kind]}: {CHANGES['not a read']}")
    if kind == OTHER:
        raise ValueError(f"{opening} only, and this one is not a {' or a '.join(runs)}: {CHANGES['not a read']}")
    if kind not in runs:
        elsewhere = _MATCHES_WITH if kind == "MATCH" else selects_with
        raise ValueError(f"{opening} only, and this one is a {kind}: {CHANGES['another kind'].format(method=elsewhere)}")


def admit_read_statement(
    method: str,
    query_str: str,
    collection_name: str,
    params: Optional[dict] = None,
    *,
    runs: Tuple[str, ...],
    selects_with: str = "query",
    classifies: bool = True,
) -> Statement:
    """Classify ``query_str`` and refuse what ``method`` must not run.

    Every refusal opens with the method and the kinds it runs
    (``query() runs SELECT and MATCH statements``), then says why.

    Args:
        method: The public method's name, for the message.
        query_str: The caller's statement.
        collection_name: The store's collection.
        params: The statement's parameters, if any.
        runs: The kinds ``method`` runs, which every refusal names:
            :data:`SELECT_AND_MATCH`, :data:`MATCH_ONLY` or
            :data:`SELECT_ONLY`.
        selects_with: The store's method that runs a ``SELECT``
            (``query`` for LangChain, ``velesql`` for LlamaIndex), named
            when ``method`` is handed one it does not run.
        classifies: ``False`` for ``explain()``, which plans a statement
            and never reads its rows: a ``SELECT`` this binding cannot
            classify is then :data:`UNCLASSIFIED` instead of refused. Every
            method that runs a statement classifies it first.

    Raises:
        ValueError: the statement does not parse, is a ``SELECT EDGES``
            (it reads edges, which no such method returns) or an
            ``EXPLAIN`` (named: ``explain()`` adds its own), writes, changes
            the schema, is not one of ``runs`` (a read of the other kind is
            named, with the method that runs it), may read another
            collection than ``collection_name`` (:func:`admit_collections`),
            cannot be classified (``classifies`` only; :func:`classify`), or
            ``params`` holds ``_collection``.
    """
    opening = _runs(method, runs)
    try:
        parsed = _parse(query_str)
        _refuse_by_head(opening, method, query_str, parsed)
        _refuse_by_kind(opening, method, runs, selects_with, parsed)
        tokens = _admit(opening, method, query_str, collection_name, parsed, selects_with)
        statement = _statement(query_str, tokens, parsed, (method, selects_with) if classifies else None)
    except NotChecked as exc:
        raise ValueError(f"{opening}, and {exc}") from exc
    refuse_collection_param(method, params, collection_name, runs=runs)
    return statement


def admit_collections(
    method: str, query_str: str, collection_name: str, *, runs: Optional[Tuple[str, ...]] = None
) -> None:
    """Refuse a statement that may read another collection than ``collection_name``.

    Where the binding's parse names the collections a statement reads
    (:func:`engine_read_collections`), that list is the one verdict: every
    collection it names must be ``collection_name``. Otherwise the fallback
    below decides.

    The fallback does not read comments: a ``--`` or ``/*`` outside a
    literal or a quoted name (a comment, or an edge arrow such as ``<--``)
    is refused before anything else; inside one it is text, as the grammar
    reads it. Then the statement's tokens (:func:`lex`) are read, never its
    text: a word in a literal or a quoted name is not a clause. Fails
    closed: the parse names a statement's first ``FROM`` only, on every
    binding, so every construct that can name another collection is
    refused by name, whatever it names — a ``UNION``, ``INTERSECT`` or
    ``EXCEPT``, a ``JOIN`` (in the tokens, or reported by the parse's
    ``has_joins()`` or ``join_count``), and a subquery (any ``SELECT`` past
    the statement's own). A ``MATCH`` node annotation (``(a@name)``) is
    admitted when it names the store's collection. The grammar matches its
    keywords without a word boundary (``UNIONSELECT`` is ``UNION`` then
    ``SELECT``), so a bare word holding one of those keywords is refused as
    well, with the one change its place calls for: a space between
    keywords run together (``SELECTCOUNT(*)``, ``DESCUNION``), backticks
    for a column, property or ``AS`` alias name, and a rename where the
    grammar has no quoted form (a label, a relationship type, a node alias,
    an ``@collection``, a ``similarity()`` field). Each refusal's remedy is worded by
    :class:`_Refused`, keyed by the method, the kind of the statement its
    change asks for, and what was refused.

    Raises:
        ValueError: naming the store's collection and what was refused,
            opening with the method and ``runs`` when given.
    """
    opening = _opening(method, runs)
    try:
        _admit(opening, method, query_str, collection_name, _parse(query_str))
    except NotChecked as exc:
        raise ValueError(f"{opening}, and {exc}") from exc


def _admit(
    opening: str, method: str, query_str: str, collection_name: str, parsed: Any, selects_with: str = "query"
) -> Optional[List[Token]]:
    """One own-collection verdict; the tokens when the fallback lexed them.

    With the engine's list (:func:`engine_read_collections`), that list is
    the only verdict, and the statement is not lexed here (``None``).
    Without it the fallback decides, and it does not read comments: a
    ``--`` or ``/*`` outside a literal is refused before it lexes.
    """
    require_own_collection("", parsed.collection_name, collection_name, "the statement", opening=opening)
    try:
        reads = engine_read_collections(parsed)
    except EngineRefusal as refusal:
        remedy = _refused(method, query_str, parsed, selects_with).remedy("", otherwise=refusal.reinstall)
        raise NotChecked(f"{refusal.problem}: {remedy}") from refusal
    if reads is not None:
        for named in reads:
            require_own_collection(
                "", named, collection_name, "the statement, as the engine reads it,", opening=opening
            )
        return None
    _refuse_unread_text(opening, method, query_str, collection_name, parsed, selects_with)
    tokens = lex(query_str)
    _admit_by_fallback(
        opening, tokens, parsed, collection_name, lambda changed: _refused(method, query_str, parsed, selects_with, changed)
    )
    return tokens


def _admit_by_fallback(
    opening: str, tokens: List[Token], parsed: Any, collection_name: str, refused: Callable[[List[Token]], _Refused]
) -> None:
    """The fail-closed rule from the statement's tokens, for a binding that
    cannot say; ``refused`` keys a refusal by the tokens its change gives."""
    for named in _annotations(tokens):
        require_own_collection("", named, collection_name, "a MATCH node annotation", opening=opening)
    _refuse_glued_keyword(opening, tokens, collection_name, refused)
    found = _unchecked_construct(tokens, parsed)
    if found is not None:
        construct, change = found
        remedy = refused(tokens).remedy(change)
        raise ValueError(
            f"{opening} on this store's collection {collection_name!r}, and "
            f"{construct} may read a collection the statement's parse does not name, "
            f"so it cannot be checked: {remedy}"
        )


def _glued_keyword(text: str) -> Optional[str]:
    """The first keyword of :data:`_READING_KEYWORDS` a longer bare word holds."""
    upper = text.upper()
    held = [(upper.find(keyword), keyword) for keyword in _READING_KEYWORDS if keyword in upper]
    if not held or upper in _READING_KEYWORDS:
        return None
    return min(held)[1]


def _refuse_glued_keyword(
    opening: str, tokens: List[Token], collection_name: str, refused: Callable[[List[Token]], _Refused]
) -> None:
    """Refuse a bare word the grammar may read as a keyword and more, with
    the change its place calls for (:func:`_glued_change`)."""
    for index, token in enumerate(tokens):
        keyword = _glued_keyword(token.text) if token.kind == "word" else None
        if keyword is not None:
            change, changed, engine = _glued_change(tokens, index, keyword)
            raise ValueError(
                f"{opening} on this store's collection {collection_name!r}, and "
                f"the word {token.text!r} holds {keyword}, which VelesQL reads as a "
                "keyword even inside a word, so the statement may read a collection "
                f"its parse does not name and cannot be checked: {_glued_remedy(refused(changed), change, engine)}"
            )


def _glued_remedy(refused: _Refused, change: str, engine: Optional[bool]) -> str:
    """A space is the whole fix (``engine`` ``None``); a quote or a rename
    is one, and a velesdb that names what a statement reads another."""
    return refused.change(change) if engine is None else refused.remedy(change, engine=engine)


def _glued_change(tokens: List[Token], index: int, keyword: str) -> Tuple[str, List[Token], Optional[bool]]:
    """The change for the word at ``index`` holding ``keyword``, the tokens
    it gives, and whether the engine may run it instead (``None``: the
    change is the fix). A word in a place without a quoted form is renamed
    (the engine may run a ``SELECT`` of points); keywords run together take
    a space (:func:`keyword_split`); any other word is a name, quoted with
    backticks."""
    word = tokens[index].text
    unquoted = unquoted_place(tokens, index)
    if unquoted is not None:
        change = CHANGES["name without a quoted form"].format(place=unquoted, word=word)
        return change, tokens, True
    at = keyword_split(tokens, index, keyword)
    if at is not None:
        return _spaced(word, at, keyword), split_word(tokens, index, at), None
    return CHANGES["name"].format(word=word), tokens, False


def _spaced(word: str, at: int, keyword: str) -> str:
    """The change that splits WORD at AT: a space after KEYWORD, or before it."""
    side = "after" if word[:at].upper() == keyword else "before"
    return CHANGES["keywords run together"].format(side=side, keyword=keyword, first=word[:at], second=word[at:])


def _annotations(tokens: List[Token]) -> Iterator[str]:
    """The collection each ``@`` annotation names; ``""`` for an unreadable one."""
    for at, named in zip(tokens, tokens[1:]):
        if at.kind == "symbol" and at.text == "@":
            yield named.text if named.kind == "word" else ""


def _engine_joins(parsed: Any) -> bool:
    """Whether the binding's parse reports a ``JOIN`` (``has_joins()``, ``join_count``)."""
    has_joins = getattr(parsed, "has_joins", None)
    return bool(getattr(parsed, "join_count", 0)) or (callable(has_joins) and bool(has_joins()))


def _unchecked_construct(tokens: List[Token], parsed: Any) -> Optional[Tuple[str, str]]:
    """The first construct whose collections the parse does not name, and
    the change to the statement that leaves it out (``{method}`` to fill)."""
    spelled = words(tokens)
    for operator in _SET_OPERATORS:
        if operator in spelled:
            return f"a {operator}", CHANGES["set operation"].format(operator=operator, method="{method}")
    if "JOIN" in spelled or _engine_joins(parsed):
        return "a JOIN", CHANGES["join"]
    own_selects = 0 if parsed.is_match() else 1
    if spelled.count("SELECT") > own_selects:
        return "a subquery (a SELECT inside the statement)", CHANGES["subquery"]
    return None


def refuse_collection_param(
    method: str, params: Optional[dict], collection_name: str, *, runs: Optional[Tuple[str, ...]] = None
) -> None:
    """Refuse the ``_collection`` parameter: a store's statement reads the
    store's own collection, whatever its kind, and ``_collection`` never
    changes it. The one change that keeps what was asked is chosen by the
    name it holds: another collection's, so open a store on that one and
    run the statement there; this store's own (or no name), so drop it.

    Raises:
        ValueError: ``params`` holds ``_collection``, whatever it names;
            the message opens with the method and ``runs`` when given.
    """
    if not params or COLLECTION_PARAM not in params:
        return
    named = params[COLLECTION_PARAM]
    if isinstance(named, str) and named and named != collection_name:
        change = CHANGES["collection parameter naming another"].format(collection=named)
    else:
        change = CHANGES["collection parameter"]
    raise ValueError(
        f"{_opening(method, runs)} on this store's collection {collection_name!r}, and the parameters hold "
        f"{COLLECTION_PARAM!r} ({named!r}), which never changes it (a store's statement reads the store's own "
        f"collection): {change}"
    )


def require_own_collection(
    method: str,
    named: Optional[str],
    collection_name: str,
    what: str = "collection",
    *,
    runs: Optional[Tuple[str, ...]] = None,
    opening: Optional[str] = None,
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
        runs: The statement kinds ``method`` runs, if it runs statements:
            the message then opens with them, as every refusal of
            :func:`admit_read_statement` does.
        opening: The message's opening, when the caller has built it.

    Raises:
        ValueError: naming both collections.
    """
    if named is not None and named != collection_name:
        raise ValueError(
            f"{opening or _opening(method, runs)} on this store's collection {collection_name!r}, and "
            f"{what} names {named!r}: open a store on that collection to read it"
        )


def run_read_statement(
    collection: Any,
    collection_name: str,
    query_str: str,
    params: Optional[dict],
    *,
    method: str,
    runs: Tuple[str, ...],
    selects_with: str = "query",
) -> Tuple[str, List[dict]]:
    """Admit a read statement (:func:`admit_read_statement`), run it on
    ``collection`` (:func:`run_admitted_statement`) and return its kind and rows."""
    statement = admit_read_statement(method, query_str, collection_name, params, runs=runs, selects_with=selects_with)
    return statement.kind, run_admitted_statement(collection, statement, query_str, params, method=method)


def run_admitted_statement(
    collection: Any, statement: Statement, query_str: str, params: Optional[dict], *, method: str
) -> List[dict]:
    """Run a statement :func:`admit_read_statement` admitted and return its rows.

    The one path of the adapters' ``query()`` / ``velesql()`` /
    ``aggregate()`` to the engine, taken once the statement is admitted:
    a statement the store never runs is refused before its collection is
    looked up.

    Returns:
        Point rows for a :data:`READ`, the aggregate's rows of values for
        an :data:`AGGREGATE`.

    Raises:
        ValueError: the statement is :data:`UNCLASSIFIED`, which only
            ``explain()`` admits (it plans, and never runs, a statement):
            what it returns cannot be told, so it is not run.
        RuntimeError: the statement is an aggregate and the installed
            ``velesdb`` answered it with points, or answered an aggregate
            without ``GROUP BY`` with no row (it always has exactly one:
            ``COUNT(*)`` over no point is 0) — a wheel older than the
            aggregate routing of ``Collection.query``, such as 8.2.0. That
            is not an aggregate's answer, so nothing is returned.
    """
    if statement.kind == UNCLASSIFIED:
        raise ValueError(
            f"{method}() runs a statement once it is classified, and this one is "
            f"{UNCLASSIFIED}: whether it aggregates cannot be told, so it is not run "
            "(only explain() admits it, and plans it without running it)"
        )
    rows = collection.query(query_str, params)
    if statement.kind == AGGREGATE:
        _refuse_unanswered_aggregate(method, statement, rows)
    return rows


def _refuse_unanswered_aggregate(method: str, statement: Statement, rows: List[dict]) -> None:
    if not all(is_aggregate_row(row) for row in rows):
        answered = "with points instead of the aggregate's rows"
    elif not rows and not statement.grouped:
        answered = "with no row, and an aggregate without GROUP BY always has exactly one"
    else:
        return
    version = getattr(load_binding(), "__version__", "unknown")
    raise RuntimeError(
        f"velesdb {version} answered the aggregate statement {answered}: "
        f"{method}() cannot return the values with this wheel. Upgrade velesdb "
        "to a release after 8.2.0."
    )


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
    "CHANGES",
    "COLLECTION_PARAM",
    "ENGINE_REMEDY",
    "NO_PLAN",
    "MATCH_ONLY",
    "SELECT_AND_MATCH",
    "SELECT_ONLY",
    "Statement",
    "Token",
    "admit_collections",
    "admit_read_statement",
    "UNCLASSIFIED",
    "classify",
    "engine_is_aggregation",
    "engine_read_collections",
    "lex",
    "quote_column",
    "quote_identifier",
    "refuse_collection_param",
    "require_own_collection",
    "run_admitted_statement",
    "run_read_statement",
]
