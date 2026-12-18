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

import inspect
import re
from dataclasses import dataclass
from typing import Any, Iterator, List, Optional, Tuple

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
# A compound query's set operators: the parse names the first FROM only.
_SET_OPERATORS = ("UNION", "INTERSECT", "EXCEPT")
#: What runs a statement the own-collection fallback cannot check.
ENGINE_REMEDY = (
    "run the statement through Database.execute_query, or use a velesdb whose "
    "ParsedStatement has read_collections()"
)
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
#: Where a read of a kind the method does not run goes instead.
_ELSEWHERE = {"SELECT": "query() or velesql(), whichever this store has", "MATCH": "match_query()"}

# VelesQL's quoting forms (the engine's ``grammar.pest``): a ``'...'``
# literal with ``''`` for a quote, a ``"..."`` name with ``""`` for one, a
# backtick-quoted name, and a ``$name`` parameter. The lexer reads no
# comment, and no context-free one could: the grammar reads ``--`` as a
# comment in one place and as part of an edge arrow (``<--``) inside a graph
# pattern in another. So :func:`lex` refuses a text holding ``--`` or ``/*``,
# and it serves only where comments never reach it: the own-collection
# fallback refuses those marks by name before it lexes, and classification
# lexes only on a binding without the engine's aggregation verdict
# (:func:`engine_has_aggregation`). No alternative can match one text two
# ways, so a scan is linear in the statement's length.
_TOKEN = re.compile(
    r"""
    (?P<space>\s+)
    |(?P<string>'(?:[^']|'')*')
    |(?P<quoted>"(?:[^"]|"")*")
    |(?P<backticked>`[^`]*`)
    |(?P<parameter>\$[A-Za-z_][A-Za-z0-9_]*)
    |(?P<word>[A-Za-z_][A-Za-z0-9_]*)
    |(?P<number>[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)
    |(?P<symbol>[^'"`])
    """,
    re.VERBOSE | re.DOTALL,
)
_SKIPPED = frozenset({"space"})
_OPENED = {"'": "literal", '"': "quoted name", "`": "quoted name"}
#: The keywords of every construct whose collections the parse does not name.
#: The grammar matches a keyword without a word boundary (``UNIONSELECT`` is
#: ``UNION`` then ``SELECT``, ``DESCUNION`` is ``DESC`` then ``UNION``), so a
#: bare word holding one anywhere may be that construct.
_READING_KEYWORDS = ("SELECT", "UNION", "INTERSECT", "EXCEPT", "JOIN")


@dataclass(frozen=True)
class Token:
    """One VelesQL token.

    ``kind`` is ``word`` (a keyword or a bare name, as written), ``name``
    (a quoted name, unquoted), ``string`` (a literal's value),
    ``parameter`` (without its ``$``), ``number`` or ``symbol``.
    """

    kind: str
    text: str


@dataclass(frozen=True)
class Statement:
    """A parsed statement: what it does, the collection it names, and
    whether it has a ``GROUP BY`` (an aggregate without one has one row)."""

    kind: str
    collection: Optional[str]
    grouped: bool = False


def _statement(query_str: str, tokens: Optional[List[Token]], parsed: Any) -> Statement:
    return Statement(
        kind=_kind(query_str, tokens, parsed),
        collection=parsed.collection_name,
        grouped=bool(parsed.has_group_by()),
    )


def _token(found: "re.Match[str]") -> Optional[Token]:
    kind, text = found.lastgroup or "symbol", found.group()
    if kind in _SKIPPED:
        return None
    if kind == "string":
        return Token("string", text[1:-1].replace("''", "'"))
    if kind == "quoted":
        return Token("name", text[1:-1].replace('""', '"'))
    if kind == "backticked":
        return Token("name", text[1:-1])
    if kind == "parameter":
        return Token("parameter", text[1:])
    return Token(kind, text)


