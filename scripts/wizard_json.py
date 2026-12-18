"""JSON as the harnesses write it, read tolerantly and rewritten in place.

Zed's settings.json and OpenCode's opencode.json are JSONC: `//` and `/* */`
comments, and trailing commas. One tolerant reader serves every JSON config:
plain() blanks the comments and trailing commas, keeping every other
character at its offset, and the result is plain JSON.

set_member() is the one JSON writer. It does not re-render the file: it
splices one member, `<path>.key`, replacing only that member's value, or
inserting it (and the objects of PATH that are missing) after the last
member, in the file's own indentation. remove_member() takes one member out
the same way. Every other byte stays as it was: comments, blank lines, key
order, spacing. The result is parsed back and must be the document with
that one member set or removed; anything else, like a key written twice, is
a ValueError, and nothing is written.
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
    """TEXT, JSON with comments and trailing commas, parsed: a text with no
    value, empty or comments only, is an empty document, {}. Raises
    ValueError."""
    code = plain(text)
    return json.loads(code) if code.strip() else {}


def set_member(text: str, path: "tuple[str, ...]", key: str, value: object) -> str:
    """TEXT, a JSON object, with the member KEY of the object at PATH set to
    VALUE and nothing else changed. Raises ValueError when no such splice is
    safe."""
    if not plain(text).strip():  # an empty document: its comments, then the object
        document = json.dumps(_nested(path, {key: value}), indent=2, ensure_ascii=False) + "\n"
        return (text.rstrip("\n") + "\n" if text.strip() else "") + document
    expected = copy.deepcopy(loads(text))
    holder = expected
    for name in path:
        holder = holder.setdefault(name, {})
    holder[key] = value
    return _checked(_spliced(text, plain(text), path, key, value), expected, path, key)


def remove_member(text: str, path: "tuple[str, ...]", key: str) -> str:
    """TEXT without the member KEY of the object at PATH (_without), every
    other comment and byte kept. Raises ValueError when no such splice is safe."""
    code, expected = plain(text), copy.deepcopy(loads(text))
    holder, obj = expected, _object(code, _space(code, 0))
    for name in path:
        holder, obj = holder[name], _object(code, _found(obj, name).start)
    del holder[key]
    return _checked(_without(text, obj.members, obj.members.index(_found(obj, key))), expected, path, key)


def _without(text: str, members: "list[_Member]", k: int) -> str:
    """TEXT without MEMBERS[K]: its comma when one follows it, else (the last
    of several) the comma before it. Alone on its lines, the member goes
    with them and the comment that ends them; on a line it shares, with the
    spaces before it (after it, when it is the first), the rest of the
    line as it was."""
    member, code = members[k], _uncommented(text)
    comma = _comma_after(code, member.end)
    previous = None if comma is not None or k == 0 else _comma_after(code, members[k - 1].end)
    end = member.end if comma is None else comma + 1
    lines = _own_lines(text, code, member.key, end)
    if lines is not None:
        start, end = lines
        if previous is None:
            return text[:start] + text[end:]
        return text[:previous] + text[previous + 1:start] + text[end:]
    if previous is not None:
        return text[:previous] + text[member.end:]
    if k == 0:
        return text[:member.key] + text[_spaces_end(text, end):]
    return text[:len(text[:member.key].rstrip(" \t"))] + text[end:]


def _own_lines(text: str, code: str, key: int, end: int) -> "tuple[int, int] | None":
    """The lines from KEY's to END's, their end included, when a member holds
    them alone: only indentation before KEY, a comment or blanks after END."""
    line_end = _trivia_to_line_end(code, end)
    if line_end is None or not _starts_line(text, key):
        return None
    return _line_start(text, key), min(line_end + 1, len(text))


def _spaces_end(text: str, i: int) -> int:
    while i < len(text) and text[i] in " \t":
        i += 1
    return i


def _uncommented(text: str) -> str:
    """TEXT with its comments blanked, its commas, trailing ones too, kept."""
    return _COMMENT.sub(_blank, text)


def _comma_after(code: str, i: int) -> "int | None":
    """The offset of the comma that follows offset I in CODE (_uncommented),
    if one does."""
    j = _space(code, i)
    return j if j < len(code) and code[j] == "," else None


def _trivia_to_line_end(code: str, i: int) -> "int | None":
    """The end of I's line when only spaces or comments (blank in CODE)
    follow I on it, else None."""
    line_end = code.find("\n", i)
    line_end = len(code) if line_end < 0 else line_end
    return None if code[i:line_end].strip() else line_end


def _checked(after: str, expected: object, path: "tuple[str, ...]", key: str) -> str:
    if loads(after) != expected:
        raise ValueError(f"changing `{'.'.join((*path, key))}` in place would change more than that entry")
    return after


def _nested(path: "tuple[str, ...]", value: object) -> object:
    for name in reversed(path):
        value = {name: value}
    return value


def _found(obj: "_Object", name: str) -> "_Member":
    member = _member(obj, name)
    if member is None:
        raise ValueError(f"no `{name}` to change")
    return member


def _spliced(text: str, code: str, path: "tuple[str, ...]", key: str, value: object) -> str:
    obj = _object(code, _space(code, 0))
    for k, name in enumerate(path):
        found = _member(obj, name)
        if found is None:
            return _insert(text, obj, name, _nested(path[k + 1:], {key: value}))
        obj = _object(code, found.start)
    ours = _member(obj, key)
    if ours is None:
        return _insert(text, obj, key, value)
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
        return _after(text, last, f"\n{indent}{json.dumps(name)}: {_render(value, indent, unit)}")
    outer = _indent(text, obj.opening)
    indent = outer + unit
    closing = "" if "\n" in text[obj.opening:obj.closing] else "\n" + outer
    member = f"\n{indent}{json.dumps(name)}: {_render(value, indent, unit)}{closing}"
    return text[:obj.opening + 1] + member + text[obj.opening + 1:]


def _after(text: str, member: "_Member", rendered: str) -> str:
    """TEXT with RENDERED, a new member on its own line, after MEMBER: after
    MEMBER's comma and the comment that ends its line, which stay MEMBER's."""
    code = _uncommented(text)
    comma = _comma_after(code, member.end)
    line_end = _trivia_to_line_end(code, member.end if comma is None else comma + 1)
    if line_end is None:
        return text[:member.end] + "," + rendered + text[member.end:]
    separator = "," if comma is None else ""
    return text[:member.end] + separator + text[member.end:line_end] + rendered + text[line_end:]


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
