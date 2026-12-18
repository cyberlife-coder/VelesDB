"""The one reader of the files the version tools read, and their one error boundary.

The stamp guard, the sync check, the docs freshness guard and both release
bumpers read pages, JSON documents and the two manifests that own a
version. Each read goes through this module, so a file they cannot read is
one named refusal with its path (`UnreadableSource`): a page that is not
UTF-8, a document that is not JSON, a manifest whose version has no release
parts (`version = "banana"`), or a file the system will not open. `run` is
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


def read_page(path: Path) -> str:
    """The text of `path`, read as UTF-8 (a CRLF kept as it is written)."""
    try:
        data = path.read_bytes()
    except OSError as error:
        raise UnreadableSource(path, f"cannot be read ({error.strerror or error})") from None
    return decode(data, path).replace("\r\n", "\n").replace("\r", "\n")


def parse_json(text: str, where: "Path | str") -> object:
    """The JSON document `text`, the file it came from named when it is not one."""
    try:
        return json.loads(text)
    except json.JSONDecodeError as error:
        raise UnreadableSource(where, f"is not JSON ({error.msg}, line {error.lineno} column {error.colno})") from None


def read_json(path: Path) -> object:
    """The JSON document at `path`."""
    return parse_json(read_page(path), path)


def declared_version(text: str, where: "Path | str", train: str) -> "str | None":
    """The `version = "…"` a manifest's `text` declares for `train` (the
    workspace's under `[workspace.package]` when it has one); None when it
    names none. A version with no release parts is refused by name."""
    start = text.find(SECTIONS[train]) if SECTIONS[train] else -1
    m = VERSION_LINE_RE.search(text, start if start >= 0 else 0)
    if m and release_parts(m.group(1)) is None:
        raise UnreadableSource(where, f"version {m.group(1)!r} is no version: X.Y.Z, with an optional label")
    return m.group(1) if m else None


def train_versions(root: Path) -> "dict[str, str | None]":
    """The version each train's manifest declares, or None for a manifest the tree does not hold."""
    return {
        train: declared_version(read_page(root / rel), root / rel, train) if (root / rel).is_file() else None
        for train, rel in MANIFESTS.items()
    }


def owned_version(root: Path, train: str) -> str:
    """The version the manifest of `train` declares, refused by name when it declares none."""
    path = root / MANIFESTS[train]
    version = declared_version(read_page(path), path, train)
    if version is None:
        raise UnreadableSource(path, "declares no version")
    return version


def run(tool: str, main: "Callable[[], int]") -> int:
    """`main()`, with a file it cannot read turned into one named refusal and exit 1."""
    try:
        return main()
    except (UnreadableSource, UnreadableVersion, RuntimeError) as error:
        print(f"{tool}: cannot read {error}", file=sys.stderr)
    except (UnicodeDecodeError, json.JSONDecodeError, OSError) as error:
        print(f"{tool}: cannot read the tree: {error}", file=sys.stderr)
    return 1
