#!/usr/bin/env python3
"""Refuse a release version unless the checked-out commit is that version's tag.

Every publisher that takes a version runs this before it pushes anything:
release.yml and release-memory.yml in `validate`, docker-publish.yml in
`check` and release-mcpb.yml in `version`, which every pushing job needs to
have SUCCEEDED. A version passes only when all of these hold:

* it is SemVer 2.0 `X.Y.Z` or `X.Y.Z-<pre-release>`: no leading `v`, no build
  metadata, no leading zero in a number (pre-release numbers included);
* the train's manifest says that exact version or its `X.Y.Z` -- the
  workspace's `[workspace.package]` for `vX.Y.Z` tags, the
  `velesdb-memory` crate's `[package]` for `velesdb-memory-vX.Y.Z`;
* the version's tag exists in `--tags-file` (the output of `git ls-remote
  --tags`, peeled entries included) and names, peeled through an annotated
  tag, the checked-out commit (`--head`, by default `git rev-parse HEAD`).

The last rule is what ties a version to a commit: comparing strings alone
let any tree whose manifest says X -- `develop` right after the X release --
be published again as X. A missing, empty or unreadable tags file, or a
missing tag, refuses (fail closed). Both real paths satisfy it: a tag push
checks out the tag, and tag-release.yml dispatches with `--ref <tag>`.

Then it decides whether the version moves `latest`: only a final version at
least as high as every final tag of its train does; a backport or a
pre-release never does. It writes `latest=true|false` to $GITHUB_OUTPUT when
that variable is set, and only when the version passed.

Exit 0 when the version passes, 1 when it is refused.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

NUMBER = r"(?:0|[1-9][0-9]*)"
# A pre-release identifier: a number without a leading zero, or alphanumerics
# with at least one non-digit (SemVer 2.0 section 9).
IDENTIFIER = rf"(?:{NUMBER}|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)"
VERSION = re.compile(rf"(?P<core>{NUMBER}\.{NUMBER}\.{NUMBER})(?:-{IDENTIFIER}(?:\.{IDENTIFIER})*)?")
FINAL = re.compile(rf"(?P<major>{NUMBER})\.(?P<minor>{NUMBER})\.(?P<patch>{NUMBER})")
PEELED = "^{}"

# train -> (manifest, the table holding its version, tag prefix)
TRAINS = {
    "workspace": ("Cargo.toml", ("workspace", "package"), "v"),
    "memory": ("crates/velesdb-memory/Cargo.toml", ("package",), "velesdb-memory-v"),
}


def version_problem(version: str, manifest: str) -> "str | None":
    """Why `version` is not a release of a tree whose manifest says `manifest`."""
    match = VERSION.fullmatch(version)
    if match is None:
        return f"{version!r} is not SemVer X.Y.Z or X.Y.Z-<pre-release> (no leading v, no build metadata)"
    if manifest not in (version, match.group("core")):
        return f"{version!r} is not this tree's version: the manifest says {manifest!r}"
    return None


def manifest_version(root: Path, train: str) -> str:
    path, table, _ = TRAINS[train]
    data = tomllib.loads((root / path).read_text(encoding="utf-8"))
    for key in table:
        data = data[key]
    return str(data["version"])


def read_refs(text: str) -> "dict[str, str]":
    """`git ls-remote --tags` output as {ref name without refs/tags/: object}."""
    pairs = (line.split() for line in text.splitlines() if line.strip())
    return {ref.removeprefix("refs/tags/"): sha for sha, ref in (pair[:2] for pair in pairs if len(pair) >= 2)}


def tag_commit(refs: "dict[str, str]", tag: str) -> "str | None":
    """The commit `tag` names: its peeled entry when annotated, else its own object."""
    return refs.get(tag + PEELED) or refs.get(tag)


def tag_names(refs: "dict[str, str]") -> "list[str]":
    return sorted({name.removesuffix(PEELED) for name in refs})


def moves_latest(version: str, tags: "list[str]", prefix: str) -> bool:
    """Whether `version` is a final release at least as high as every final tag of its train."""
    final = FINAL.fullmatch(version)
    if final is None:
        return False
    released = (FINAL.fullmatch(tag[len(prefix):]) for tag in tags if tag.startswith(prefix))
    ours = tuple(map(int, final.groups()))
    return all(ours >= tuple(map(int, match.groups())) for match in released if match)


def commit_problem(refs: "dict[str, str]", tag: str, head: str) -> "str | None":
    """Why the checked-out commit `head` is not the commit `tag` names."""
    if not refs:
        return "the tag list is empty: the version cannot be tied to a commit"
    named = tag_commit(refs, tag)
    if named is None:
        return f"tag {tag} does not exist: tag the release commit first"
    if named != head:
        return f"tag {tag} names {named}, not the checked-out commit {head}: dispatch with --ref {tag}"
    return None


def main(argv: "list[str] | None" = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--train", choices=sorted(TRAINS), required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--tags-file", type=Path, required=True)
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument("--head", help="the checked-out commit; `git rev-parse HEAD` by default")
    args = parser.parse_args(argv)
    problem, refs = refusal(args)
    if problem:
        print(f"::error::{problem}")
        return 1
    prefix = TRAINS[args.train][2]
    print(f"{args.version} is the checked-out commit's {args.train} version, tagged {prefix}{args.version}.")
    latest = "true" if moves_latest(args.version, tag_names(refs), prefix) else "false"
    print(f"latest={latest}")
    _output(f"latest={latest}\n")
    return 0


def refusal(args: argparse.Namespace) -> "tuple[str | None, dict[str, str]]":
    """Why the version is refused (None when it passes), and the tags read."""
    problem = version_problem(args.version, manifest_version(args.root, args.train))
    if problem:
        return problem, {}
    try:
        refs = read_refs(args.tags_file.read_text(encoding="utf-8"))
        head = args.head or _head(args.root)
    except (OSError, subprocess.CalledProcessError) as error:
        return f"cannot read the tags or the checked-out commit: {error}", {}
    return commit_problem(refs, TRAINS[args.train][2] + args.version, head), refs


def _head(root: Path) -> str:
    out = subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True, text=True, check=True)
    return out.stdout.strip()


def _output(line: str) -> None:
    target = os.environ.get("GITHUB_OUTPUT")
    if target:
        with open(target, "a", encoding="utf-8") as handle:
            handle.write(line)


if __name__ == "__main__":
    sys.exit(main())