def lex(query_str: str) -> List[Token]:
    """Split ``query_str`` into VelesQL tokens: words, quoted names, literals.

    Every own-collection check of the fallback reads these tokens, so a
    word inside a literal or a quoted name is never taken for a clause.
    Whitespace is skipped. The lexer reads no comment: the grammar reads
    ``--`` as a comment or as part of an edge arrow (``<--``) depending on
    where it stands, which no scan of the text can tell, so a text holding
    ``--`` or ``/*`` is refused wherever they stand.

    Raises:
        ValueError: the text holds ``--`` or ``/*``, or a literal or a
            quoted name is not closed.
    """
    marked = _first_mark(query_str)
    if marked is not None:
        raise ValueError(
            f"the statement holds {marked[1]!r} at offset {marked[0]}, which the lexer "
            "does not read (a comment, or part of an edge arrow such as '<--'), so it "
            "cannot be checked"
        )
    tokens: List[Token] = []
    position = 0
    while position < len(query_str):
        found = _TOKEN.match(query_str, position)
        if found is None:
            opened = _OPENED.get(query_str[position], "construct")
            raise ValueError(
                f"the statement has an unterminated {opened} at offset {position}, "
                "so it cannot be checked"
            )
        token = _token(found)
        if token is not None:
            tokens.append(token)
        position = found.end()
    return tokens


def _is(token: Token, word: str) -> bool:
    return token.kind == "word" and token.text.upper() == word


def _words(tokens: List[Token]) -> List[str]:
    return [token.text.upper() for token in tokens if token.kind == "word"]


def _parse(query_str: str) -> Any:
    velesdb = load_binding()
    try:
        return velesdb.VelesQL.parse(query_str)
    except velesdb.VelesQLSyntaxError as exc:
        raise ValueError(str(exc)) from exc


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


def _admission(
    method: str, query_str: str, collection_name: str
) -> Tuple[Any, Optional[List[str]], Optional[List[Token]]]:
    """The parse, the engine's list of read collections (if any), and the tokens.

    With the engine's list, that list is the only own-collection verdict,
    and the statement is not lexed here (``None``): it is lexed later only
    where it must be classified or a refusal named and the engine cannot
    say. Without it the fallback decides, and it does not read comments: a
    statement holding ``--`` or ``/*`` is refused before it is lexed
    (:func:`_refuse_unread_text`), and an unreadable one is refused.
    """
    parsed = _parse(query_str)
    reads = engine_read_collections(parsed)
    if reads is not None:
        return parsed, reads, None
    _refuse_unread_text(method, query_str, collection_name)
    return parsed, None, lex(query_str)


#: What the fallback does not read: a ``--`` comment (an edge arrow such as
#: ``<--`` starts with one too) and a ``/*``.
_UNREAD_MARKS = ("--", "/*")


def _first_mark(query_str: str) -> Optional[Tuple[int, str]]:
    """The offset and text of the first ``--`` or ``/*``, if the text holds one."""
    found = [(query_str.find(mark), mark) for mark in _UNREAD_MARKS if mark in query_str]
    return min(found) if found else None


def _refuse_unread_text(method: str, query_str: str, collection_name: str) -> None:
    """Refuse a ``--`` or ``/*`` anywhere in the text, comment or not."""
    marked = _first_mark(query_str)
    if marked is None:
        return
    offset, mark = marked
    raise ValueError(
        f"{method}() runs on this store's collection {collection_name!r}, and the "
        f"statement holds {mark!r} at offset {offset}. This velesdb cannot name the "
        "collections a statement reads, and the check that stands in for it does not "
        "read comments, so it refuses '--' and '/*' wherever they stand (a comment, an "
        "edge arrow such as '<--', or inside a literal or a name): "
        f"{ENGINE_REMEDY}"
    )


def _select_list(tokens: List[Token]) -> List[Token]:
    """The tokens between the first ``SELECT`` and its ``FROM``."""
    start = next((index for index, token in enumerate(tokens) if _is(token, "SELECT")), None)
    if start is None:
        return []
    listed: List[Token] = []
    depth = 0
    for token in tokens[start + 1:]:
        if depth == 0 and _is(token, "FROM"):
            break
        if token.kind == "symbol":
            depth += (token.text == "(") - (token.text == ")")
        listed.append(token)
    return listed


def _calls_an_aggregate(tokens: Optional[List[Token]], columns: List[str]) -> bool:
    """Whether a column the parser names like an aggregate is one, called.

    The parser names ``COUNT(*)`` and a plain column ``Count`` alike, so
    only the tokens tell them apart. Without tokens, a statement whose
    columns include such a name is refused rather than guessed at.

    Raises:
        ValueError: no tokens, and a column is named like an aggregate.
    """
    names = {name.upper() for name in _AGGREGATE_COLUMNS.intersection(columns)}
    if tokens is None and names:
        raise ValueError(
            f"the statement selects {sorted(_AGGREGATE_COLUMNS.intersection(columns))[0]!r}, "
            "which the parser names alike for an aggregate call and for a column, and "
            "the statement cannot be read to tell which, so it cannot be classified: "
            "run it through Database.execute_query"
        )
    if tokens is None:
        return False
    listed = _select_list(tokens)
    return any(
        token.kind == "word" and token.text.upper() in names and after.text == "("
        for token, after in zip(listed, listed[1:])
    )


