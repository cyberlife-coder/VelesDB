"""The one reader of the files the version tools read, and their one error boundary.

The stamp guard, the sync check, the docs freshness guard and both release
bumpers read pages, JSON documents and the two manifests that own a
version. Each read goes through this module, so a file they cannot read is
one named refusal with its path (`UnreadableSource`): a page that is not
UTF-8, a file that is missing or a directory, a document that is not JSON or holds another type than its reader
expects at a key it reads (`check_shape`: a list where an object is, a
string where a list is), a manifest whose version has no release parts
(`version = "banana"`), or a file the system will not open. `run` is
the boundary each tool's entry point goes through: a refusal is printed on
one line, named by the tool and the path, and the tool exits 1, never with
a traceback. A rule that cannot apply to a file it reads (a `RuntimeError`
naming it) is reported the same way.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import Callable

from doc_version_claims import MEMORY, WORKSPACE, UnreadableVersion, release_parts

#: The manifest that owns the version of each train, relative to the root.
MANIFESTS = {WORKSPACE: "Cargo.toml", MEMORY: "crates/velesdb-memory/Cargo.toml"}
#: The section of each manifest its train's version stands under, if any.
SECTIONS = {WORKSPACE: "[workspace.package]", MEMORY: ""}
VERSION_LINE_RE = re.compile(r'^version\s*=\s*"([^"]*)"', re.MULTILINE)


class UnreadableSource(ValueError):
    """A file a version tool cannot read, named with its path."""

    def __init__(self, path: "Path | str", reason: str) -> None:
        super().__init__(f"{path}: {reason}")


def decode(data: bytes, where: "Path | str") -> str:
    """`data` read as UTF-8, the file it came from named when it is not."""
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as error:
        raise UnreadableSource(where, f"is not UTF-8 (byte {error.start}: {error.reason})") from None


#: A line end as a file writes it.
LINE_END_RE = re.compile(r"\r\n|\r|\n")


def _raw(path: Path) -> str:
    """The text of `path`, read as UTF-8, its line ends as they are written."""
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        raise UnreadableSource(path, "it is missing") from None
    except IsADirectoryError:
        raise UnreadableSource(path, "it is a directory") from None
    except OSError as error:
        raise UnreadableSource(path, f"the system will not open it ({error.strerror or error})") from None
    return decode(data, path)


def read_page(path: Path) -> str:
    """The text of `path`, read as UTF-8, each line end (CRLF, CR or LF)
    read as LF, so a rule matches a page whatever its ends: `write_page`
    writes each line back with the end it had."""
    return LINE_END_RE.sub("\n", _raw(path))


def with_line_ends(raw: str, text: str) -> str:
    """`text` (LF ends) with the line ends of `raw`, the file it was read
    from: line for line when it holds as many lines, else the end most of
    `raw`'s lines have."""
    ends = LINE_END_RE.findall(raw)
    lines = text.split("\n")
    if len(ends) != len(lines) - 1:
        ends = [max(("\n", "\r\n", "\r"), key=ends.count)] * (len(lines) - 1)
    return "".join(line + end for line, end in zip(lines, ends + [""]))


def write_page(path: Path, text: str) -> bool:
    """Write `text` (as `read_page` reads a page) to `path`, each line with
    the end it has there, when it differs; whether it was written."""
    raw = _raw(path)
    if LINE_END_RE.sub("\n", raw) == text:
        return False
    path.write_bytes(with_line_ends(raw, text).encode("utf-8"))
    return True


#: The type each key a version tool reads must hold, by kind of document:
#: a key path (`*` for each item of a list) -> its type, a parent before its
#: children. A key a document does not hold is left to its reader.
SERVER_JSON = {(): dict, ("version",): str, ("packages",): list, ("packages", "*"): dict, ("packages", "*", "version"): str}
PACKAGE_JSON = {(): dict, ("version",): str}
OPENAPI_JSON = {(): dict, ("info",): dict, ("info", "version"): str}
NPM_LOCK_JSON = {(): dict, ("packages",): dict, ("packages", ""): dict, ("packages", "", "version"): str}
#: How a refusal names a JSON type.
JSON_TYPES = ((bool, "a boolean"), (dict, "an object"), (list, "a list"), (str, "a string"), ((int, float), "a number"))


