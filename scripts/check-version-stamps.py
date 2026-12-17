#!/usr/bin/env python3
"""Keep version stamps single-sourced (#2751 family B).

Release bumps write version stamps (workspace version in docs footers,
`Applies to: velesdb-core X.Y.Z`, the tauri demo lockfile, ...) directly
on main. A PR that edits the same lines on develop guarantees a merge
conflict at the next back-merge — 8 of the 19 conflicts of #2749 were
exactly this.

Two modes:

  * structural (always): every `Applies to: velesdb-core X.Y.Z` footer in
    a Markdown file must equal the workspace version in the root
    Cargo.toml, so a half-bumped tree is caught on either branch.
  * diff-scoped (--base REF): a stamp line of a Markdown page (CHANGELOGs
    excluded — they are governed by check-changelog-zones.py) is a line a
    bumper writes, and only a bumper: `scripts/bump_version.py` for the
    workspace train, `scripts/bump_version.py --memory` for the memory
    train. The guard does not describe a stamp, it asks the bumpers, applying
    the rules each release applies to that page (its targets, and the sweep
    when the docs freshness guard reads the page) and keeping the lines they
    change. A line of the diff that is a stamp, on either side, is accepted
    iff it is the line the bumpers write there, from the base page, for the
    version each owner declares at the head — both trains composed on a
    line they share. Where a rule dates the line, which it does only when
    the line's version moves, the day is the run's: one that exists, not
    before the page's, not after the UTC day the guard runs (the bumpers'
    clock; a commit's date is no bound, GitHub's merge commit dates a PR). A
    release is therefore accepted, and so is a stale line brought up by
    running the bumper at the current version; a line moved, reworded, set
    to any other value, or removed is refused, and so is a line that names
    a version as history (no bumper writes one). A hand edit on develop is
    a conflict at the next back-merge. A page that is renamed adds no line;
    one rewritten past the similarity git pairs names by reads as a new
    page.

Also refuses a hardcoded `X.Y.Z` literal inside a `contains(...)` assertion
in Rust test files — the serve_tests.rs "8.1.0" that failed the back-merge
CI of #2749; tests must read env!("CARGO_PKG_VERSION").
"""

from __future__ import annotations

import argparse
import datetime
import difflib
import itertools
import importlib.util
import re
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple

#: The version is a dotted triple that is not part of a longer dotted run:
#: `127.0.0.1` holds `127.0.0` and `0.0.1`, and an IPv4 address beside a
#: crate name is no stamp.
_TRIPLE = r"\d+\.\d+\.\d+\b(?!\.\d)"

#: The two trains that own a version, and the packages of each by the name a
#: page gives them: a crate that takes the workspace version, the word
#: `workspace` itself, and the `velesdb-memory` crate with its Node addon,
#: which declare their own (`StampPatternTests` reads the manifests).
WORKSPACE, MEMORY = "workspace", "memory"
PACKAGES = {
    "velesdb-core": WORKSPACE,
    "velesdb-server": WORKSPACE,
    "velesdb-cli": WORKSPACE,
    "velesdb-wasm": WORKSPACE,
    "velesdb-python": WORKSPACE,
    "velesdb-migrate": WORKSPACE,
    "velesdb-mobile": WORKSPACE,
    "velesdb-rustdoc-guard": WORKSPACE,
    "tauri-plugin-velesdb": WORKSPACE,
    "workspace": WORKSPACE,
    "velesdb-memory": MEMORY,
    "velesdb-memory-node": MEMORY,
    "velesdb-node": MEMORY,
}
_NAME = r"\b(?:" + "|".join(PACKAGES) + r")(?![\w-])"

