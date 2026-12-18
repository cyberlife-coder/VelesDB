"""TOML the install wizard writes: values rendered, Codex's and Vibe's
velesdb-memory server rewritten, and every rewrite parsed back before it is
written.

A table header is known by its parsed key path, however it is spelled
(indented, spaced, quoted, followed by a comment), and only where TOML puts
a header: at the start of a line, outside strings, comments and values.

Codex's server is the `[mcp_servers.velesdb-memory]` table with its
sub-tables (`.env`, `.tools`, `.oauth`, ... — what `codex mcp add --env`
writes): their bodies are replaced by the entry's, the header line and the
comments and blank lines after the entry are kept. Where there is none, the
table is appended. A server written some other way (an inline table, dotted
keys) is not rewritten: Unrewritable.

Vibe keeps `mcp_servers` as an array of tables: `[[mcp_servers]]` blocks, as
its documentation writes them (each with its own sub-tables, such as
`[mcp_servers.auth]`), or an inline `mcp_servers = [ { ... } ]`. The entry to
replace is the element whose parsed `name` is velesdb-memory, however the file
spells it (spacing, quotes, escapes, comments): only that element's own text
is replaced. Where there is none, one is added in the file's own form. The
result is refused (Unreadable) unless it parses to exactly the intended entry,
with every other server and every other table unchanged.

Nothing is written that was not parsed back (wizard_mcp_config.load_toml),
except a config created from nothing: that is the renderer's output alone,
and is created even where Python has no TOML parser. A rewrite that does not
parse back to the intended table is Unrewritable: its harness is skipped.
"""

from __future__ import annotations

import json
import re
from typing import Callable, Iterator, NamedTuple

from wizard_mcp_config import SERVER, NoTomlParser, Unreadable, Unrewritable, is_server, load_toml

_BARE_KEY = re.compile(r"[A-Za-z0-9_-]+")
_ESCAPES = {'"': '\\"', "\\": "\\\\", "\b": "\\b", "\t": "\\t", "\n": "\\n", "\f": "\\f", "\r": "\\r"}
#: A TOML string at its opening quote: multi-line basic, multi-line literal,
#: basic, literal. A multi-line one may end with up to two quotes of content.
_STRING = re.compile(r'"""(?:[^"\\]|\\.|"(?!""))*"{3,5}'
                     r"|'''(?:[^']|'(?!''))*'{3,5}"
                     r'|"(?:[^"\\\n]|\\.)*"'
                     r"|'[^'\n]*'", re.S)
_DEPTH = {"[": 1, "{": 1, "]": -1, "}": -1}
_INLINE_ARRAY = re.compile(r"""(?m)^[ \t]*(?:mcp_servers|"mcp_servers"|'mcp_servers')[ \t]*=[ \t]*\[""")
#: A line, its "\n" included: TOML ends a line there only, where str.splitlines also
#: ends one at U+2028, U+0085 and other characters a comment may hold.
_LINES = re.compile(r"[^\n]*\n?")
_TABLES = "[[mcp_servers]]"
_CODEX = ("mcp_servers", SERVER)


def toml_value(value: object) -> str:
    """VALUE as TOML: a string, boolean, array, inline table or number."""
    render = next((render for kind, render in _RENDERERS if isinstance(value, kind)), str)
    return render(value)


def _string(value: str) -> str:
    return '"' + "".join(_escaped(ch) for ch in value) + '"'


def _boolean(value: bool) -> str:
    return "true" if value else "false"


def _array(value: list) -> str:
    return "[" + ", ".join(toml_value(item) for item in value) + "]"


def _inline_table(value: dict) -> str:
    pairs = ", ".join(f"{toml_key(key)} = {toml_value(item)}" for key, item in value.items())
    return f"{{ {pairs} }}" if pairs else "{}"


#: bool before int: True is an int too, and str(True) is not TOML.
_RENDERERS = ((str, _string), (bool, _boolean), (list, _array), (dict, _inline_table))


def toml_key(key: str) -> str:
    return key if _BARE_KEY.fullmatch(key) else toml_value(key)


def _escaped(ch: str) -> str:
    if ch in _ESCAPES:
        return _ESCAPES[ch]
    return f"\\u{ord(ch):04X}" if ord(ch) < 0x20 or ch == "\x7f" else ch


def rewrite_codex(text: str, table: dict, entry: dict, created: bool) -> str:
    """TEXT, whose parsed form is TABLE, with Codex's velesdb-memory server set
    to ENTRY; CREATED when there was no config. Raises Unrewritable when the
    result would be anything else, NoTomlParser when it cannot be checked."""
    expected = {**table, "mcp_servers": {**table.get("mcp_servers", {}), SERVER: entry}}
    return _parsed_back(_with_codex_entry(text, table, entry), lambda after: _same(after, expected), created)