def _kind(query_str: str, tokens: Optional[List[Token]], parsed: Any) -> str:
    if parsed.is_ddl():
        return DDL
    if parsed.is_dml():
        return WRITE
    if parsed.is_match():
        return READ
    if not parsed.is_select():
        return OTHER
    return AGGREGATE if _aggregates(query_str, tokens, parsed) else READ


def _aggregates(query_str: str, tokens: Optional[List[Token]], parsed: Any) -> bool:
    """Whether a ``SELECT`` aggregates: the engine's verdict where it gives one.

    Without it (:func:`engine_has_aggregation`), a ``GROUP BY`` aggregates,
    and a column the parser names like an aggregate is read from the
    tokens, lexed only then: a statement the lexer cannot read, one holding
    ``--`` or ``/*`` included, is refused rather than guessed at.
    """
    verdict = engine_has_aggregation(parsed)
    if verdict is not None:
        return verdict
    if parsed.has_group_by():
        return True
    if not _AGGREGATE_COLUMNS.intersection(parsed.columns):
        return False
    return _calls_an_aggregate(tokens if tokens is not None else _tokens_if_any(query_str), parsed.columns)


def _is_symbol(tokens: List[Token], index: int, texts: str) -> bool:
    return index < len(tokens) and tokens[index].kind == "symbol" and tokens[index].text in texts


def _group_end(tokens: List[Token], index: int) -> int:
    """The index past the parenthesised group that opens at ``index``."""
    depth = 0
    for position in range(index, len(tokens)):
        if tokens[position].kind == "symbol":
            depth += (tokens[position].text == "(") - (tokens[position].text == ")")
            if depth == 0:
                return position + 1
    return len(tokens)


def _after_atom(tokens: List[Token], index: int) -> int:
    """The index past one ``arithmetic_atom`` of the grammar, a sign included."""
    while _is_symbol(tokens, index, "-"):
        index += 1
    if _is_symbol(tokens, index, "("):
        return _group_end(tokens, index)
    if _is_symbol(tokens, index + 1, "("):
        return _group_end(tokens, index + 1)
    return index + 1


def _after_value(tokens: List[Token], index: int) -> int:
    """The index past a ``LET`` value: atoms joined by ``+ - * /``."""
    index = _after_atom(tokens, index)
    while _is_symbol(tokens, index, "+-*/"):
        index = _after_atom(tokens, index + 1)
    return index


def _head(tokens: List[Token]) -> int:
    """The index of the statement's first token past its ``LET`` clauses.

    The grammar reads ``LET`` without a word boundary, so ``LETa`` is
    ``LET`` and the name ``a``.
    """
    index = 0
    while index < len(tokens) and tokens[index].kind == "word" and tokens[index].text.upper().startswith("LET"):
        index += 2 if tokens[index].text.upper() == "LET" else 1
        index = _after_value(tokens, index + 1)
    return index


