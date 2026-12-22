"""VelesQL's tokens, read as the engine's grammar quotes them.

The lexer of :mod:`velesdb_common.statements`: its own-collection fallback
and its classification read a statement's tokens, never its text, so a word
inside a literal or a quoted name is never taken for a clause, and a ``--``
or ``/*`` inside one is text. The place of a token is read here too: a
``(`` that opens a node pattern, a word the grammar gives no quoted form,
and keywords run together into one word.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Iterator, List, Optional, Tuple

# VelesQL's quoting forms (the engine's ``grammar.pest``): a ``'...'``
# literal with ``''`` for a quote, a ``"..."`` name with ``""`` for one, a
# backtick-quoted name, and a ``$name`` parameter. A ``--`` or ``/*`` inside
# one of them is text, as the grammar reads it. Outside them the lexer reads
# no comment, and no context-free one could: the grammar reads ``--`` as a
# comment in one place and as part of an edge arrow (``<--``) inside a graph
# pattern in another (and ``/*`` is no syntax at all). So :func:`lex`
# refuses a ``mark`` token, and it serves only where comments never reach
# it: the own-collection fallback refuses those marks by name before it
# lexes, and classification lexes only on a binding without the engine's
# aggregation verdict (:func:`engine_is_aggregation`). No alternative can
# match one text two ways, so a scan is linear in the statement's length.
_TOKEN = re.compile(
    r"""
    (?P<space>\s+)
    |(?P<string>'(?:[^']|'')*')
    |(?P<quoted>"(?:[^"]|"")*")
    |(?P<backticked>`[^`]*`)
    |(?P<parameter>\$[A-Za-z_][A-Za-z0-9_]*)
    |(?P<word>[A-Za-z_][A-Za-z0-9_]*)
    |(?P<number>[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)
    |(?P<mark>--|/\*)
    |(?P<symbol>[^'"`])
    """,
    re.VERBOSE | re.DOTALL,
)
_SKIPPED = frozenset({"space"})
_OPENED = {"'": "literal", '"': "quoted name", "`": "quoted name"}


@dataclass(frozen=True)
class Token:
    """One VelesQL token.

    ``kind`` is ``word`` (a keyword or a bare name, as written), ``name``
    (a quoted name, unquoted), ``string`` (a literal's value),
    ``parameter`` (without its ``$``), ``number`` or ``symbol``.
    """

    kind: str
    text: str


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
    Whitespace is skipped. A ``--`` or ``/*`` inside a literal or a quoted
    name is part of it. Outside them the lexer reads no comment: the
    grammar reads ``--`` as a comment or as part of an edge arrow (``<--``)
    depending on where it stands, which no scan of the text can tell, so a
    text holding ``--`` or ``/*`` there is refused.

    Raises:
        ValueError: the text holds ``--`` or ``/*`` outside a literal or a
            quoted name, or a literal or a quoted name is not closed.
    """
    tokens: List[Token] = []
    for position, found in _scan(query_str):
        if found is None:
            opened = _OPENED.get(query_str[position], "construct")
            raise ValueError(
                f"the statement has an unterminated {opened} at offset {position}, "
                "so it cannot be checked"
            )
        if found.lastgroup == "mark":
            raise ValueError(
                f"the statement holds {found.group()!r} at offset {position}, which the "
                "lexer does not read (a comment, or part of an edge arrow such as "
                "'<--'), so it cannot be checked"
            )
        token = _token(found)
        if token is not None:
            tokens.append(token)
    return tokens


def _scan(query_str: str) -> Iterator[Tuple[int, "Optional[re.Match[str]]"]]:
    """Each token's offset and match, up to the end or to an unclosed quote (``None``)."""
    position = 0
    while position < len(query_str):
        found = _TOKEN.match(query_str, position)
        yield position, found
        if found is None:
            return
        position = found.end()


def tokens_before_mark(query_str: str) -> List[Token]:
    """The tokens up to the first mark, unclosed quote or the end: a statement's head."""
    tokens: List[Token] = []
    for _position, found in _scan(query_str):
        if found is None or found.lastgroup == "mark":
            break
        token = _token(found)
        if token is not None:
            tokens.append(token)
    return tokens


def tokens_outside_comments(query_str: str) -> Optional[List[Token]]:
    """The tokens with every ``--`` outside a literal read as a comment to
    the end of its line: the statement once its comments are removed.

    Only what a refusal names reads these (the statement it asks for has no
    comment): an admission never does. ``None`` for a ``/*``, which is no
    VelesQL syntax, and for an unclosed literal or quoted name.
    """
    tokens: List[Token] = []
    position = 0
    while position < len(query_str):
        found = _TOKEN.match(query_str, position)
        if found is None or found.group() == "/*":
            return None
        if found.lastgroup == "mark":
            line_end = query_str.find("\n", position)
            position = len(query_str) if line_end < 0 else line_end
            continue
        token = _token(found)
        if token is not None:
            tokens.append(token)
        position = found.end()
    return tokens


def first_mark(query_str: str) -> Optional[Tuple[int, str]]:
    """The offset and text of the first ``--`` or ``/*`` outside a literal or
    a quoted name, if the text holds one there."""
    for position, found in _scan(query_str):
        if found is not None and found.lastgroup == "mark":
            return position, found.group()
    return None


def is_word(token: Token, word: str) -> bool:
    return token.kind == "word" and token.text.upper() == word


def words(tokens: List[Token]) -> List[str]:
    return [token.text.upper() for token in tokens if token.kind == "word"]


def is_symbol(tokens: List[Token], index: int, texts: str) -> bool:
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
    while is_symbol(tokens, index, "-"):
        index += 1
    if is_symbol(tokens, index, "("):
        return _group_end(tokens, index)
    if is_symbol(tokens, index + 1, "("):
        return _group_end(tokens, index + 1)
    return index + 1


def _after_value(tokens: List[Token], index: int) -> int:
    """The index past a ``LET`` value: atoms joined by ``+ - * /``."""
    index = _after_atom(tokens, index)
    while is_symbol(tokens, index, "+-*/"):
        index = _after_atom(tokens, index + 1)
    return index


def head(tokens: List[Token]) -> int:
    """The index of the statement's first token past its ``LET`` clauses.

    The grammar reads ``LET`` without a word boundary, so ``LETa`` is
    ``LET`` and the name ``a``.
    """
    index = 0
    while index < len(tokens) and tokens[index].kind == "word" and tokens[index].text.upper().startswith("LET"):
        index += 2 if tokens[index].text.upper() == "LET" else 1
        index = _after_value(tokens, index + 1)
    return index


def opening_paren(tokens: List[Token], index: int) -> int:
    """The index of the ``(`` matching the ``)`` at ``index`` (``-1``: none)."""
    depth = 0
    for position in range(index, -1, -1):
        if tokens[position].kind == "symbol" and tokens[position].text in "()":
            depth += 1 if tokens[position].text == ")" else -1
            if depth == 0:
                return position
    return -1


def opens_node(tokens: List[Token], index: int) -> bool:
    """Whether the ``(`` at ``index`` opens a node pattern: after ``MATCH``,
    or after ``-``, ``]``, ``>`` or ``,`` in a statement that holds ``MATCH``
    up to it. After any other word it is a call (``COUNT(*)``,
    ``similarity(...)``) or a parenthesised value, never a node."""
    if index < 1:
        return False
    before = tokens[index - 1]
    if before.kind == "word":
        return before.text.upper() == "MATCH"
    return is_symbol(tokens, index - 1, "-]>,") and "MATCH" in words(tokens[:index])


#: The places of a word that VelesQL gives no quoted form, by the token before it.
_UNQUOTED_AFTER = {":": "label or relationship type", "|": "relationship type", "@": "@collection", "[": "relationship alias"}


def unquoted_place(tokens: List[Token], index: int) -> Optional[str]:
    """What the word at ``index`` names when the grammar has no quoted form for it, else ``None``."""
    if index < 1:
        return None
    if is_symbol(tokens, index - 1, "".join(_UNQUOTED_AFTER)):
        return _UNQUOTED_AFTER[tokens[index - 1].text]
    if is_symbol(tokens, index - 1, "(") and opens_node(tokens, index - 1):
        return "node alias"
    if is_symbol(tokens, index - 1, "(") and index > 1 and is_word(tokens[index - 2], "SIMILARITY"):
        return "similarity() field"
    return None


#: Words the grammar reads as keywords (or literals) when run together with a reading keyword.
_KEYWORDS_ONLY = re.compile(
    "(?:SELECT|UNION|INTERSECT|EXCEPT|JOIN|ALL|DISTINCT|DESC|ASC|TRUE|FALSE|NULL|LEFT|RIGHT|INNER|OUTER|FULL|CROSS)+"
)
#: Keywords a name follows: a word after one of them is a name, not a keyword.
_BEFORE_A_NAME = frozenset({"SELECT", "FROM", "WHERE", "AND", "OR", "NOT", "BY", "AS", "ON", "SET", "RETURN", "HAVING", "IN"})


def keyword_split(tokens: List[Token], index: int, keyword: str) -> Optional[int]:
    """Where the word at ``index`` holding ``keyword`` splits into the words
    the grammar reads, when they are keywords run together: before the
    keyword after other keywords (``DESCUNION``); after it, when the rest
    is keywords (``UNIONALL``) or it stands where a keyword does — a
    statement's or a subquery's head, or after a whole term
    (``SELECTCOUNT(*)``, ``AS o JOINother``). ``None`` for a name."""
    word = tokens[index].text.upper()
    at = word.find(keyword)
    if at:
        return at if _KEYWORDS_ONLY.fullmatch(word[:at]) else None
    if _KEYWORDS_ONLY.fullmatch(word[len(keyword):]) or _keyword_place(tokens, index):
        return len(keyword)
    return None


def _keyword_place(tokens: List[Token], index: int) -> bool:
    """Whether the word at ``index`` stands where a keyword does, not a name."""
    if index == head(tokens) or is_symbol(tokens, index - 1, "()"):
        return True
    before = tokens[index - 1]
    return before.kind in ("name", "number", "string") or (
        before.kind == "word" and before.text.upper() not in _BEFORE_A_NAME
    )


def split_word(tokens: List[Token], index: int, at: int) -> List[Token]:
    """The tokens with the word at ``index`` split at ``at``."""
    word = tokens[index].text
    return tokens[:index] + [Token("word", word[:at]), Token("word", word[at:])] + tokens[index + 1:]