def _with_codex_entry(text: str, table: dict, entry: dict) -> str:
    headers = _headers(text) + [_Header(len(text), len(text), (), False)]
    found = next((k for k, h in enumerate(headers[:-1]) if h.path == _CODEX and not h.array), None)
    if found is None:
        if SERVER in table.get("mcp_servers", {}):
            raise Unrewritable(f"{SERVER} is not written as a [mcp_servers.{SERVER}] table — rewire it by hand")
        return _appended(text, f"[mcp_servers.{SERVER}]\n" + _body(entry))
    end = next(h.start for h in headers[found + 1:] if h.path[:2] != _CODEX)
    return _with_body(text, headers[found], end, entry)


def _with_body(text: str, header: "_Header", end: int, entry: dict) -> str:
    """TEXT with the body of the table at HEADER, up to END, replaced by
    ENTRY's: the header line, and the comments and blank lines that end the
    span, are kept."""
    start = min(header.line_end + 1, len(text))
    head = text[:start] if header.line_end < len(text) else text + "\n"
    return head + _body(entry) + text[_trivia_start(text, start, end):]


def _trivia_start(text: str, start: int, end: int) -> int:
    """Where the blank and comment-only lines that end TEXT[START:END] begin:
    a line of a multi-line string is the string's, whatever it starts with."""
    comments = {i for i, kind in _scan(text, start, end) if kind == "comment"}
    lines = _LINES.findall(text, start, end)[:-1]
    while lines and _is_trivia(lines[-1], end - len(lines[-1]), comments):
        end -= len(lines.pop())
    return max(end, start)


def _is_trivia(line: str, at: int, comments: "set[int]") -> bool:
    """Whether LINE, at offset AT, is blank or a comment of COMMENTS alone."""
    content = line.lstrip()
    return not content.strip() or at + len(line) - len(content) in comments


def rewrite_vibe(text: str, table: dict, entry: dict, created: bool) -> str:
    """rewrite_codex, for Vibe's array of servers."""
    new = _with_entry(text, table, entry) if text.strip() else _table(entry)
    return _parsed_back(new, lambda after: _same(_parts(after), ([entry], *_parts(table)[1:])), created)


def _same(parsed: object, expected: object) -> bool:
    """Whether two parsed TOML values are equal, NaN equal to NaN: `nan` is
    a new float at each parse, and a float NaN is unequal to itself."""
    return json.dumps(parsed, sort_keys=True, default=repr) == json.dumps(expected, sort_keys=True, default=repr)


def _parsed_back(text: str, accepts: "Callable[[dict], bool]", created: bool) -> str:
    try:
        after = load_toml(text, "the rewritten config")
    except NoTomlParser:
        if created:
            return text
        raise
    except Unreadable as e:
        raise Unrewritable(f"{e} — {SERVER} not written") from None
    if not accepts(after):
        raise Unrewritable(f"the rewrite would change more than {SERVER}'s entry — not written")
    return text


def _with_entry(text: str, table: dict, entry: dict) -> str:
    if "mcp_servers" not in table:
        return _appended(text, _table(entry))
    opening = _inline_array(text)
    if opening is not None:
        return _set_inline(text, opening, entry)
    blocks = _blocks(text)
    if blocks:
        return _set_block(text, blocks, entry)
    raise Unrewritable(f"cannot find where Vibe's config spells `mcp_servers` — {SERVER} not written")


def _set_inline(text: str, opening: int, entry: dict) -> str:
    spans, closing = _inline_tables(text, opening)
    found = _named(text, spans, lambda span: load_toml(f"x = {span}", "an inline table")["x"])
    if found:
        return text[:found[0]] + toml_value(entry) + text[found[1]:]
    return text[:closing] + _separator(text, opening, closing) + toml_value(entry) + " " + text[closing:]


def _set_block(text: str, blocks: "list[tuple[_Header, int]]", entry: dict) -> str:
    spans = [(header.start, end) for header, end in blocks]
    found = _named(text, spans, lambda block: load_toml(block, "a table")["mcp_servers"][0])
    if not found:
        return _appended(text, _table(entry))
    header = next(header for header, _ in blocks if header.start == found[0])
    return _with_body(text, header, found[1], entry)


def _named(text: str, spans: "list[tuple[int, int]]", parse: "Callable[[str], object]") -> "tuple[int, int] | None":
    """The span whose parsed element is named velesdb-memory, or None."""
    return next((span for span in spans if _names_server(parse, text[span[0]:span[1]])), None)


def _names_server(parse: "Callable[[str], object]", span: str) -> bool:
    try:
        return is_server(parse(span))
    except (ValueError, LookupError):
        return False


