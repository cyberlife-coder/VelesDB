"""The one reader of the pages and the manifests the version tools read.

The docs freshness guard and the stamp guard read each page of the registry
and the two manifests that own a version through this module, so a file
they cannot read is one named refusal with its path (`UnreadableSource`): a
page that is not UTF-8, a manifest whose version has no release parts
(`version = "banana"`), or a file the system will not open.
"""

from __future__ import annotations

import re
from pathlib import Path

from doc_version_claims import MEMORY, WORKSPACE, release_parts

#: The manifest that owns the version of each train, relative to the root.
MANIFESTS = {WORKSPACE: "Cargo.toml", MEMORY: "crates/velesdb-memory/Cargo.toml"}
VERSION_LINE_RE = re.compile(r'^version\s*=\s*"([^"]*)"', re.MULTILINE)


class UnreadableSource(ValueError):
    """A file a version tool cannot read, named with its path."""

    def __init__(self, path: "Path | str", reason: str) -> None:
        super().__init__(f"{path}: {reason}")


def read_page(path: Path) -> str:
    """The text of `path`, read as UTF-8."""
    try:
        return path.read_text(encoding="utf-8")
    except UnicodeDecodeError as error:
        raise UnreadableSource(path, f"is not UTF-8 (byte {error.start}: {error.reason})") from None
    except OSError as error:
        raise UnreadableSource(path, f"cannot be read ({error.strerror or error})") from None


def manifest_version(path: Path, section: str = "") -> "str | None":
    """The `version = "…"` of a manifest, under `section` when it has one; None when it names none.
    A version with no release parts is refused by name."""
    text = read_page(path)
    start = text.find(section) if section else -1
    m = VERSION_LINE_RE.search(text, start if start >= 0 else 0)
    if m and release_parts(m.group(1)) is None:
        raise UnreadableSource(path, f"version {m.group(1)!r} is no version: X.Y.Z, with an optional label")
    return m.group(1) if m else None


def train_versions(root: Path) -> "dict[str, str | None]":
    """The version each train's manifest declares (the workspace's under
    `[workspace.package]`), or None for a manifest the tree does not hold."""
    sections = {WORKSPACE: "[workspace.package]", MEMORY: ""}
    return {
        train: manifest_version(root / rel, sections[train]) if (root / rel).is_file() else None
        for train, rel in MANIFESTS.items()
    }
