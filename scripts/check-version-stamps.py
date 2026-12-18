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
  * diff-scoped (--base REF): the stamps of a Markdown page (CHANGELOGs
    excluded — they are governed by check-changelog-zones.py) are written by
    a bumper, and only a bumper: `scripts/bump_version.py` for the workspace
    train, `scripts/bump_version.py --memory` for the memory train. A stamp
    is an occurrence the bumpers' own locators find on the page: a line a
    rule of a train writes (the page's targets, and the sweep when the docs
    freshness guard reads the page), known by its train and rule, and each
    memory version the page names by name, history included, which no bumper
    writes and no edit may move. The train is the locator's, never a name
    read on the line. The head holds the occurrences of the base in the
    same order: a stamp removed, or moved past another, is refused, and
    prose is not read. A stamp the head adds (a new line, a new page) is
    accepted when it is what the bumpers write at the head's versions: its
    line is one they leave as it is, a memory version it names is the one
    the train declares, and a date it carries is not after the UTC day the
    guard runs; any other added stamp is refused. Each other head occurrence is
    the line the bumpers write from its base occurrence at the version each
    owner declares at the head, both trains composed on a line they share;
    where a rule dates the line, which it does only when the line's version
    moves, the day is one that exists, not before the page's, not after the
    UTC day the guard runs (the bumpers' clock), and any other date is kept.
    A release is therefore accepted, and so is a stale line brought up by
    running the bumper at the current version. Last, both bumpers run at the
    head's own versions over every Markdown page of the head tree
    (CHANGELOGs aside) change nothing: a stale stamp is refused wherever it
    stands, on a page the diff does not touch too. A page that is renamed adds
    no stamp; one rewritten past the similarity git pairs names by reads as
    a new page.

Also refuses a hardcoded `X.Y.Z` literal inside a `contains(...)` assertion
in Rust test files — the serve_tests.rs "8.1.0" that failed the back-merge
CI of #2749; tests must read env!("CARGO_PKG_VERSION").
"""

from __future__ import annotations

import argparse
import datetime
import difflib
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
        capture_output=True, text=True, encoding="utf-8",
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
        ["git", "-C", str(root), *args], capture_output=True, text=True, encoding="utf-8", check=True
    ).stdout


def _version_at(root: Path, ref: str, manifest: str) -> str | None:
    """The version a manifest declared at `ref`, or None when it was not there."""
    shown = subprocess.run(
        ["git", "-C", str(root), "show", f"{ref}:{manifest}"], capture_output=True, text=True, encoding="utf-8"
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


def memory_names(text: str) -> "list[int]":
    """The 0-based line of each memory version `text` names by name, one per name.

    Read by name, and only to refuse: such a version is one a bumper writes,
    or one a page names as history (`since velesdb-memory 0.14.1`, the
    `velesdb-memory-v0.14.1` tag), which no bumper writes and no edit may
    move. A floor (`velesdb-memory 0.14.0 or later`) is prose, on this train
    as on the workspace's: the docs freshness guard's test, which the
    bumpers apply.
    """
    return [text.count("\n", 0, m.start()) for m in _memory_matches(text)]


def _memory_matches(text: str) -> "list[re.Match[str]]":
    floor = BUMPER.load_guard().is_minimum_version_reference
    return [m for m in MEMORY_STAMP_RE.finditer(text) if not floor(text, m)]


def _undated(line: str) -> str:
    """The line with its date set aside: the day a release runs is no diff's to know."""
    return BUMPER._stamp_date(line, SOME_DAY)


class Occurrence(NamedTuple):
    """A stamp of a page: the line it stands on, and what wrote it (`train:rule`)."""

    line: int
    kind: str

    @property
    def train(self) -> str:
        return self.kind.split(":", 1)[0]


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

    def rule_lines(self, text: str, fmt: str) -> "list[int]":
        """The 0-based lines of `text` the rule `fmt` of a bumper writes: its own locator, run at two probes."""
        lines = text.split("\n")
        return sorted({n for version, date in PROBES for n, (old, new) in enumerate(zip(lines, BUMPER.release_rewrite(text, self.path, [fmt], version, date).split("\n"))) if old != new})

    def occurrences(self, text: str) -> "list[Occurrence]":
        """The stamps of `text` in page order: each line a rule of a train writes, by rule, and each memory version named by name."""
        found = [Occurrence(n, f"{owner}:{fmt}") for owner, formats in self.formats.items() for fmt in dict.fromkeys(formats) for n in self.rule_lines(text, fmt)]
        return sorted(found + [Occurrence(n, f"{MEMORY}:named") for n in memory_names(text)])

    def expected(self, text: str, versions: "dict[str, str]") -> "tuple[list[str], set[int]]":
        """What the bumpers write from `text` at `versions`, and the lines they date.

        Read from the bumpers alone: a line they write differently on two
        days is one whose version moves, and its day is the run's.
        """
        one, other = self.written(text, versions, SOME_DAY), self.written(text, versions, OTHER_DAY)
        return one, {n for n, (first, second) in enumerate(zip(one, other)) if first != second}


def _page(root: Path, names: "tuple[str, ...]", swept: "set[str]") -> Page:
    formats = {WORKSPACE: BUMPER.page_formats(names, swept), MEMORY: BUMPER.memory_page_formats(names, swept)}
    return Page(root / names[-1], formats)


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
    shown = subprocess.run(["git", "-C", str(root), "show", f"{base}:{name}"], capture_output=True, text=True, encoding="utf-8")
    return shown.stdout if shown.returncode == 0 else ""


class Sides(NamedTuple):
    """A changed page: the base, what the bumpers write from it, the head, and the stamps of the last two."""

    base: "list[str]"
    written: "list[str]"
    now: "list[str]"
    was: "list[Occurrence]"
    held: "list[Occurrence]"


ADDED = "a stamp added ({}) that is not the line the bumpers write at the head's versions: {}"
REMOVED = "a stamp removed: the bumpers write it ({}), and the head page does not hold it"
REORDERED = "the stamps of the page are not in the order the bumpers write them: a stamp moved past another"


def page_refusals(page: Page, base_text: str, now_text: str, verdict: Verdict) -> "list[tuple[str, str]]":
    """(line, why) for each stamp of the page the head does not hold as the bumpers write it.

    A stamp is an occurrence a bumper's own locator finds (a rule of a
    train), or a memory version named by name. The head holds the
    occurrences of the page the bumpers write from the base at the head's
    versions, in the same order (a rule a release applies may drop one, as
    the roadmap header's clause), and each head occurrence is the line the
    bumpers write there. Prose is not read.
    """
    written, free = page.expected(base_text, verdict.expected)
    sides = Sides(base_text.split("\n"), written, now_text.split("\n"), page.occurrences("\n".join(written)), page.occurrences(now_text))
    sides, added = _additions(sides, page.written(now_text, verdict.current, BUMPER.release_day()), verdict)
    if [o.kind for o in sides.was] != [o.kind for o in sides.held]:
        return added + _set_refusals(sides)
    trains = _trains_by_line(sides.was)
    judged = [(sides.now[new], _edit_why(verdict, sides.base[old], written[old], sides.now[new], (old in free, trains[old]))) for old, new in _pairs(sides)]
    return added + [(line, why) for line, why in judged if why]


def _additions(sides: Sides, head: "list[str]", verdict: Verdict) -> "tuple[Sides, list[tuple[str, str]]]":
    """The sides without the stamps the head adds, and each added stamp that is not the bumpers' output.

    A head holding more stamps of a rule than the bumpers write from the
    base adds the surplus: those on lines the diff inserts first, then the
    last. An added stamp is accepted when its line is what the bumpers write
    at the head's versions (`head`: the line they leave as it is), naming
    the version its train declares, on a day that has come.
    """
    added = _surplus(sides, _inserted_lines(sides.written, sides.now))
    refused = {}
    for occurrence in (sides.held[n] for n in added):
        why = _added_why(occurrence, sides.now[occurrence.line], head[occurrence.line], verdict)
        if why:
            refused[sides.now[occurrence.line]] = ADDED.format(occurrence.kind, why)
    return sides._replace(held=[o for n, o in enumerate(sides.held) if n not in added]), list(refused.items())


def _surplus(sides: Sides, inserted: "set[int]") -> "list[int]":
    """The index in `sides.held` of each stamp of a rule past the count the bumpers write: inserted lines first, then the last."""
    added: "list[int]" = []
    for kind in dict.fromkeys(o.kind for o in sides.held):
        mine = [n for n, o in enumerate(sides.held) if o.kind == kind]
        surplus = len(mine) - len(_lines_of(sides.was, kind))
        added += sorted(mine, key=lambda n: (sides.held[n].line not in inserted, -n))[: max(surplus, 0)]
    return added


def _inserted_lines(written: "list[str]", now: "list[str]") -> "set[int]":
    """The head lines the diff from the bumpers' output inserts: a copy beside the line it copies is the one not written."""
    matcher = difflib.SequenceMatcher(None, written, now, autojunk=False)
    return {n for tag, _, _, start, end in matcher.get_opcodes() if tag == "insert" for n in range(start, end)}


def _added_why(occurrence: Occurrence, line: str, head: str, verdict: Verdict) -> str:
    """Why an added stamp is not the bumpers' output at the head's versions, or "".

    The bumpers leave the line as it is, every memory version it names by
    name is the one the memory train declares (no bumper writes an older
    one), and a date it carries is not after the UTC day the guard runs.
    """
    if line != head:
        return f"they write {head.strip()!r}"
    named = {next(filter(None, m.groups())) for m in _memory_matches(line)} if occurrence.kind == f"{MEMORY}:named" else set()
    stray = sorted(named - {verdict.current.get(MEMORY)})
    if stray:
        return f"it names velesdb-memory {stray[0]} where {TRAIN[MEMORY]} declares {verdict.current.get(MEMORY)}"
    return _off_day(line, "", BUMPER.release_day()) if BUMPER.stamp_date_of(line) else ""


def _trains_by_line(occurrences: "list[Occurrence]") -> "dict[int, set[str]]":
    """The trains whose stamps stand on each line, by the locators that found them."""
    trains: "dict[int, set[str]]" = {}
    for occurrence in occurrences:
        trains.setdefault(occurrence.line, set()).add(occurrence.train)
    return trains


def _pairs(sides: Sides) -> "list[tuple[int, int]]":
    """(base line, head line) of each pair of occurrences, the n-th with the n-th, once per pair of lines."""
    return list(dict.fromkeys((was.line, held.line) for was, held in zip(sides.was, sides.held)))


def _set_refusals(sides: Sides) -> "list[tuple[str, str]]":
    """The stamps the bumpers write and the head does not hold, paired by rule and rank; or the move.

    The head's added stamps are already set aside (`_additions`).
    """
    refused: "dict[str, str]" = {}
    for kind in dict.fromkeys(o.kind for o in sides.was + sides.held):
        was, held = _lines_of(sides.was, kind), _lines_of(sides.held, kind)
        refused.update({sides.written[line]: REMOVED.format(kind) for line in reversed(was[len(held) :])})
    if refused:
        return list(refused.items())
    first = next(held for was, held in zip(sides.was, sides.held) if was.kind != held.kind)
    return [(sides.now[first.line], REORDERED)]


def _lines_of(occurrences: "list[Occurrence]", kind: str) -> "list[int]":
    return [o.line for o in occurrences if o.kind == kind]


NOTHING_MOVED = "no owning version changes in this diff"


def _edit_why(verdict: Verdict, before: str, written: str, line: str, place: "tuple[bool, set[str]]") -> str:
    """Why `line` is not what the bumpers write from `before` (`written`), or "".

    `place` says whether the bumpers date the line (its version moves) and
    which trains own its stamps, by the locators that found them.
    """
    dated, trains = place
    if not dated:
        return "" if line == written else _hand_edit_why(verdict, before, written, line, trains)
    if _undated(line) == _undated(written):
        return _off_day(line, before, BUMPER.release_day())
    return _hand_edit_why(verdict, before, written, line, trains)


def _hand_edit_why(verdict: Verdict, before: str, written: str, line: str, trains: "set[str]") -> str:
    """Why a line the bumpers do not write is refused: nothing moved, a version of a train, or the line they write."""
    edited = set(ANY_TRIPLE_RE.findall(line)) - set(ANY_TRIPLE_RE.findall(before))
    if not verdict.released and written == before and edited <= set(verdict.current.values()):
        return NOTHING_MOVED
    stray = _positional_strays(line, written, {verdict.expected[t]: t for t in trains if t in verdict.expected})
    return "it carries " + "; ".join(stray) if stray else f"{_not_written(verdict)}: {written.strip()!r}"


def _off_day(line: str, before: str, latest: datetime.date) -> str:
    """Why the day of a line a release dates is no day it could have run, or "".

    Not before the day the page had (`before`), not after the UTC day the
    guard runs, and a day that exists.
    """
    day, first = BUMPER.stamp_date_of(line), BUMPER.stamp_date_of(before)
    if day is not None and (first is None or day >= first) and day <= latest:
        return ""
    floor = f"not before {first}, the page's, " if first else ""
    return f"its date is not a day the release ran ({floor}not after {latest}, today in UTC)"


def _positional_strays(line: str, written: str, owners: "dict[str, str]") -> "list[str]":
    """The versions of `line` that differ from those the bumpers write at the same place, credited to a train of the line's stamps."""
    held, wanted = ANY_TRIPLE_RE.findall(line), ANY_TRIPLE_RE.findall(written)
    if len(held) != len(wanted):
        return []
    return [f"{a} where {TRAIN[owners[b]]} declares {b}" for a, b in zip(held, wanted) if a != b and b in owners]


def _not_written(verdict: Verdict) -> str:
    trains = verdict.released or verdict.expected
    return "not the line the release writes for " + " and ".join(f"{TRAIN[owner]} {version}" for owner, version in trains.items())


def page_violations(root: Path, base: str, names: "tuple[str, ...]", verdict: Verdict, swept: "set[str]") -> "list[str]":
    """The refusals of one page: every stamp the diff leaves as no bumper writes it."""
    page = _page(root, names, swept)
    now = (root / names[-1]).read_text(encoding="utf-8")
    return [
        f"{names[-1]}: edits a version stamp: {line.strip()!r} — {why}. A stamp is the line a bumper writes "
        "(scripts/bump_version.py, `--memory` for the memory train), never one set by hand"
        for line, why in page_refusals(page, _base_text(root, base, names[0]), now, verdict)
    ]


def stale_violations(root: Path, verdict: Verdict, swept: "set[str]") -> "list[str]":
    """Every line of the head tree's pages that both bumpers, run at the tree's own versions, would rewrite."""
    violations: "list[str]" = []
    for rel in _tracked(root, "*.md"):
        if VERSIONED_MD_EXCLUDE.search(rel) or not (root / rel).is_file():
            continue
        text = (root / rel).read_text(encoding="utf-8")
        written = _page(root, (rel,), swept).written(text, verdict.current, BUMPER.release_day())
        violations += [
            f"{rel}:{n}: stale version stamp {old.strip()!r}: the bumpers at the tree's versions write {new.strip()!r}; "
            "run scripts/bump_version.py at the current version (`--memory` for the memory train)"
            for n, (old, new) in enumerate(zip(text.split("\n"), written), start=1)
            if old != new
        ]
    return violations


def diff_violations(root: Path, base: str) -> list[str]:
    verdict = owning_versions(root, base)
    swept = BUMPER.swept_pages(root)
    violations: list[str] = []
    for names in changed_pages(root, base):
        if not VERSIONED_MD_EXCLUDE.search(names[-1]):
            violations += page_violations(root, base, names, verdict, swept)
    return violations + stale_violations(root, verdict, swept)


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