def _appended(text: str, table: str) -> str:
    """TABLE after the rest of TEXT: valid wherever the file ends, whatever
    table it ends in."""
    if not text.strip():
        return table
    return text + ("" if text.endswith("\n") else "\n") + "\n" + table


def _table(entry: dict) -> str:
    return _TABLES + "\n" + _body(entry)


def _body(entry: dict) -> str:
    return "".join(f"{toml_key(key)} = {toml_value(value)}\n" for key, value in entry.items())


def _separator(text: str, opening: int, closing: int) -> str:
    """What goes before a new last element of the array: nothing in an empty
    array, a space after a trailing comma, else a comma."""
    last = [ch for _, ch in _code(text, opening, closing) if not ch.isspace()][-1]
    return "" if last == "[" else " " if last == "," else ", "


def _parts(table: dict) -> "tuple[list, list, dict]":
    """(velesdb-memory servers, the other servers, every other key)."""
    servers = table.get("mcp_servers", [])
    ours = [s for s in servers if is_server(s)]
    return ours, [s for s in servers if not is_server(s)], {key: value for key, value in table.items() if key != "mcp_servers"}


def _code(text: str, start: int = 0, end: "int | None" = None) -> "Iterator[tuple[int, str]]":
    """(index, character) of TEXT[START:END] outside strings and comments."""
    return ((i, text[i]) for i, kind in _scan(text, start, end) if kind == "code")


def _scan(text: str, start: int = 0, end: "int | None" = None) -> "Iterator[tuple[int, str]]":
    """(index, kind) of what TEXT[START:END] holds: a `comment` or a `string`
    at its first character, else each `code` character."""
    end = len(text) if end is None else end
    i = start
    while i < end:
        ch = text[i]
        if ch == "#":
            yield i, "comment"
            i = _line_end(text, i)
        elif ch in "\"'":
            yield i, "string"
            match = _STRING.match(text, i)
            i = match.end() if match else end
        else:
            yield i, "code"
            i += 1


def _line_end(text: str, i: int) -> int:
    end = text.find("\n", i)
    return len(text) if end == -1 else end


def _inline_array(text: str) -> "int | None":
    """Where the root `mcp_servers = [` opens its array, or None."""
    code = {i for i, _ in _code(text)}
    first_table = next((header.start for header in _headers(text)), len(text))
    found = (m.end() - 1 for m in _INLINE_ARRAY.finditer(text, 0, first_table))
    return next((i for i in found if i in code), None)


def _inline_tables(text: str, opening: int) -> "tuple[list[tuple[int, int]], int]":
    """The span of each inline table directly in the array opening at OPENING,
    and where the array closes."""
    depth, start, spans = 0, opening, []
    for i, ch in _code(text, opening):
        depth += _DEPTH.get(ch, 0)
        if ch == "{" and depth == 2:
            start = i
        elif ch == "}" and depth == 1:
            spans.append((start, i + 1))
        elif depth == 0:
            return spans, i
    raise Unrewritable(f"Vibe's `mcp_servers` array never closes — {SERVER} not written")


class _Header(NamedTuple):
    """A table header: where its line starts and ends, its parsed key path,
    and whether it opens an array of tables."""

    start: int
    line_end: int
    path: "tuple[str, ...]"
    array: bool


def _headers(text: str) -> "list[_Header]":
    """Every table header of TEXT, in order."""
    depth, found = 0, []
    for i, ch in _code(text):
        line = text.rfind("\n", 0, i) + 1
        if ch == "[" and depth == 0 and not text[line:i].strip():
            end = _line_end(text, i)
            found.append(_Header(line, end, *_key_path(text[i:end].rstrip("\r"))))
        depth += _DEPTH.get(ch, 0)
    return found


def _key_path(header: str) -> "tuple[tuple[str, ...], bool]":
    """The key path a header line names, and whether it is `[[...]]`."""
    node, path = load_toml(header, "a table header"), []
    while isinstance(node, dict) and len(node) == 1:
        key, node = next(iter(node.items()))
        path.append(key)
        if isinstance(node, list):
            return tuple(path), True
    return tuple(path), False


def _blocks(text: str) -> "list[tuple[_Header, int]]":
    """Each `[[mcp_servers]]` table, and where it ends, its sub-tables included."""
    headers = _headers(text) + [_Header(len(text), len(text), (), False)]
    return [(header, next(later.start for later in headers[k + 1:] if not _sub_table(later)))
            for k, header in enumerate(headers[:-1]) if header.path == ("mcp_servers",) and header.array]


def _sub_table(header: "_Header") -> bool:
    return header.path[:1] == ("mcp_servers",) and len(header.path) > 1