def _json_type(value: object) -> str:
    return next((name for kind, name in JSON_TYPES if isinstance(value, kind)), "null")


def _key(label: str, key: str) -> str:
    """The name of `key` under `label`, as a refusal prints it."""
    if not key.isidentifier():
        return f"{label}[{json.dumps(key)}]"
    return key if label == "the document" else f"{label}.{key}"


def _values(data: object, path: "tuple[str, ...]", label: str = "the document") -> "list[tuple[str, object]]":
    """Each value at `path` in `data`, with its name: `*` stands for each item of a list."""
    if not path:
        return [(label, data)]
    key, rest = path[0], path[1:]
    if key == "*":
        items = list(enumerate(data)) if isinstance(data, list) else []
        return [found for index, item in items for found in _values(item, rest, f"{label}[{index}]")]
    if not isinstance(data, dict) or key not in data:
        return []
    return _values(data[key], rest, _key(label, key))


def check_shape(data: object, shape: "dict[tuple[str, ...], type]", where: "Path | str") -> object:
    """`data`, refused by its path and key when a key holds another type than `shape` expects."""
    for path, expected in shape.items():
        for label, value in _values(data, path):
            if not isinstance(value, expected):
                raise UnreadableSource(where, f"{label} is {_json_type(value)}, not {_json_type(expected())}")
    return data


def parse_json(text: str, where: "Path | str", shape: "dict[tuple[str, ...], type] | None" = None) -> object:
    """The JSON document `text`, the file it came from named when it is not
    one, or when a key holds another type than `shape` expects."""
    try:
        data = json.loads(text)
    except json.JSONDecodeError as error:
        raise UnreadableSource(where, f"is not JSON ({error.msg}, line {error.lineno} column {error.colno})") from None
    return check_shape(data, shape or {}, where)


def read_json(path: Path, shape: "dict[tuple[str, ...], type] | None" = None) -> object:
    """The JSON document at `path`, in the shape `shape` expects."""
    return parse_json(read_page(path), path, shape)


def declared_version(text: str, where: "Path | str", train: str) -> "str | None":
    """The `version = "…"` a manifest's `text` declares for `train` (the
    workspace's under `[workspace.package]` when it has one); None when it
    names none. A version with no release parts is refused by name."""
    start = text.find(SECTIONS[train]) if SECTIONS[train] else -1
    m = VERSION_LINE_RE.search(text, start if start >= 0 else 0)
    if m and release_parts(m.group(1)) is None:
        raise UnreadableSource(where, f"version {m.group(1)!r} is no version: X.Y.Z, with an optional label")
    return m.group(1) if m else None


def train_versions(root: Path) -> "dict[str, str]":
    """The version each train's manifest declares: a manifest that is
    missing, a directory, or declares none is refused by name."""
    return {train: owned_version(root, train) for train in MANIFESTS}


def owned_version(root: Path, train: str) -> str:
    """The version the manifest of `train` declares, refused by name when it declares none."""
    path = root / MANIFESTS[train]
    version = declared_version(read_page(path), path, train)
    if version is None:
        raise UnreadableSource(path, "declares no version")
    return version


def run(tool: str, main: "Callable[[], int]") -> int:
    """`main()`, with a file it cannot read, or a rule that cannot apply to a
    file it read, turned into one named refusal and exit 1: "cannot read"
    prefixes a path, never a finding."""
    try:
        return main()
    except UnreadableSource as error:
        print(f"{tool}: cannot read {error}", file=sys.stderr)
    except (UnreadableVersion, RuntimeError) as error:
        print(f"{tool}: {error}", file=sys.stderr)
    except (UnicodeDecodeError, json.JSONDecodeError, OSError) as error:
        print(f"{tool}: cannot read the tree: {error}", file=sys.stderr)
    return 1