_MEMORY_NAME = r"\b(?:" + "|".join(name for name, owner in PACKAGES.items() if owner == MEMORY) + r")(?![\w-])"
#: A line naming a version of the memory train, held by name whether its
#: bumper writes it or it names the version as history: a version one of its
#: names introduces, with nothing between them but what a page puts there (a
#: closing back-tick, a table border, blanks, an opening parenthesis) or the
#: `@` of a package spec; the `` `<name> vX.Y.Z` · Last updated: `` footer
#: of its README; or its release tag, `velesdb-memory-vX.Y.Z`. A version glued to a letter is not one (`v0.18.0` in prose
#: names a release by its tag), and a version further on the line is not
#: introduced by the name. Every part matches within one line (blanks are
#: `[ \t]`, never `\s`), so a match starts on the line it stamps.
MEMORY_STAMP_RE = re.compile(
    r"(?im)(?:"
    + _MEMORY_NAME + r"(?:`?(?:[ \t]*\|)?[ \t]*\(?|@)(" + _TRIPLE + r")|"
    r"^[ \t]*`" + _MEMORY_NAME + r" v(" + _TRIPLE + r")` · Last updated:|"
    r"\bvelesdb-memory-v(" + _TRIPLE + r")"
    r")"
)
#: Any dotted triple of a line, `v` prefix or not: how a line is asked whether
#: it carries the version a release moved to.
ANY_TRIPLE_RE = re.compile(r"(?<![\d.])" + _TRIPLE)
#: Where each owning version is declared: the workspace's, and the one the
#: `velesdb-memory` train (the crate and its node binding) carries on its own.
OWNING_MANIFESTS = {WORKSPACE: "Cargo.toml", MEMORY: "crates/velesdb-memory/Cargo.toml"}
TRAIN = {WORKSPACE: "the workspace", MEMORY: "the memory train"}
#: The names that introduce a version, and the train each stands for.
INTRODUCER_RE = re.compile(r"(?i)" + _NAME)


