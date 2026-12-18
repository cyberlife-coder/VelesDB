"""JSON as the harnesses write it, read tolerantly and rewritten in place.

Zed's settings.json and OpenCode's opencode.json are JSONC: `//` and `/* */`
comments, and trailing commas. One tolerant reader serves every JSON config:
plain() blanks the comments and trailing commas, keeping every other
character at its offset, and the result is plain JSON.

set_member() is the one JSON writer. It does not re-render the file: it
splices one member, `section.key`, replacing only that member's value, or
inserting it (and the section, when there is none) after the last member,
in the file's own indentation. Every other byte stays as it was: comments,
blank lines, key order, spacing. The result is parsed back and must be the
document with that one member set; anything else, like a section or a key
written twice, is a ValueError, and nothing is written.
"""

from __future__ import annotations

import copy
import json
import re

#: A string, or a comment: blanked unless it is a string.
_COMMENT = re.compile(r'"(?:[^"\\\n]|\\.)*"|//[^\n]*|/\*.*?\*/', re.S)
#: A string, or a comma whose next character, after whitespace, closes.
_TRAILING_COMMA = re.compile(r'"(?:[^"\\\n]|\\.)*"|,(?=\s*[}\]])')
_DECODER = json.JSONDecoder()


def plain(text: str) -> str:
    """TEXT with its comments and trailing commas blanked (newlines kept):
    plain JSON, with every other character at its offset."""
    return _TRAILING_COMMA.sub(_blank, _COMMENT.sub(_blank, text))


def _blank(match: "re.Match[str]") -> str:
    found = match.group(0)
    return found if found.startswith('"') else re.sub(r"[^\n]", " ", found)


def loads(text: str) -> object:
    """TEXT, JSON with comments and trailing commas, parsed. Raises ValueError."""
    return json.loads(plain(text))


def set_member(text: str, section: str, key: str, value: object) -> str:
    """TEXT, a JSON object, with TEXT[SECTION][KEY] set to VALUE and nothing
    else changed. Raises ValueError when no such splice is safe."""
    if not plain(text).strip():
        return json.dumps({section: {key: value}}, indent=2, ensure_ascii=False) + "\n"
    before = loads(text)
    after = _spliced(text, plain(text), section, key, value)
    expected = copy.deepcopy(before)
    expected.setdefault(section, {})[key] = value
    if loads(after) != expected:
        raise ValueError(f"setting `{section}.{key}` in place would change more than that entry")
    return after


def _spliced(text: str, code: str, section: str, key: str, value: object) -> str:
    root = _object(code, _space(code, 0))
    found = _member(root, section)
    if found is None:
        return _insert(text, root, section, {key: value})
    servers = _object(code, found.start)
    ours = _member(servers, key)
    if ours is None:
        return _insert(text, servers, key, value)
    return text[:ours.start] + _render(value, _indent(text, ours.key), _unit(text)) + text[ours.end:]


class _Member:
    """A member of a JSON object: its key, and the offsets of its key and value."""

    def __init__(self, name: str, key: int, start: int, end: int):
        self.name, self.key, self.start, self.end = name, key, start, end


class _Object:
    """A JSON object: its members, and the offsets of its braces."""

    def __init__(self, opening: int, members: "list[_Member]", closing: int):
        self.opening, self.members, self.closing = opening, members, closing


def _object(code: str, opening: int) -> _Object:
    """The object whose `{` is at OPENING in CODE (plain, valid JSON)."""
    if code[opening:opening + 1] != "{":
        raise ValueError("not a JSON object")
    members, i = [], _space(code, opening + 1)
    while code[i] != "}":
        name, colon = _DECODER.raw_decode(code, i)
        start = _space(code, _space(code, colon) + 1)
        end = _DECODER.raw_decode(code, start)[1]
        members.append(_Member(name, i, start, end))
        i = _space(code, end)
        i = _space(code, i + 1) if code[i] == "," else i
    return _Object(opening, members, i)


def _space(code: str, i: int) -> int:
    while i < len(code) and code[i] in " \t\r\n":
        i += 1
    return i


def _member(obj: _Object, name: str) -> "_Member | None":
    found = [member for member in obj.members if member.name == name]
    if len(found) > 1:
        raise ValueError(f"`{name}` is written {len(found)} times — which one counts is not ours to pick")
    return found[0] if found else None


def _insert(text: str, obj: _Object, name: str, value: object) -> str:
    """TEXT with NAME: VALUE added as the last member of OBJ."""
    unit = _unit(text)
    if obj.members:
        last = obj.members[-1]
        indent = _indent(text, last.key)
        if not _starts_line(text, last.key):
            return text[:last.end] + f", {json.dumps(name)}: {json.dumps(value, ensure_ascii=False)}" + text[last.end:]
        return text[:last.end] + f",\n{indent}{json.dumps(name)}: {_render(value, indent, unit)}" + text[last.end:]
    outer = _indent(text, obj.opening)
    indent = outer + unit
    closing = "" if "\n" in text[obj.opening:obj.closing] else "\n" + outer
    member = f"\n{indent}{json.dumps(name)}: {_render(value, indent, unit)}{closing}"
    return text[:obj.opening + 1] + member + text[obj.opening + 1:]


def _render(value: object, indent: str, unit: str) -> str:
    """VALUE as JSON in the file's indentation UNIT, its lines after the first
    indented as the line its key is on."""
    return json.dumps(value, indent=unit, ensure_ascii=False).replace("\n", "\n" + indent)


def _line_start(text: str, i: int) -> int:
    return text.rfind("\n", 0, i) + 1


def _indent(text: str, i: int) -> str:
    """The whitespace that starts the line holding offset I."""
    line = text[_line_start(text, i):i]
    return line[:len(line) - len(line.lstrip(" \t"))]


def _starts_line(text: str, i: int) -> bool:
    return not text[_line_start(text, i):i].strip()


def _unit(text: str) -> str:
    """The file's indentation step: that of its first indented member, else
    two spaces."""
    found = re.search(r'\n([ \t]+)"', text)
    return found.group(1) if found else "  "