def _selects_edges(tokens: Optional[List[Token]], parsed: Any) -> bool:
    """Whether the statement is ``SELECT EDGES``, however its head is spelled.

    Its keywords have no word boundary (``SELECTEDGES``, ``SELECT
    EDGESFROM``), and ``LET`` clauses may come first. Without tokens it
    cannot tell, and the statement is refused by its kind instead.
    """
    if tokens is None or parsed.is_select() or parsed.is_match():
        return False
    head = _head(tokens)
    spelled = "".join(token.text.upper() for token in tokens[head:head + 2] if token.kind == "word")
    return spelled.startswith("SELECTEDGES")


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

    An aggregate is told from a read by the binding's parse where it can
    say (``has_aggregation()``, :func:`engine_has_aggregation`); the
    statement is not lexed then. Otherwise a ``GROUP BY`` aggregates, and a
    column the parser names like an aggregate (``COUNT(*)`` and a column
    ``Count`` are both ``Count``) is read from the statement's tokens.

    Raises:
        ValueError: the statement does not parse (carrying the engine's
            message); the binding's ``has_aggregation`` is not a method
            answering ``True`` or ``False``; or, without it, the statement
            selects a column named like an aggregate and the lexer cannot
            read it (an unclosed quote, a ``--`` or a ``/*``), so it
            cannot be classified.
    """
    return _statement(query_str, None, _parse(query_str))


def _explains(tokens: Optional[List[Token]]) -> bool:
    """Whether the statement is an ``EXPLAIN`` (glued or not, past any ``LET``)."""
    if not tokens:
        return False
    head = _head(tokens)
    return head < len(tokens) and tokens[head].kind == "word" and tokens[head].text.upper().startswith("EXPLAIN")


def _runs(method: str, runs: Tuple[str, ...]) -> str:
    """How a refusal opens: ``query() runs SELECT and MATCH statements``."""
    return f"{method}() runs {' and '.join(runs)} statements"


def _refuse_by_head(
    method: str, runs: Tuple[str, ...], query_str: str, tokens: Optional[List[Token]], parsed: Any
) -> None:
    """Refuse, by name, a ``SELECT EDGES`` and an ``EXPLAIN``.

    Only a statement the parse calls neither a ``SELECT`` nor a ``MATCH``
    can be one, and it is refused whatever its head: the head only names
    the refusal, and it is lexed for that alone.
    """
    if parsed.is_select() or parsed.is_match():
        return
    if tokens is None:
        tokens = _tokens_if_any(query_str)
    if _selects_edges(tokens, parsed):
        raise ValueError(
            f"{_runs(method, runs)} on the store's points, and "
            "SELECT EDGES is not supported here: it reads edges, which this method "
            "does not return"
        )
    if _explains(tokens):
        remedy = (
            "explain() adds the EXPLAIN itself, so pass the statement without it"
            if method == "explain"
            else "pass the statement it explains to explain()"
        )
        raise ValueError(f"{_runs(method, runs)} only, and this one is an EXPLAIN: {remedy}")


def _refuse_by_kind(method: str, runs: Tuple[str, ...], statement: Statement, parsed: Any) -> None:
    """Refuse a statement that is not one of the kinds ``method`` runs, by name."""
    reason = _NOT_A_READ.get(statement.kind)
    if reason is not None:
        raise ValueError(f"{_runs(method, runs)} only, and this one {reason}: run it through Database.execute_query")
    if statement.kind == OTHER:
        raise ValueError(
            f"{_runs(method, runs)} only, and this one is not a {' or a '.join(runs)}: "
            "run it through Database.execute_query"
        )
    kind = "MATCH" if parsed.is_match() else "SELECT"
    if kind not in runs:
        raise ValueError(f"{_runs(method, runs)} only, and this one is a {kind}: run it through {_ELSEWHERE[kind]}")


def admit_read_statement(
    method: str,
    query_str: str,
    collection_name: str,
    params: Optional[dict] = None,
    *,
    runs: Tuple[str, ...],
) -> Statement:
    """Classify ``query_str`` and refuse what ``method`` must not run.

    Args:
        method: The public method's name, for the message.
        query_str: The caller's statement.
        collection_name: The store's collection.
        params: The statement's parameters, if any.
        runs: The kinds ``method`` runs, which every refusal names:
            :data:`SELECT_AND_MATCH`, :data:`MATCH_ONLY` or
            :data:`SELECT_ONLY`.

    Raises:
        ValueError: the statement writes, changes the schema, is not one
            of ``runs`` (a read of the other kind is named, with the method
            that runs it), is a ``SELECT EDGES`` (it reads edges, which no
            such method returns) or an ``EXPLAIN`` (named: ``explain()``
            adds its own), or may read another collection than
            ``collection_name`` (:func:`admit_collections`).
    """
    parsed, reads, tokens = _admission(method, query_str, collection_name)
    _refuse_by_head(method, runs, query_str, tokens, parsed)
    statement = _statement(query_str, tokens, parsed)
    _refuse_by_kind(method, runs, statement, parsed)
    _admit_tokens(method, tokens, parsed, reads, collection_name)
    refuse_collection_param(method, params, collection_name)
    return statement


def admit_collections(method: str, query_str: str, collection_name: str) -> None:
    """Refuse a statement that may read another collection than ``collection_name``.

    Where the binding's parse names the collections a statement reads
    (:func:`engine_read_collections`), that list is the one verdict: every
    collection it names must be ``collection_name``. Otherwise the fallback
    below decides.

    The fallback does not read comments: a ``--`` or ``/*`` anywhere in the
    text (a comment, an edge arrow such as ``<--``, or inside a literal or a
    name) is refused before anything else. Then the statement's tokens
    (:func:`lex`) are read, never its text: a word in a literal or a quoted
    name is not a clause. Fails closed: the
    parse names a statement's first ``FROM`` only, on every binding, so
    every construct that can name another collection is refused by name,
    whatever it names — a ``UNION``, ``INTERSECT`` or ``EXCEPT``, a
    ``JOIN`` (in the tokens, or reported by the parse's ``has_joins()`` or
    ``join_count``), and a subquery (any ``SELECT`` past the statement's own).
    A ``MATCH`` node annotation (``(a@name)``) is admitted when it names the
    store's collection. The grammar matches its keywords without a word
    boundary (``UNIONSELECT`` is ``UNION`` then ``SELECT``), so a bare word
    holding one of those keywords is refused as well. The message names the
    backtick escape for a column, property or ``AS`` alias name only: the
    grammar has no quoted form for a label, a relationship type, a node
    alias, an ``@collection`` or a ``similarity()`` field. Those statements
    run through ``Database.execute_query``.

    Raises:
        ValueError: naming the store's collection and what was refused.
    """
    parsed, reads, tokens = _admission(method, query_str, collection_name)
    _admit_tokens(method, tokens, parsed, reads, collection_name)


_ABSENT = object()


@dataclass(frozen=True)
class _Seam:
    """One verdict of the binding's parse: its method, what it decides, its answer."""

    name: str
    decides: str
    answers: str


_READS = _Seam("read_collections", "the collections the statement reads cannot be checked", "a list of names")
_AGGREGATES = _Seam("has_aggregation", "the statement cannot be classified", "True or False")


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


def engine_has_aggregation(parsed: Any) -> Optional[bool]:
    """Whether the engine's parse says a statement aggregates, if it says.

    A binding whose ``ParsedStatement`` has ``has_aggregation()`` answers
    with the predicate ``Database::execute_query`` refuses an aggregation
    with; ``None`` on a binding without it, such as the published 8.2.0
    wheel. Where it answers, it is the one classification of a ``SELECT``
    as an aggregate or a read, and the statement is not lexed for it.

    Raises:
        ValueError: ``has_aggregation`` is there but is not a method, the
            call raised, or its answer is not ``True`` or ``False`` —
            named, never read as a verdict.
    """
    answer = _engine_answer(parsed, _AGGREGATES)
    if answer is _ABSENT:
        return None
    if not isinstance(answer, bool):
        raise _engine_refusal(_AGGREGATES, f"has_aggregation() answered {answer!r}, not True or False")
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


def _engine_refusal(seam: _Seam, problem: str) -> ValueError:
    return ValueError(
        f"velesdb's ParsedStatement.{problem}, so {seam.decides}: run it through "
        f"Database.execute_query, or reinstall a velesdb whose {seam.name}() answers "
        f"{seam.answers}"
    )


def _admit_tokens(
    method: str, tokens: List[Token], parsed: Any, reads: Optional[List[str]], collection_name: str
) -> None:
    """One verdict: the engine's list where the binding has one, else the fallback."""
    if reads is None:
        _admit_by_fallback(method, tokens, parsed, collection_name)
        return
    require_own_collection(method, parsed.collection_name, collection_name, "the statement")
    for named in reads:
        require_own_collection(
            method, named, collection_name, "the statement, as the engine reads it,"
        )


def _admit_by_fallback(method: str, tokens: List[Token], parsed: Any, collection_name: str) -> None:
    """The fail-closed rule from the statement's tokens, for a binding that cannot say."""
    require_own_collection(method, parsed.collection_name, collection_name, "the statement")
    for named in _annotations(tokens):
        require_own_collection(method, named, collection_name, "a MATCH node annotation")
    _refuse_glued_keyword(method, tokens, collection_name)
    construct = _unchecked_construct(tokens, parsed)
    if construct is not None:
        raise ValueError(
            f"{method}() runs on this store's collection {collection_name!r}, and "
            f"{construct} may read a collection the statement's parse does not name, "
            "so it cannot be checked: run it through Database.execute_query"
        )


def _glued_keyword(text: str) -> Optional[str]:
    """The first keyword of :data:`_READING_KEYWORDS` a longer bare word holds."""
    upper = text.upper()
    held = [(upper.find(keyword), keyword) for keyword in _READING_KEYWORDS if keyword in upper]
    if not held or upper in _READING_KEYWORDS:
        return None
    return min(held)[1]


def _refuse_glued_keyword(method: str, tokens: List[Token], collection_name: str) -> None:
    """Refuse a bare word the grammar may read as a keyword and more."""
    for token in tokens:
        keyword = _glued_keyword(token.text) if token.kind == "word" else None
        if keyword is not None:
            raise ValueError(
                f"{method}() runs on this store's collection {collection_name!r}, and "
                f"the word {token.text!r} holds {keyword}, which VelesQL reads as a "
                "keyword even inside a word, so the statement may read a collection "
                "its parse does not name and cannot be checked: if it is a column, "
                f"property or AS alias name, quote it with backticks (`{token.text}`); "
                "VelesQL has no quoted form for a label, a relationship type, a node "
                "alias, an @collection or a similarity() field, so for those "
                f"{ENGINE_REMEDY}"
            )


def _annotations(tokens: List[Token]) -> Iterator[str]:
    """The collection each ``@`` annotation names; ``""`` for an unreadable one."""
    for at, named in zip(tokens, tokens[1:]):
        if at.kind == "symbol" and at.text == "@":
            yield named.text if named.kind == "word" else ""


def _engine_joins(parsed: Any) -> bool:
    """Whether the binding's parse reports a ``JOIN`` (``has_joins()``, ``join_count``)."""
    has_joins = getattr(parsed, "has_joins", None)
    return bool(getattr(parsed, "join_count", 0)) or (callable(has_joins) and bool(has_joins()))


def _unchecked_construct(tokens: List[Token], parsed: Any) -> Optional[str]:
    """The first construct whose collections the parse does not name."""
    words = _words(tokens)
    for operator in _SET_OPERATORS:
        if operator in words:
            return f"a {operator}"
    if "JOIN" in words or _engine_joins(parsed):
        return "a JOIN"
    own_selects = 0 if parsed.is_match() else 1
    if words.count("SELECT") > own_selects:
        return "a subquery (a SELECT inside the statement)"
    return None


def refuse_collection_param(method: str, params: Optional[dict], collection_name: str) -> None:
    """Refuse the ``_collection`` parameter, which points a statement elsewhere.

    Raises:
        ValueError: ``params`` holds ``_collection``, whatever it names.
    """
    if params and COLLECTION_PARAM in params:
        raise ValueError(
            f"{method}() runs on this store's collection {collection_name!r}, and the "
            f"parameters hold {COLLECTION_PARAM!r}, which runs a statement on another "
            "one: drop it, or open a store on that collection"
        )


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
    runs: Tuple[str, ...],
) -> Tuple[str, List[dict]]:
    """Run a read statement on ``collection`` and return its kind and rows.

    The one path of the adapters' ``query()`` / ``velesql()`` /
    ``aggregate()``; ``runs`` is the kinds the method runs
    (:func:`admit_read_statement`).

    Returns:
        ``(kind, rows)``: :data:`READ` with point rows, or
        :data:`AGGREGATE` with the aggregate's rows of values.

    Raises:
        ValueError: from :func:`admit_read_statement`; nothing was run.
        RuntimeError: the statement is an aggregate and the installed
            ``velesdb`` answered it with points, or answered one without
            ``GROUP BY`` with no row (it always has exactly one: ``COUNT(*)``
            over no point is 0) — a wheel older than the aggregate routing
            of ``Collection.query``, such as 8.2.0. Neither is the answer,
            so nothing is returned.
    """
    statement = admit_read_statement(method, query_str, collection_name, params, runs=runs)
    rows = collection.query(query_str, params)
    if statement.kind == AGGREGATE:
        _refuse_unanswered_aggregate(method, statement, rows)
    return statement.kind, rows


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
    "COLLECTION_PARAM",
    "ENGINE_REMEDY",
    "MATCH_ONLY",
    "SELECT_AND_MATCH",
    "SELECT_ONLY",
    "Statement",
    "Token",
    "admit_collections",
    "admit_read_statement",
    "classify",
    "engine_has_aggregation",
    "engine_read_collections",
    "lex",
    "quote_column",
    "quote_identifier",
    "refuse_collection_param",
    "require_own_collection",
    "run_read_statement",
]