def _load_bumper():
    """`bump_version.py` as a module: the one owner of what a release writes."""
    spec = importlib.util.spec_from_file_location("bump_version", Path(__file__).with_name("bump_version.py"))
    if spec is None or spec.loader is None:  # pragma: no cover - defensive
        raise RuntimeError("cannot load bump_version.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


BUMPER = _load_bumper()
#: Two releases no line carries both of. A line one of them rewrites is a line
#: the release writes, whatever version and date it holds today.
PROBES = (("0.0.0", datetime.date(1970, 1, 1)), ("1.1.1", datetime.date(2000, 2, 2)))
#: Where a line's date is set before two lines are compared: a release dates
#: the lines it writes with the day it runs, which no diff can know.
SOME_DAY = datetime.date(2000, 1, 1)
#: A second day: a line the release writes differently on the two days is
#: one it dates. Any other line it writes keeps the date it had, if it has one.
OTHER_DAY = datetime.date(2000, 2, 2)
MANIFEST_VERSION_RE = re.compile(r'^version\s*=\s*"([^"]+)"', re.M)
HARDCODED_VERSION_ASSERT_RE = re.compile(r'\.contains\(\s*"(\d+\.\d+\.\d+)"\s*\)')
VERSIONED_MD_EXCLUDE = re.compile(r"(^|/)CHANGELOG\.md$")


def declared_version(manifest: str) -> str | None:
    """The first `version = "…"` of a manifest's text."""
    m = MANIFEST_VERSION_RE.search(manifest)
    return m.group(1) if m else None


def workspace_version(root: Path) -> str | None:
    cargo = root / "Cargo.toml"
    if not cargo.exists():
        return None
    return declared_version(cargo.read_text(encoding="utf-8"))


MIGRATION_DOC_EXCLUDE = re.compile(r"(^|/)MIGRATION_[^/]*\.md$")


SKIP_DIRS = {".git", "target", "node_modules", ".claude", "vendor", ".venv", "__pycache__"}


def _tracked(root: Path, pattern: str) -> list[str]:
    """Git-tracked paths when root is a repo, else a filesystem walk that
    skips build/vendor dirs (the refusal-vector harness has no git)."""
    proc = subprocess.run(
        ["git", "-C", str(root), "ls-files", "--", pattern],
        capture_output=True, text=True,
    )
    if proc.returncode == 0:
        return [line for line in proc.stdout.splitlines() if line.strip()]
    suffix = pattern.lstrip("*")
    found: list[str] = []
    for path in sorted(root.rglob("*" + suffix)):
        rel = str(path.relative_to(root)).replace("\\", "/")
        if any(part in SKIP_DIRS for part in rel.split("/")):
            continue
        found.append(rel)
    return found


def iter_markdown(root: Path) -> list[Path]:
    files: list[Path] = []
    for rel in _tracked(root, "*.md"):
        if VERSIONED_MD_EXCLUDE.search(rel) or MIGRATION_DOC_EXCLUDE.search(rel):
            continue
        files.append(root / rel)
    return files


def footer_violations(root: Path, expected: str | None) -> list[str]:
    """Applies-to footers must match the workspace version."""
    if expected is None:
        return []
    violations: list[str] = []
    footer_re = re.compile(r"(?i)applies to:\s*velesdb-core\s+(\d+\.\d+\.\d+)")
    for path in iter_markdown(root):
        try:
            text = path.read_text(encoding="utf-8")
        except OSError:
            continue
        for no, line in enumerate(text.splitlines(), start=1):
            m = footer_re.search(line)
            if m and m.group(1) != expected:
                violations.append(
                    f"{path.relative_to(root)}:{no}: footer says velesdb-core {m.group(1)} "
                    f"but workspace version is {expected}"
                )
    return violations


ASSERT_ALLOWLIST = Path("scripts/version-stamp-assert-allowlist.txt")


def hardcoded_assert_violations(root: Path) -> list[str]:
    allow = load_pair_list(root / ASSERT_ALLOWLIST)
    violations: list[str] = []
    for rel in _tracked(root, "*.rs"):
        if "/tests/" not in rel and not rel.endswith(("_tests.rs", "_test.rs")):
            continue
        try:
            text = (root / rel).read_text(encoding="utf-8")
        except OSError:
            continue
        for no, line in enumerate(text.splitlines(), start=1):
            m = HARDCODED_VERSION_ASSERT_RE.search(line)
            if m and (rel, m.group(1)) not in allow:
                violations.append(
                    f"{rel}:{no}: hardcoded version literal {m.group(1)} in assertion — "
                    "use env!(\"CARGO_PKG_VERSION\")"
                )
    return violations


def load_pair_list(path: Path) -> set[tuple[str, str]]:
    entries: set[tuple[str, str]] = set()
    if not path.exists():
        return entries
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) != 2:
            raise ValueError(f"{path}: malformed line (want 'path literal'): {line!r}")
        entries.add((parts[0], parts[1]))
    return entries


def _git(root: Path, *args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(root), *args], capture_output=True, text=True, check=True
    ).stdout


def _version_at(root: Path, ref: str, manifest: str) -> str | None:
    """The version a manifest declared at `ref`, or None when it was not there."""
    shown = subprocess.run(
        ["git", "-C", str(root), "show", f"{ref}:{manifest}"], capture_output=True, text=True
    )
    return declared_version(shown.stdout) if shown.returncode == 0 else None


def _moved_forward(before: "str | None", now: str) -> bool:
    """True when `now` is a later release than `before`.

    A version that goes back is a branch cut before a release, read against
    the released base: not a release, and no stamp is derived from it.
    """
    triples = [re.fullmatch(r"(\d+)\.(\d+)\.(\d+)", v or "") for v in (before, now)]
    if None in triples:
        return False
    old, new = (tuple(map(int, m.groups())) for m in triples)
    return new > old


class Verdict(NamedTuple):
    """What a diff is read against, by train: the version each declares now,
    the version its lines are held to, and the ones the diff moves forward."""

    current: "dict[str, str]"
    expected: "dict[str, str]"
    released: "dict[str, str]"


