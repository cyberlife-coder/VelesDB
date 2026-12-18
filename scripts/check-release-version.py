#!/usr/bin/env python3
"""Refuse a release version that is not the version of the checked-out tree.

Every publisher that takes a version runs this before it pushes anything:
release.yml and release-memory.yml in `validate`, docker-publish.yml and
release-mcpb.yml in their first job, which every pushing job needs. A version
passes when it is `X.Y.Z` or `X.Y.Z-<pre-release>`, with no leading `v`, and
the train's manifest says either that exact version or its `X.Y.Z`:

* workspace train (`vX.Y.Z` tags): `[workspace.package] version` in Cargo.toml;
* memory train (`velesdb-memory-vX.Y.Z` tags): `[package] version` in
  crates/velesdb-memory/Cargo.toml.

So a manual dispatch cannot tag some other tree as an already-released
version, and a pre-release cannot be cut from a tree that is not that release.

With `--tags-file` (the output of `git ls-remote --tags --refs`), it also
decides whether this version may move `latest`: only a final version at least
as high as every final tag of its train does. A backport, or a pre-release,
never moves it. The decision is written as `latest=true|false` to
$GITHUB_OUTPUT when that variable is set.

Exit 0 when the version passes, 1 when it is refused.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
import tomllib
from pathlib import Path

# SemVer: dot-separated pre-release identifiers, none empty.
VERSION = re.compile(r"^(?P<core>[0-9]+\.[0-9]+\.[0-9]+)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$")
FINAL = re.compile(r"^(?P<major>[0-9]+)\.(?P<minor>[0-9]+)\.(?P<patch>[0-9]+)$")

# train -> (manifest, the table holding its version, tag prefix)
TRAINS = {
    "workspace": ("Cargo.toml", ("workspace", "package"), "v"),
    "memory": ("crates/velesdb-memory/Cargo.toml", ("package",), "velesdb-memory-v"),
}


def version_problem(version: str, manifest: str) -> "str | None":
    """Why `version` is not a release of a tree whose manifest says `manifest`."""
    match = VERSION.match(version)
    if match is None:
        return f"{version!r} is not X.Y.Z or X.Y.Z-<pre-release> (no leading v, no build metadata)"
    if manifest not in (version, match.group("core")):
        return f"{version!r} is not this tree's version: the manifest says {manifest!r}"
    return None


def manifest_version(root: Path, train: str) -> str:
    path, table, _ = TRAINS[train]
    data = tomllib.loads((root / path).read_text(encoding="utf-8"))
    for key in table:
        data = data[key]
    return str(data["version"])


def read_tags(text: str) -> "list[str]":
    """Tag names from `git ls-remote --tags --refs` output, or one name per line."""
    names = (line.split()[-1] for line in text.splitlines() if line.strip())
    return [name.removeprefix("refs/tags/") for name in names]


def moves_latest(version: str, tags: "list[str]", prefix: str) -> bool:
    """Whether `version` is a final release at least as high as every final tag of its train."""
    final = FINAL.match(version)
    if final is None:
        return False
    released = (FINAL.match(tag[len(prefix):]) for tag in tags if tag.startswith(prefix))
    ours = tuple(map(int, final.groups()))
    return all(ours >= tuple(map(int, match.groups())) for match in released if match)


def main(argv: "list[str] | None" = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--train", choices=sorted(TRAINS), required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument("--tags-file", type=Path)
    args = parser.parse_args(argv)
    problem = version_problem(args.version, manifest_version(args.root, args.train))
    if problem:
        print(f"::error::{problem}. Dispatch from the tree of that release, or bump and tag it first.")
        return 1
    print(f"{args.version} is this tree's {args.train} version.")
    if args.tags_file is not None:
        tags = read_tags(args.tags_file.read_text(encoding="utf-8"))
        latest = moves_latest(args.version, tags, TRAINS[args.train][2])
        print(f"latest={'true' if latest else 'false'}")
        _output(f"latest={'true' if latest else 'false'}\n")
    return 0


def _output(line: str) -> None:
    target = os.environ.get("GITHUB_OUTPUT")
    if target:
        with open(target, "a", encoding="utf-8") as handle:
            handle.write(line)


if __name__ == "__main__":
    sys.exit(main())
