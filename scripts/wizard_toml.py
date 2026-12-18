"""TOML the install wizard writes: values rendered, Codex's and Vibe's
velesdb-memory server rewritten, and every rewrite parsed back before it is
written.

Codex's server is the `[mcp_servers.velesdb-memory]` table, whose body is
replaced.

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
and is created even where Python has no TOML parser.
"""

from __future__ import annotations

import re
from typing import Callable

from wizard_mcp_config import CODEX_HEADER, SERVER, NoTomlParser, Unreadable, is_server, load_toml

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
_HEADER = re.compile(r"\[\[?[^\]#]*\]\]?")
_TABLES = "[[mcp_servers]]"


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
    to ENTRY; CREATED when there was no config. Raises Unreadable when the
    result would be anything else, NoTomlParser when it cannot be checked."""
    body = [f"{toml_key(key)} = {toml_value(value)}" for key, value in entry.items()]
    expected = {**table, "mcp_servers": {**table.get("mcp_servers", {}), SERVER: entry}}
    return _parsed_back(_replace_section(text, CODEX_HEADER, body), expected.__eq__, created)


def rewrite_vibe(text: str, table: dict, entry: dict, created: bool) -> str:
    """rewrite_codex, for Vibe's array of servers."""
    new = _with_entry(text, table, entry) if text.strip() else _table(entry)
    return _parsed_back(new, lambda after: _parts(after) == ([entry], *_parts(table)[1:]), created)


def _parsed_back(text: str, accepts: "Callable[[dict], bool]", created: bool) -> str:
    try:
        after = load_toml(text, "the rewritten config")
    except NoTomlParser:
        if created:
            return text
        raise
    if not accepts(after):
        raise Unreadable(f"the rewrite would change more than {SERVER}'s entry — not written")
    return text


def _with_entry(text: str, table: dict, entry: dict) -> str:
    if "mcp_servers" not in table:
        return _appended(text, entry)
    opening = _inline_array(text)
    if opening is not None:
        return _set_inline(text, opening, entry)
    blocks = _blocks(text)
    if blocks:
        return _set_block(text, blocks, entry)
    raise Unreadable(f"cannot find where Vibe's config spells `mcp_servers` — {SERVER} not written")


def _set_inline(text: str, opening: int, entry: dict) -> str:
    spans, closing = _inline_tables(text, opening)
    found = _named(text, spans, lambda span: load_toml(f"x = {span}", "an inline table")["x"])
    if found:
        return text[:found[0]] + toml_value(entry) + text[found[1]:]
    return text[:closing] + _separator(text, opening, closing) + toml_value(entry) + " " + text[closing:]


def _set_block(text: str, blocks: "list[tuple[int, int]]", entry: dict) -> str:
    found = _named(text, blocks, lambda block: load_toml(block, "a table")["mcp_servers"][0])
    if not found:
        return _appended(text, entry)
    start, end = found
    return text[:start] + _table(entry) + ("\n" if end < len(text) else "") + text[end:]


def _named(text: str, spans: "list[tuple[int, int]]", parse: "Callable[[str], object]") -> "tuple[int, int] | None":
    """The span whose parsed element is named velesdb-memory, or None."""
    return next((span for span in spans if _names_server(parse, text[span[0]:span[1]])), None)


def _names_server(parse: "Callable[[str], object]", span: str) -> bool:
    try:
        return is_server(parse(span))
    except (ValueError, LookupError):
        return False


def _appended(text: str, entry: dict) -> str:
    """A `[[mcp_servers]]` table after the rest: valid wherever the file
    ends, whatever table it ends in."""
    return text + ("" if text.endswith("\n") else "\n") + "\n" + _table(entry)


def _table(entry: dict) -> str:
    return _TABLES + "\n" + "".join(f"{toml_key(key)} = {toml_value(value)}\n" for key, value in entry.items())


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


def _code(text: str, start: int = 0, end: "int | None" = None):
    """(index, character) of TEXT[START:END] outside strings and comments."""
    end = len(text) if end is None else end
    i = start
    while i < end:
        ch = text[i]
        if ch == "#":
            i = _line_end(text, i)
        elif ch in "\"'":
            match = _STRING.match(text, i)
            i = match.end() if match else end
        else:
            yield i, ch
            i += 1


def _line_end(text: str, i: int) -> int:
    end = text.find("\n", i)
    return len(text) if end == -1 else end


def _inline_array(text: str) -> "int | None":
    """Where the root `mcp_servers = [` opens its array, or None."""
    code = {i for i, _ in _code(text)}
    first_table = next((start for start, _ in _headers(text)), len(text))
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
    raise Unreadable(f"Vibe's `mcp_servers` array never closes — {SERVER} not written")


def _headers(text: str) -> "list[tuple[int, str]]":
    """(line start, header with its spaces removed) of every table header."""
    depth, found = 0, []
    for i, ch in _code(text):
        line = text.rfind("\n", 0, i) + 1
        if ch == "[" and depth == 0 and not text[line:i].strip():
            header = _HEADER.match(text, i)
            found.append((line, re.sub(r"\s", "", header.group(0)) if header else ""))
        depth += _DEPTH.get(ch, 0)
    return found


def _blocks(text: str) -> "list[tuple[int, int]]":
    """The span of each `[[mcp_servers]]` table, its sub-tables included."""
    headers = _headers(text) + [(len(text), "")]
    return [(start, next(end for end, later in headers[k + 1:] if not _sub_table(later)))
            for k, (start, name) in enumerate(headers[:-1]) if name == _TABLES]


def _sub_table(header: str) -> bool:
    return header.startswith(("[mcp_servers.", "[[mcp_servers."))


def _replace_section(text: str, header: str, new_body_lines: "list[str]") -> str:
    """Replace the body of a TOML table section with new lines, anchored on
    lines starting with '[' — safe even if the old body contains '[' in a
    value (e.g. args = ["--http"])."""
    lines = text.splitlines()
    out: list[str] = []
    i = 0
    replaced = False
    while i < len(lines):
        if lines[i].strip() == header:
            out.append(header)
            out.extend(new_body_lines)
            i += 1
            while i < len(lines) and not lines[i].startswith("["):
                i += 1  # skip old body
            replaced = True
            continue
        out.append(lines[i])
        i += 1
    if not replaced:
        if out and out[-1].strip():
            out.append("")
        out.append(header)
        out.extend(new_body_lines)
    return "\n".join(out) + "\n"
