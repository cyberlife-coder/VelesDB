#!/usr/bin/env python3
"""Fail the build when a removal deferred to a major version has been skipped.

# Why this exists

`WalBatchConfig` was to be removed "at the next major". The next major shipped
two days after that was written — `v6.0.0`, 2026-09-02 — and did not remove it.
Nothing was broken and nobody was careless: the constraint lived in a doc
comment and in an issue (#2174), and neither is read by the thing that bumps a
version.

A deferred removal is a promise with a due date. This is the alarm clock. When
the workspace major reaches the version a removal was promised for, every site
listed below must be gone, or CI refuses the release that bumped it.

# Why it fails the bump rather than warning before it

Warning "the next major is near" needs someone to be listening at the right
moment, which is the failure mode that produced this file. Failing *on* the bump
needs nobody: the release commit that raises the major cannot go green until the
removal lands. The check is only as good as its list, and the list is short on
purpose — an entry is added when a removal is deliberately postponed, which is
rare and always a decision someone wrote down.

# Why the list may be empty

It is empty when nothing is owed, which is the normal state between promises.
The two entries this guard was written for — `[wal_batch]` (#2174) and the three
inert `[storage]` fields (#2087) — were removed ahead of 7.0.0, and an entry
whose removal has landed is deleted rather than left to pass forever. What
keeps the guard able to refuse while its own list is empty is `--registry`: the
refusal vectors in `scripts/guards.json` hand it a list on disk, inside the
tree they materialise, so the mechanism is proved without a fake promise in
the real one.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

#: Removals promised for a future major, and every site that must be gone.
#:
#: Each entry is `{"what", "remove_at_major", "issue", "sites"}`, with `sites` a
#: list of `(repo-relative path, needle)` pairs. A removal that leaves one site
#: behind is not done, which is why sites are listed individually rather than
#: as a single symbol: `WalBatchConfig` also had a field, an `ENGINE_SECTIONS`
#: entry and an `ENV_SECTIONS` entry, and #2174 records that the last of those
#: was missed by the issue text itself. List the docs too: the compiler catches
#: the Rust sites, and says nothing about a guide that keeps documenting a key
#: users can no longer set.
#:
#: Add an entry together with a refusal vector for it in `scripts/guards.json`.
DEFERRED_REMOVALS: "list[dict]" = [
    {
        # A second JOIN beside `velesql::hash_join`, called by its tests alone;
        # public in 8.2.0, so it leaves with a major. No issue tracks it yet.
        # The constant JOIN_ROW_CEILING stays, private to the crate: the
        # engine's own JOIN bounds its stages by it
        # (`database/query_engine_join.rs`). Only its re-export leaves.
        "what": "collection::search::query::execute_join, JoinedResult and the "
        "public name of JOIN_ROW_CEILING",
        "remove_at_major": 9,
        "issue": None,
        "sites": [
            ("crates/velesdb-core/src/collection/search/query/join.rs", "pub fn execute_join("),
            ("crates/velesdb-core/src/collection/search/query/join.rs", "pub struct JoinedResult"),
            (
                "crates/velesdb-core/src/collection/search/query/mod.rs",
                "pub use join::{execute_join, JoinedResult, JOIN_ROW_CEILING};",
            ),
            ("docs/reference/VELESQL_CONFORMANCE_MATRIX.md", "search/query/join.rs"),
            ("docs/guides/CORE_VELESQL_REFERENCE.md", "search/query/join.rs"),
        ],
    },
]

# The one manifest reader: the `version` key of `[workspace.package]`, read
# as TOML. A text search for the header and the first `version =` line after
# it read a comment naming the section, or a dependency table's version when
# the section declares none, and gated on a major nobody declared.
if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from doc_sources import UnreadableSource, owned_version  # noqa: E402
from doc_version_claims import WORKSPACE, release_parts  # noqa: E402


def workspace_major(root: Path) -> int:
    """The major version `[workspace.package]` declares.

    Raises `RuntimeError` rather than guessing: a guard that cannot read the
    version it gates on must say so, not pass.
    """
    try:
        version = owned_version(root, WORKSPACE)
    except UnreadableSource as error:
        raise RuntimeError(f"cannot read {error}") from None
    return release_parts(version)[0]


def validate_entry(entry: "dict") -> None:
    """Refuses a malformed entry with `RuntimeError`, never a bare `TypeError`.

    The module promises that an unreadable tree answers 2 and never 1. An entry
    missing a key or carrying a string where an int belongs would raise out of
    `run` uncaught, and Python exits 1 on an uncaught exception — a refusal this
    guard never made, wearing the exit code of one it did.
    """
    if not isinstance(entry, dict):
        raise RuntimeError(f"a deferred-removal entry must be an object, got {entry!r}")
    missing = [key for key in ("what", "remove_at_major", "issue", "sites") if key not in entry]
    if missing:
        raise RuntimeError(f"deferred-removal entry is missing {missing[0]!r}: {entry}")
    if not isinstance(entry["remove_at_major"], int):
        raise RuntimeError(
            f"remove_at_major must be an int, got {entry['remove_at_major']!r}"
        )
    if not entry["sites"]:
        raise RuntimeError(
            f"deferred-removal entry {entry['what']!r} lists no sites, so it "
            "would pass the day its major arrives while the code is untouched"
        )
    for site in entry["sites"]:
        _validate_site(site)


def _validate_site(site: object) -> None:
    """Refuses a site that is not a `(path, needle)` pair of strings."""
    if (
        not isinstance(site, (list, tuple))
        or len(site) != 2
        or not all(isinstance(part, str) for part in site)
    ):
        raise RuntimeError(
            f"a site must be a (path, needle) pair of strings, got {site!r}"
        )


def load_registry(path: Path) -> "list[dict]":
    """Reads a JSON list of entries shaped like `DEFERRED_REMOVALS`.

    Raises `RuntimeError` on an unreadable file or a document that is not a
    list, so a broken registry answers 2 like any other unreadable input.
    """
    try:
        entries = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise RuntimeError(f"cannot read deferred-removal registry {path}: {exc}") from exc
    if not isinstance(entries, list):
        raise RuntimeError(f"deferred-removal registry {path} must be a JSON list")
    return entries


def surviving_sites(root: Path, entry: "dict") -> "list[str]":
    """Sites from `entry` that are still present in the tree."""
    survivors = []
    for relative, needle in entry["sites"]:
        path = root / relative
        try:
            text = path.read_text(encoding="utf-8")
        except FileNotFoundError:
            # The file itself is gone, so the site is too.
            continue
        except OSError as exc:
            raise RuntimeError(f"cannot read {path}: {exc}") from exc
        if needle in text:
            survivors.append(f"{relative}: {needle}")
    return survivors


def run(root: Path, removals: "list[dict] | None" = None) -> int:
    """Checks `removals` (by default `DEFERRED_REMOVALS`) against `root`."""
    if removals is None:
        removals = DEFERRED_REMOVALS
    major = workspace_major(root)
    overdue = []
    for entry in removals:
        validate_entry(entry)
        if major < entry["remove_at_major"]:
            continue
        survivors = surviving_sites(root, entry)
        if survivors:
            overdue.append((entry, survivors))

    if not overdue:
        pending = [e for e in removals if major < e["remove_at_major"]]
        print(
            f"PASSED: workspace major is {major}; "
            f"{len(pending)} deferred removal(s) not yet due, none overdue."
        )
        return 0
    _report_overdue(major, overdue)
    return 1


def _report_overdue(major: int, overdue: "list[tuple[dict, list[str]]]") -> None:
    """Names every overdue removal and the sites it left behind, on stderr."""
    print(
        f"FAILED: workspace major is {major} and "
        f"{len(overdue)} deferred removal(s) are overdue:",
        file=sys.stderr,
    )
    for entry, survivors in overdue:
        print(
            f"  - {entry['what']} was promised for {entry['remove_at_major']}.0.0 "
            f"(#{entry['issue']}), and these sites are still here:",
            file=sys.stderr,
        )
        for site in survivors:
            print(f"      {site}", file=sys.stderr)
    print(
        "\nRemove them, or move the entry's `remove_at_major` and say in the issue "
        "why the promise slipped. Editing this list silently is the failure this "
        "guard exists to stop.",
        file=sys.stderr,
    )


def main(argv: "list[str] | None" = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=str(REPO_ROOT), help="repository root to scan")
    parser.add_argument(
        "--registry",
        help="JSON list of entries checked instead of DEFERRED_REMOVALS "
        "(how the refusal vectors exercise the guard while its own list is empty)",
    )
    args = parser.parse_args(argv)
    # A tree this guard cannot read answers 2, never 1: a refusal it never made
    # must not look like a refusal.
    try:
        removals = load_registry(Path(args.registry)) if args.registry else None
        return run(Path(args.root).resolve(), removals)
    except (OSError, RuntimeError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