def owning_versions(root: Path, base: str) -> Verdict:
    """The verdict of a diff against `base`.

    A train that moved forward, kept its version or appeared is held to the
    version it declares now. One that went back is a branch cut before a
    release, read against the released base: its lines are held to the base
    version, and no line is derived from the move.
    """
    current: "dict[str, str]" = {}
    expected: "dict[str, str]" = {}
    released: "dict[str, str]" = {}
    for owner, manifest in OWNING_MANIFESTS.items():
        path = root / manifest
        now = declared_version(path.read_text(encoding="utf-8")) if path.exists() else None
        if now is None:
            continue
        before = _version_at(root, base, manifest)
        current[owner] = now
        expected[owner] = before if before and _moved_forward(now, before) else now
        if _moved_forward(before, now):
            released[owner] = now
    return Verdict(current, expected, released)


def versions_of(line: str) -> "list[tuple[str, str | None]]":
    """Every version of a line, with the train it is held to.

    A bare version belongs to the last of our names before it on the line,
    however far: `velesdb-wasm 8.3.0 loads it, 7.0.0 did not` holds two
    versions of the workspace. None when no name of ours precedes it (the
    format version in another cell of the row), and for a release named by
    its tag, `vX.Y.Z`, outside the memory footer: neither is held to a train
    here; the line the bumper writes holds the rest.
    """
    words = [(m.end(), PACKAGES[m.group().lower()]) for m in INTRODUCER_RE.finditer(line)]
    shaped = {m.start(m.lastindex) for m in MEMORY_STAMP_RE.finditer(line)}
    return [(m.group(), _owner(line, m.start(), words, shaped)) for m in ANY_TRIPLE_RE.finditer(line)]


def _owner(line: str, at: int, words: "list[tuple[int, str]]", shaped: "set[int]") -> "str | None":
    """The train the version at `at` is held to, or None when it is held to none."""
    if at not in shaped and line[:at][-1:].isalpha():
        return None
    before = [owner for end, owner in words if end <= at]
    return before[-1] if before else None


def _stray(value: str, owner: "str | None", current: "dict[str, str]") -> str:
    """How a version departs from the one its owner declares, or ""."""
    if owner is None or owner not in current:
        return ""
    return "" if value == current[owner] else f"{value} where {TRAIN[owner]} declares {current[owner]}"


def line_strays(line: str, current: "dict[str, str]") -> "list[str]":
    """How the versions our names introduce on a line depart from those their trains declare."""
    return list(dict.fromkeys(filter(None, (_stray(value, owner, current) for value, owner in versions_of(line)))))


def memory_lines(text: str) -> "set[int]":
    """The 0-based lines of `text` that name a version of the memory train.

    Read by name, and only to refuse: such a line is one a bumper writes, or
    one that names a memory version as history (`since velesdb-memory
    0.14.1`), which no bumper writes and no edit may move. A floor
    (`velesdb-memory 0.14.0 or later`) is prose, on this train as on the
    workspace's: the docs freshness guard's test, which the bumpers apply.
    """
    floor = BUMPER.load_guard().is_minimum_version_reference
    return {text.count("\n", 0, m.start()) for m in MEMORY_STAMP_RE.finditer(text) if not floor(text, m)}


def _undated(line: str) -> str:
    """The line with its date set aside: the day a release runs is no diff's to know."""
    return BUMPER._stamp_date(line, SOME_DAY)


class Page(NamedTuple):
    """A page as the bumpers see it: the formats each train applies there."""

    path: Path
    formats: "dict[str, list[str]]"

    def written(self, text: str, versions: "dict[str, str]", date: "datetime.date") -> "list[str]":
        """The lines of `text` once the bumper of each train in `versions` has run."""
        out = text
        for owner, version in versions.items():
            if self.formats.get(owner):
                out = BUMPER.release_rewrite(out, self.path, self.formats[owner], version, date)
        lines = out.split("\n")
        if len(lines) != len(text.split("\n")):
            raise RuntimeError(f"{self.path}: a release rule adds or removes a line; the guard cannot pair them")
        return lines

    def train_lines(self, text: str, owner: str) -> "set[int]":
        """The 0-based lines of `text` the bumper of `owner` writes."""
        lines = text.split("\n")
        return {n for version, date in PROBES for n, (old, new) in enumerate(zip(lines, self.written(text, {owner: version}, date))) if old != new}

    def expected(self, text: str, versions: "dict[str, str]") -> "tuple[list[str], set[int]]":
        """What the bumpers write from `text` at `versions`, and the lines they date.

        Read from the bumpers alone: a line they write differently on two
        days is one whose version moves, and its day is the run's.
        """
        one, other = self.written(text, versions, SOME_DAY), self.written(text, versions, OTHER_DAY)
        return one, {n for n, (first, second) in enumerate(zip(one, other)) if first != second}


class Side(NamedTuple):
    """One side of a page's diff."""

    lines: "list[str]"
    #: The 0-based lines that are stamps: written by a bumper, or named for the memory train.
    stamps: "set[int]"
    #: What the bumpers write from this side, and the lines whose date is theirs.
    expected: "list[str]"
    free: "set[int]"


def _side(page: Page, text: str, verdict: Verdict) -> Side:
    if not text:
        return Side([], set(), [], set())
    stamps = memory_lines(text).union(*(page.train_lines(text, owner) for owner in TRAINS))
    expected, free = page.expected(text, verdict.expected)
    return Side(text.split("\n"), stamps, expected, free)


class Sides(NamedTuple):
    """A changed page: the side the diff starts from, the side it ends on, and the lines a moved train writes there."""

    base: Side
    now: Side
    moved: "set[int]"
    #: The last day a release in this diff can have run: today, on the bumpers' UTC clock.
    latest: datetime.date


TRAINS = (WORKSPACE, MEMORY)


def _sides(root: Path, base: str, names: "tuple[str, ...]", swept: "set[str]", verdict: Verdict) -> Sides:
    formats = {WORKSPACE: BUMPER.page_formats(names, swept), MEMORY: BUMPER.memory_page_formats(names, swept)}
    page = Page(root / names[-1], formats)
    now = (root / names[-1]).read_text(encoding="utf-8")
    moved = set().union(*(page.train_lines(now, owner) for owner in verdict.released))
    return Sides(_side(page, _base_text(root, base, names[0]), verdict), _side(page, now, verdict), moved, BUMPER.release_day())


def changed_pages(root: Path, base: str) -> "list[tuple[str, ...]]":
    """The Markdown pages the diff changes; a renamed one comes with the name it had."""
    listed = _git(root, "diff", "--name-status", "-z", "-M", "--diff-filter=d", base, "--", "*.md", "**/*.md")
    fields = listed.split("\0")
    pages: "list[tuple[str, ...]]" = []
    at = 0
    while at < len(fields) and fields[at]:
        names = 2 if fields[at].startswith("R") else 1
        pages.append(tuple(fields[at + 1 : at + 1 + names]))
        at += 1 + names
    return pages


def _base_text(root: Path, base: str, name: str) -> str:
    shown = subprocess.run(["git", "-C", str(root), "show", f"{base}:{name}"], capture_output=True, text=True)
    return shown.stdout if shown.returncode == 0 else ""


def page_refusals(sides: Sides, verdict: Verdict) -> "list[tuple[str, str]]":
    """(line, why) for each stamp line the diff changes into one no bumper writes.

    The diff is read line by line from the base. Where it changes lines, the
    lines it ends on are matched, in order, against those the bumpers write
    from the lines it started from: a stamp line left unmatched on either
    side is an edit no bumper makes (moved, reworded, set to another value,
    removed), and a stamp line added where the base had none is accepted
    only from a train the diff moves, as that train writes it.
    """
    changed = _changed_blocks(sides)
    moves = Moves({i for lost, _ in changed for i in lost}, sorted(j for _, extra in changed for j in extra))
    return [refusal for lost, extra in changed for refusal in _block_refusals(sides, verdict, moves, lost, extra)]


def _changed_blocks(sides: Sides) -> "list[tuple[list[int], list[int]]]":
    """The stamp lines each changed block of the diff leaves unaccounted for, of the base and of the head."""
    blocks = difflib.SequenceMatcher(None, sides.base.lines, sides.now.lines, autojunk=False).get_opcodes()
    return [_stamp_lines(sides, *_unmatched(sides, range(i1, i2), range(j1, j2))) for tag, i1, i2, j1, j2 in blocks if tag != "equal"]


class Moves(NamedTuple):
    """The stamp lines of the page that left their place, and the head's stamp lines no base line accounts for at theirs."""

    gone: "set[int]"
    arrived: "list[int]"


def _block_refusals(sides: Sides, verdict: Verdict, moves: Moves, lost: "list[int]", extra: "list[int]") -> "list[tuple[str, str]]":
    refused = [(sides.now.lines[j], _moved_why(sides, moves, j) or (_edit_why(sides, verdict, lost[0], j) if lost else _added_why(sides, verdict, j))) for j in extra]
    if refused or not lost:
        return [(line, why) for line, why in refused if why]
    return [(sides.base.lines[lost[0]], _gone_why(sides, verdict, moves, lost[0]))]


MOVED = "a stamp line moved: the bumpers write it at line {} of the page, where it stood, not at line {}"


def _moved_why(sides: Sides, moves: Moves, new: int) -> str:
    """The move, when line `new` is what the bumpers write in place of a stamp line of the base gone from its place; or "".

    Only a line that left its place can have moved: one the bumpers account
    for where it stood is still there, and a copy of it elsewhere is added.
    """
    line = sides.now.lines[new]
    old = next((i for i in sorted(moves.gone) if _accounted(sides, i, line)), None)
    return "" if old is None else MOVED.format(old + 1, new + 1)


def _gone_why(sides: Sides, verdict: Verdict, moves: Moves, old: int) -> str:
    """Why a stamp line of the base that the diff takes out is refused."""
    new = next((j for j in moves.arrived if _accounted(sides, old, sides.now.lines[j])), None)
    if new is not None:
        return MOVED.format(old + 1, new + 1)
    return "the line the release writes is gone" if verdict.released else NOTHING_MOVED


def _stamp_lines(sides: Sides, lost: "list[int]", extra: "list[int]") -> "tuple[list[int], list[int]]":
    """The unaccounted lines that are stamps, of the base and of the head."""
    return [i for i in lost if i in sides.base.stamps], [j for j in extra if j in sides.now.stamps]


def _unmatched(sides: Sides, olds: range, news: range) -> "tuple[list[int], list[int]]":
    """The lines of a changed block, on each side, that the bumpers do not account for.

    Paired by place: the n-th line the block ends on stands where the n-th
    line it started from stood, and is the line the bumpers write there or
    is not. A stamp line moved, even by a line, is lost where it was and
    extra where it went.
    """
    lost: "list[int]" = []
    extra: "list[int]" = []
    for old, new in itertools.zip_longest(olds, news):
        if old is not None and new is not None and _accounted(sides, old, sides.now.lines[new]):
            continue
        lost += [] if old is None else [old]
        extra += [] if new is None else [new]
    return lost, extra


def _accounted(sides: Sides, old: int, line: str) -> bool:
    """Whether `line` is what the bumpers write in place of line `old` of the base, on any day where it is theirs."""
    written = sides.base.expected[old]
    if old not in sides.base.free:
        return line == written
    return _undated(line) == _undated(written) and not _off_day(line, sides.base.lines[old], sides.latest)


def _off_day(line: str, before: str, latest: datetime.date) -> str:
    """Why the day of a line a release dates is no day it could have run, or "".

    Not before the day the page had (`before`, "" for a new line), not after
    the UTC day the guard runs, and a day that exists.
    """
    day, first = BUMPER.stamp_date_of(line), BUMPER.stamp_date_of(before)
    if day is not None and (first is None or day >= first) and day <= latest:
        return ""
    floor = f"not before {first}, the page's, " if first else ""
    return f"its date is not a day the release ran ({floor}not after {latest}, today in UTC)"


NOTHING_MOVED = "no owning version changes in this diff"


def _edit_why(sides: Sides, verdict: Verdict, old: int, new: int) -> str:
    """Why the stamp line `new` is not the one the bumpers write for line `old` of the base."""
    line, before, written = sides.now.lines[new], sides.base.lines[old], sides.base.expected[old]
    if not line_strays(line, verdict.current) and not verdict.released and written == before:
        return NOTHING_MOVED
    stray = line_strays(line, verdict.current) or _positional_strays(line, written, verdict)
    if stray:
        return "it carries " + "; ".join(stray)
    if _undated(line) != _undated(written):
        return f"{_not_written(verdict)}: {written.strip()!r}"
    if old in sides.base.free:
        return _off_day(line, before, sides.latest)
    return f"{_not_written(verdict)}: its rule writes no date, and keeps the one the page had"


def _added_why(sides: Sides, verdict: Verdict, new: int) -> str:
    """Why the stamp line `new`, where the base had none, is not one a moved train writes, or ""."""
    line = sides.now.lines[new]
    stray = line_strays(line, verdict.current)
    if stray:
        return "it carries " + "; ".join(stray)
    if not verdict.released:
        return NOTHING_MOVED
    if new not in sides.moved:
        return f"no train this diff moves writes it ({_not_written(verdict)[len('not the line the release writes for '):]})"
    written = sides.now.expected[new]
    if new not in sides.now.free:
        return "" if line == written else f"{_not_written(verdict)}: {written.strip()!r}"
    if _undated(line) != _undated(written):
        return f"{_not_written(verdict)}: {written.strip()!r}"
    return _off_day(line, "", sides.latest)


def _positional_strays(line: str, written: str, verdict: Verdict) -> "list[str]":
    """The versions of `line` that differ from those the bumpers write at the same place, by train."""
    held, wanted = ANY_TRIPLE_RE.findall(line), ANY_TRIPLE_RE.findall(written)
    if len(held) != len(wanted):
        return []
    owners = {version: owner for owner, version in reversed(list(verdict.expected.items()))}
    return [f"{a} where {TRAIN[owners[b]]} declares {b}" for a, b in zip(held, wanted) if a != b and b in owners]


def _not_written(verdict: Verdict) -> str:
    trains = verdict.released or verdict.expected
    return "not the line the release writes for " + " and ".join(f"{TRAIN[owner]} {version}" for owner, version in trains.items())


def page_violations(root: Path, base: str, names: "tuple[str, ...]", verdict: Verdict, swept: "set[str]") -> "list[str]":
    """The refusals of one page: every stamp line the diff changes into one no bumper writes."""
    return [
        f"{names[-1]}: edits a version stamp: {line.strip()!r} — {why}. A stamp is the line a bumper writes "
        "(scripts/bump_version.py, `--memory` for the memory train), never one set by hand"
        for line, why in page_refusals(_sides(root, base, names, swept, verdict), verdict)
    ]


def diff_violations(root: Path, base: str) -> list[str]:
    verdict = owning_versions(root, base)
    swept = BUMPER.swept_pages(root)
    violations: list[str] = []
    for names in changed_pages(root, base):
        if not VERSIONED_MD_EXCLUDE.search(names[-1]):
            violations += page_violations(root, base, names, verdict, swept)
    return violations


def main(argv: "list[str] | None" = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=".", help="Repository root (default: cwd)")
    parser.add_argument(
        "--base",
        default=None,
        help="Git ref to diff against; a stamp line may change only with its owning version",
    )
    args = parser.parse_args(argv)

    root = Path(args.root).resolve()
    violations = footer_violations(root, workspace_version(root))
    violations += hardcoded_assert_violations(root)
    if args.base:
        try:
            violations += diff_violations(root, args.base)
        except subprocess.CalledProcessError as exc:
            print(f"FAILED: cannot diff against base {args.base}: {exc}", file=sys.stderr)
            return 2

    if violations:
        print("FAILED: version stamp violations:")
        for v in violations:
            print(f"  - {v}")
        return 1
    print("PASSED: version stamps are single-sourced.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
