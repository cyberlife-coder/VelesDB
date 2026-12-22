#!/usr/bin/env python3
"""Keep version stamps single-sourced (#2751 family B).

Release bumps write version stamps (workspace version in docs footers,
`Applies to: velesdb-core X.Y.Z`, the tauri demo lockfile, ...) directly
on main. A PR that edits the same lines on develop guarantees a merge
conflict at the next back-merge — 8 of the 19 conflicts of #2749 were
exactly this.

Two modes:

  * structural (always): every stamp shape and every install pin of both
    trains, on every page of the registry `bump_version.stamp_pages`, agrees
    with the manifest that owns it, as the docs freshness guard reads it
    (`registry_violations`): a stale or a future version is refused on any
    page, a line marked as history included when it is above the current
    version, so a half-bumped tree is caught on either branch. Each manifest
    a release writes (the root one, its velesdb-core pin included, and the
    memory train's) is what the bumpers write at the tree's own versions
    (`manifest_violations`): a stale or missing pin is refused without
    `--base` too. History has one owner, the `<!-- veles:history -->`
    marker on the line: no file-name list exempts a page.
  * diff-scoped (--base REF): the stamps of a Markdown page of the registry
    (CHANGELOGs are not in it — they are governed by
    check-changelog-zones.py) are written by
    a bumper, and only a bumper: `scripts/bump_version.py` for the workspace
    train, `scripts/bump_version.py --memory` for the memory train. A stamp
    is a line in a stamp's shape, found by the bumpers' own locators: a line
    a rule of a train writes (the page's targets, and the sweep when the docs
    freshness guard reads the page), known by its train and rule. A version
    named in prose is prose, on both trains: the prose claims of the sweep
    are not stamps, and a version a sentence names as history (a migration
    note, an ADR) is the page's to state. The train is the locator's, never
    a name read on the line. The head holds the stamps of the base in the
    same order: a stamp removed, or moved past another, is refused. A stamp
    the head adds (a new line, a new page) is accepted when it is what the
    bumpers write at the head's versions (its line is one they leave as it
    is) and a date it carries is not after the UTC day the guard runs; any
    other added stamp is refused. Each other head stamp is the line the
    bumpers write from its base stamp at the version each owner declares at
    the head, both trains composed on a line they share; where a rule dates
    the line, which it does only when the line's version moves, the day is
    one that exists, not before the page's, not after the UTC day the guard
    runs (the bumpers' clock), and any other date is kept, but for one: the
    review date, the date of a `Last updated:` header on a line no rule
    dates, may move by hand to a later day not after the UTC day the guard
    runs, the rest of the line being what the bumpers write. A release is
    therefore accepted, and so is a stale line brought up by running the
    bumper at the current version. Last, both bumpers run at the head's own
    versions over every page of the registry `bump_version.stamp_pages`
    (every Markdown page but a CHANGELOG, and every page of a `*TARGETS`
    table; a local run reads the pages git does not track yet, ignored ones
    aside) change nothing: a stale
    stamp, or a stale current claim in prose, is refused wherever it stands,
    on a page the diff does not touch too. A page that is renamed adds no
    stamp; one rewritten past the similarity git pairs names by reads as a
    new page. A line the head marks as history, unchanged but for the
    marker, is not an edit of its stamp: the marker guard judges it.

Also refuses a hardcoded `X.Y.Z` literal inside a `contains(...)` assertion
in Rust test files — the serve_tests.rs "8.1.0" that failed the back-merge
CI of #2749; tests must read env!("CARGO_PKG_VERSION").
"""

from __future__ import annotations

import argparse
import ast
import datetime
import difflib
import importlib.util
import re
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple

if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from doc_sources import MANIFESTS, declared_version, decode, read_page, run as boundary, train_versions  # noqa: E402  (a sibling module, not a package)
from doc_version_claims import LAST_UPDATED, MEMORY as SOURCE_MEMORY, STAMP_SHAPES, WORKSPACE as SOURCE_WORKSPACE  # noqa: E402
from git_paths import git_fields, tracked_paths  # noqa: E402
from utf8_console import utf8_streams  # noqa: E402

#: The version is a dotted triple that is not part of a longer dotted run:
#: `127.0.0.1` holds `127.0.0` and `0.0.1`, and an IPv4 address beside a
#: crate name is no stamp.
_TRIPLE = r"\d+\.\d+\.\d+\b(?!\.\d)"

#: The two trains that own a version.
WORKSPACE, MEMORY = "workspace", "memory"
#: Each train of this guard, by the name `doc_sources` reads its manifest under.
SOURCE_TRAIN = {WORKSPACE: SOURCE_WORKSPACE, MEMORY: SOURCE_MEMORY}
#: Any dotted triple of a line, `v` prefix or not: how a line is asked whether
#: it carries the version a release moved to.
ANY_TRIPLE_RE = re.compile(r"(?<![\d.])" + _TRIPLE)
#: Where each owning version is declared: the workspace's, and the one the
#: `velesdb-memory` train (the crate and its node binding) carries on its own.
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
#: The rules that rewrite a version a sentence names: prose on both trains,
#: which the bumpers keep current and no diff is held to.
PROSE_FORMATS = frozenset({BUMPER.RULE_FOR_CLAIM["prose-core-version"], BUMPER.MEMORY_RULE_FOR_CLAIM["prose-memory-version"]})
#: Two releases no line carries both of. A line one of them rewrites is a line
#: the release writes, whatever version and date it holds today.
PROBES = (("0.0.0", datetime.date(1970, 1, 1)), ("1.1.1", datetime.date(2000, 2, 2)))
#: Where a line's date is set before two lines are compared: a release dates
#: the lines it writes with the day it runs, which no diff can know.
SOME_DAY = datetime.date(2000, 1, 1)
HARDCODED_VERSION_ASSERT_RE = re.compile(r'\.contains\(\s*"(\d+\.\d+\.\d+)"\s*\)')


def workspace_version(root: Path) -> str:
    return train_versions(root)[SOURCE_WORKSPACE]


def _tracked(root: Path, pattern: str) -> list[str]:
    """The paths matching `pattern` git tracks or would (`git_paths.tracked_paths`)."""
    return tracked_paths(root, pattern)


def registry_violations(root: Path) -> list[str]:
    """Every stamp and pin of both trains, on every page of the registry,
    that the docs freshness guard's one reader refuses: a current one its
    manifest does not hold, and any one above its train's version (a marked
    line or a floor included). No page is skipped by its name."""
    return BUMPER.load_guard().guard_versions(root, stamps_only=True)[0]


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


def _version_at(root: Path, ref: str, manifest: str) -> str | None:
    """The version a manifest declared at `ref`, or None when it was not there."""
    shown = subprocess.run(["git", "-C", str(root), "show", f"{ref}:{manifest}"], capture_output=True)
    if shown.returncode != 0:
        return None
    where = f"{ref}:{manifest}"
    return declared_version(decode(shown.stdout, where), where, next(train for train, rel in MANIFESTS.items() if rel == manifest))


def _moved_forward(before: "str | None", now: str) -> bool:
    """True when `now` is a later release than `before`.

    A version that goes back is a branch cut before a release, read against
    the released base: not a release, and no stamp is derived from it.
    """
    if not all(re.fullmatch(r"\d+\.\d+\.\d+", v or "") for v in (before, now)):
        return False
    return BUMPER.load_claims().version_above(now, before)


class Verdict(NamedTuple):
    """What a diff is read against, by train: the version each declares now,
    the version its lines are held to, the ones the diff moves forward, and
    the (base, head) versions of each that goes back."""

    current: "dict[str, str]"
    expected: "dict[str, str]"
    released: "dict[str, str]"
    back: "dict[str, tuple[str, str]]"


def owning_versions(root: Path, base: str) -> Verdict:
    """The verdict of a diff against `base`.

    A train that moved forward, kept its version or appeared is held to the
    version it declares now. One that went back is a branch cut before a
    release, read against the released base: its lines are held to the base
    version, and no line is derived from the move.
    """
    verdict = Verdict({}, {}, {}, {})
    versions = train_versions(root)
    for owner, train in SOURCE_TRAIN.items():
        _read_train(verdict, owner, _version_at(root, base, MANIFESTS[train]), versions[train])
    return verdict


def _read_train(verdict: Verdict, owner: str, before: "str | None", now: str) -> None:
    """Enter in `verdict` the train `owner`, at `before` in the base and `now` at the head."""
    verdict.current[owner] = now
    verdict.expected[owner] = now
    if before and _moved_forward(now, before):
        verdict.expected[owner] = before
        verdict.back[owner] = (before, now)
    elif _moved_forward(before, now):
        verdict.released[owner] = now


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
        """The stamps of `text` in page order: each line a rule of a train writes, by rule; prose claims aside."""
        owned = [(owner, fmt) for owner, formats in self.formats.items() for fmt in dict.fromkeys(formats) if fmt not in PROSE_FORMATS]
        return sorted(Occurrence(n, f"{owner}:{fmt}") for owner, fmt in owned for n in self.rule_lines(text, fmt))

    def expected(self, text: str, versions: "dict[str, str]") -> "tuple[list[str], set[int]]":
        """What the bumpers write from `text` at `versions` on the UTC day the guard runs, and the lines they date.

        Read from the bumpers alone: a line they write differently on another
        day is one whose version moves, and its day is the run's. The lines
        are dated with today, the day a release run now writes, so a refusal
        shows a line the bumpers could write.
        """
        today, some = self.written(text, versions, BUMPER.release_day()), self.written(text, versions, SOME_DAY)
        return today, {n for n, (first, second) in enumerate(zip(today, some)) if first != second}


def _page(root: Path, names: "tuple[str, ...]", swept: "set[str]") -> Page:
    formats = {WORKSPACE: BUMPER.page_formats(names, swept), MEMORY: BUMPER.memory_page_formats(names, swept)}
    return Page(root / names[-1], formats)


def changed_pages(root: Path, base: str) -> "list[tuple[str, ...]]":
    """The Markdown pages the diff changes, and the pages git does not track yet
    (not ignored); a renamed one comes with the name it had."""
    fields = git_fields(root, "diff", "--name-status", "-z", "-M", "--diff-filter=d", base, "--", "*.md", "**/*.md")
    pages: "list[tuple[str, ...]]" = []
    at = 0
    while at < len(fields):
        names = 2 if fields[at].startswith("R") else 1
        pages.append(tuple(fields[at + 1 : at + 1 + names]))
        at += 1 + names
    untracked = git_fields(root, "ls-files", "-z", "--others", "--exclude-standard", "--", "*.md", "**/*.md")
    return pages + [(name,) for name in untracked]


def _base_text(root: Path, base: str, name: str) -> str:
    shown = subprocess.run(["git", "-C", str(root), "show", f"{base}:{name}"], capture_output=True)
    return decode(shown.stdout, f"{base}:{name}").replace("\r\n", "\n") if shown.returncode == 0 else ""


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
    train), prose claims aside. The head holds the occurrences of the page
    the bumpers write from the base at the head's versions, in the same
    order (a rule a release applies may drop one, as the roadmap header's
    clause), and each head occurrence is the line the bumpers write there.
    Prose is not read.
    """
    written, free = page.expected(base_text, verdict.expected)
    sides = Sides(base_text.split("\n"), written, now_text.split("\n"), page.occurrences("\n".join(written)), page.occurrences(now_text))
    sides, added = _additions(sides, page.written(now_text, verdict.current, BUMPER.release_day()))
    if [o.kind for o in sides.was] != [o.kind for o in sides.held]:
        return added + _set_refusals(sides)
    trains = _trains_by_line(sides.was)
    judged = [(sides.now[new], _edit_why(verdict, sides.base[old], written[old], sides.now[new], (old in free, trains[old]))) for old, new in _pairs(sides)]
    return added + [(line, why) for line, why in judged if why]


def _additions(sides: Sides, head: "list[str]") -> "tuple[Sides, list[tuple[str, str]]]":
    """The sides without the stamps the head adds, and each added stamp that is not the bumpers' output.

    A head holding more stamps of a rule than the bumpers write from the
    base adds the surplus: those on lines the diff inserts first, then the
    last. An added stamp is accepted when its line is what the bumpers write
    at the head's versions (`head`: the line they leave as it is), on a day
    that has come.
    """
    added = _surplus(sides, _inserted_lines(sides.written, sides.now))
    refused = {}
    for occurrence in (sides.held[n] for n in added):
        why = _added_why(sides.now[occurrence.line], head[occurrence.line])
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


def _added_why(line: str, head: str) -> str:
    """Why an added stamp is not the bumpers' output at the head's versions, or "".

    The bumpers leave the line as it is, and a date it carries is not after
    the UTC day the guard runs.
    """
    if line != head:
        return f"they write {head.strip()!r}"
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
    deleted, inserted = _changed_lines(sides.written, sides.now)
    refused = _removed(sides, deleted)
    if refused:
        return refused
    crossed = [held for was, held in zip(sides.was, sides.held) if was.kind != held.kind]
    moved = next((held for held in crossed if held.line in inserted), crossed[0])
    return [(sides.now[moved.line], REORDERED)]


def _removed(sides: Sides, deleted: "set[int]") -> "list[tuple[str, str]]":
    """Each stamp of a rule the head holds fewer of: those on lines the diff takes out first, then the last."""
    refused: "dict[str, str]" = {}
    for kind in dict.fromkeys(o.kind for o in sides.was + sides.held):
        was, held = _lines_of(sides.was, kind), _lines_of(sides.held, kind)
        gone = sorted(was, key=lambda n: (n not in deleted, -n))[: max(len(was) - len(held), 0)]
        refused.update({sides.written[line]: REMOVED.format(kind) for line in sorted(gone)})
    return list(refused.items())


def _changed_lines(written: "list[str]", now: "list[str]") -> "tuple[set[int], set[int]]":
    """The lines of the bumpers' output the diff takes out or rewrites, and the head lines it puts in or rewrites."""
    matcher = difflib.SequenceMatcher(None, written, now, autojunk=False)
    opcodes = [op for op in matcher.get_opcodes() if op[0] != "equal"]
    return {n for _, start, end, _, _ in opcodes for n in range(start, end)}, {n for *_, start, end in opcodes for n in range(start, end)}


def _lines_of(occurrences: "list[Occurrence]", kind: str) -> "list[int]":
    return [o.line for o in occurrences if o.kind == kind]


NOTHING_MOVED = "no owning version changes in this diff"
BACK = "{} goes back from {} to {}: no bumper writes a version below the base's"


def _edit_why(verdict: Verdict, before: str, written: str, line: str, place: "tuple[bool, set[str]]") -> str:
    """Why `line` is not what the bumpers write from `before` (`written`), or "".

    `place` says whether the bumpers date the line (its version moves) and
    which trains own its stamps, by the locators that found them.
    """
    dated, trains = place
    if not dated:
        return "" if line == written else _reviewed_why(verdict, before, written, line, trains)
    if _undated(line) == _undated(written):
        return _off_day(line, before, BUMPER.release_day())
    return _hand_edit_why(verdict, before, written, line, trains)


def _reviewed_why(verdict: Verdict, before: str, written: str, line: str, trains: "set[str]") -> str:
    """Why a line that is not the one the bumpers write is refused, or "" when only its review date moved, to a day it could have."""
    header, first = _review_header(line), _review_header(written)
    if header and first and line.replace(header, _undated(header), 1) == written.replace(first, _undated(first), 1):
        return _off_day(header, _review_header(before), BUMPER.release_day(), "the page was reviewed")
    return _hand_edit_why(verdict, before, written, line, trains)


def _review_header(line: str) -> str:
    """The `Last updated: <date>` of a line no rule dates, or "": the rules that date are the table's (`StampShape.dated`)."""
    header = re.search(LAST_UPDATED, line)
    ruled = any(shape.dated and shape.pattern.search(line) for shape in STAMP_SHAPES.values())
    return header.group() if header and not ruled else ""


def _hand_edit_why(verdict: Verdict, before: str, written: str, line: str, trains: "set[str]") -> str:
    """Why a line the bumpers do not write is refused: a train gone back, nothing moved, a version of a train, or the line they write."""
    gone = sorted(trains.intersection(verdict.back))
    if gone:
        return BACK.format(TRAIN[gone[0]], *verdict.back[gone[0]])
    edited = set(ANY_TRIPLE_RE.findall(line)) - set(ANY_TRIPLE_RE.findall(before))
    if not verdict.released and written == before and edited <= set(verdict.current.values()):
        return NOTHING_MOVED
    stray = _positional_strays(line, written, {verdict.expected[t]: t for t in trains if t in verdict.expected})
    return "it carries " + "; ".join(stray) if stray else f"{_not_written(verdict)}: {written.strip()!r}"


def _off_day(line: str, before: str, latest: datetime.date, what: str = "the release ran") -> str:
    """Why the date of `line` is no day `what` could have happened on, or "".

    Not before the day the page had (`before`), not after the UTC day the
    guard runs, and a day that exists.
    """
    day, first = BUMPER.stamp_date_of(line), BUMPER.stamp_date_of(before)
    if day is not None and (first is None or day >= first) and day <= latest:
        return ""
    floor = f"not before {first}, the page's, " if first else ""
    return f"its date is not a day {what} ({floor}not after {latest}, today in UTC)"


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
    now = read_page(root / names[-1])
    return [
        f"{names[-1]}: edits a version stamp: {line.strip()!r} — {why}. A stamp is the line a bumper writes "
        "(scripts/bump_version.py, `--memory` for the memory train), never one set by hand"
        for line, why in page_refusals(page, adopt_markers(_base_text(root, base, names[0]), now), now, verdict)
    ]


def adopt_markers(base_text: str, now_text: str) -> str:
    """The base page with each line the head marks as history, unchanged but for the marker, marked too.

    Marking a line is not an edit of its stamp: the line leaves the bumpers'
    sweep for the marker's, and the marker guard (`history_marker_violations`)
    judges it, refusing a marker on a current or future version.
    """
    marker = f" {BUMPER.load_claims().HISTORY_MARKER}"
    unmarked = {line.replace(marker, ""): line for line in now_text.split("\n") if marker in line}
    return "\n".join(unmarked.get(line, line) for line in base_text.split("\n"))


def bump_command(train: str, version: str) -> str:
    """The bumper run that writes `train` at `version`."""
    return f"python3 scripts/bump_version.py {'--memory ' if train == MEMORY else ''}{version}"


def _stale_lines(page: Page, text: str, versions: "dict[str, str]") -> "list[tuple[int, str, str, list[str]]]":
    """Each line the bumpers rewrite at `versions`: (line, old, new, the trains whose bumper rewrites it)."""
    day = BUMPER.release_day()
    lines = text.split("\n")
    by_train = {train: page.written(text, {train: version}, day) for train, version in versions.items()}
    return [
        (n, old, new, [train for train, written in by_train.items() if written[n - 1] != old])
        for n, (old, new) in enumerate(zip(lines, page.written(text, versions, day)), start=1)
        if old != new
    ]


def stale_violations(root: Path, current: "dict[str, str]", swept: "set[str]", pages: "list[str]") -> "list[str]":
    """Every line of `pages` that both bumpers, run at the tree's own versions `current`, would rewrite."""
    violations: "list[str]" = []
    for rel in pages:
        text = read_page(root / rel)
        violations += [
            f"{rel}:{n}: version stamp {old.strip()!r} differs from the tree's version: the bumpers at the tree's versions "
            f"write {new.strip()!r}; "
            "run " + " and ".join(f"`{bump_command(train, current[train])}`" for train in trains)
            for n, old, new, trains in _stale_lines(_page(root, (rel,), swept), text, current)
        ]
    return violations


def manifest_violations(root: Path) -> "list[str]":
    """Every line of the manifests a release writes that the bumpers, run at
    the tree's own versions, would rewrite: the structural pass's reading
    of the root manifest's velesdb-core pin, as `--base` reads it."""
    versions = train_versions(root)
    current = {owner: versions[train] for owner, train in SOURCE_TRAIN.items()}
    return stale_violations(root, current, set(), sorted(rel for rel in BUMPER.manifest_pages() if (root / rel).is_file()))


#: The scripts whose module-level `*TARGETS` tables list what a release writes.
TARGET_TABLES = ("scripts/bump_version.py", "scripts/check-version-sync.py")


def target_tables(source: str) -> "dict[str, set[tuple[str, str]] | None]":
    """Each module-level `*TARGETS` list of literal (path, format) pairs in `source`, by name.

    A table this guard cannot read as a literal maps to None: the caller
    names it, since an entry it cannot see is an entry it cannot hold.
    """
    tables: "dict[str, set[tuple[str, str]] | None]" = {}
    for node in ast.parse(source).body:
        for name in _assigned_tables(node):
            tables[name] = _literal_pairs(node.value)
    return tables


def _literal_pairs(value: "ast.expr | None") -> "set[tuple[str, str]] | None":
    """The (path, format) pairs a literal table holds, or None when it is not one."""
    try:
        return {tuple(entry) for entry in ast.literal_eval(value)}
    except (ValueError, TypeError, SyntaxError):
        return None


def _unreadable(script: str, side: str, tables: "dict[str, set[tuple[str, str]] | None]") -> "list[str]":
    """A refusal for each table of `script` at `side` that is not a literal list."""
    return [
        f"{script}: {table} is not a literal list of (path, format) pairs at {side}; "
        "write it as one so this guard can see what a release writes"
        for table, entries in tables.items()
        if entries is None
    ]


def _assigned_tables(node: ast.stmt) -> "list[str]":
    """The `*TARGETS` names a module-level statement assigns."""
    named = node.targets if isinstance(node, ast.Assign) else [node.target] if isinstance(node, ast.AnnAssign) else []
    return [n.id for n in named if isinstance(n, ast.Name) and n.id.endswith("TARGETS")]


def _rule_lines(root: Path, rel: str, fmt: str) -> "set[int] | None":
    """The lines of the head file `rel` the rule `fmt` writes; None for a rule the bumper cannot apply."""
    path = root / rel
    if not path.is_file():
        return set()
    try:
        return set(Page(path, {}).rule_lines(read_page(path), fmt))
    except RuntimeError:
        return None


def _carries(root: Path, rel: str, fmt: str, kept: "list[str]") -> bool:
    """Whether the head file `rel` holds a line the rule `fmt` writes that no
    rule of `kept` writes there (an unknown rule is assumed to write one):
    an entry re-keyed to a format that writes the same lines, or more, has
    not left."""
    lines = _rule_lines(root, rel, fmt)
    if lines is None:
        return True
    for other in kept:
        lines -= _rule_lines(root, rel, other) or set()
    return bool(lines)


def target_violations(root: Path, base: str) -> "list[str]":
    """Each entry a diff drops from a target table while its file still carries that stamp.

    The rules this guard applies are the head's: a diff that drops a page
    from the tables and edits its stamp would be judged by rules that no
    longer read it. An entry leaves with its stamp or its page.
    """
    violations: "list[str]" = []
    for script in TARGET_TABLES:
        head = read_page(root / script) if (root / script).is_file() else ""
        now, then = target_tables(head), target_tables(_base_text(root, base, script))
        violations += _unreadable(script, "the head", now) + _unreadable(script, f"the base {base}", then)
        violations += _dropped(root, script, now, then)
    return violations


def _dropped(root: Path, script: str, now: "dict[str, set | None]", then: "dict[str, set | None]") -> "list[str]":
    """Each entry a readable head table lost from its base table while its
    page still carries the stamp, written by no entry the table kept for it."""
    return [
        f"{script}: {table} drops {entry!r} while the page still carries that stamp; "
        "an entry leaves the table with its stamp or its page"
        for table, entries in then.items()
        if now.get(table, set()) is not None
        for entry in _left(root, entries or set(), now.get(table) or set())
    ]


def _left(root: Path, before: "set[tuple[str, str]]", after: "set[tuple[str, str]]") -> "list[tuple[str, str]]":
    """The entries of `before` missing from `after` whose page still carries
    their stamp, written by no entry `after` kept for that page."""
    return [entry for entry in sorted(before - after) if _carries(root, *entry, [fmt for rel, fmt in after if rel == entry[0]])]


def history_marker_violations(root: Path) -> "tuple[list[str], list[str]]":
    """The lines (`path:line`) of the tree's pages marked as history, and the markers refused.

    A line in a stamp's shape is current whatever words surround it; one that
    names an older release on purpose carries `<!-- veles:history -->`, and
    the release leaves it. A marker is the author's word, so the count is
    reported line by line for review, and a marker is refused where it holds
    no stamp shape, marks the current version of its train, or stands inside
    code on a line that holds a stamp. A floor or a history
    above the current version of its train is refused too: it names a
    release that has not run.
    """
    claims = BUMPER.load_claims()
    versions = train_versions(root)
    marked, violations = [], []
    for rel in BUMPER.stamp_pages(root):
        lines, refusals = claims.history_marks(read_page(root / rel), rel, versions)
        marked += [f"{rel}:{number}" for number in lines]
        violations += [f"{rel}:{refusal}" for refusal in refusals]
    return marked, violations


def diff_violations(root: Path, base: str) -> list[str]:
    verdict = owning_versions(root, base)
    swept = BUMPER.swept_pages(root)
    violations: list[str] = target_violations(root, base)
    registry = BUMPER.stamp_pages(root)
    for names in changed_pages(root, base):
        if names[-1] in registry:
            violations += page_violations(root, base, names, verdict, swept)
    pages = [rel for rel in registry if rel not in BUMPER.manifest_pages()]  # the manifests: `manifest_violations`
    return violations + stale_violations(root, verdict.current, swept, pages)


def main(argv: "list[str] | None" = None) -> int:
    utf8_streams()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=".", help="Repository root (default: cwd)")
    parser.add_argument(
        "--base",
        default=None,
        help="Git ref to diff against; a stamp line may change only with its owning version",
    )
    args = parser.parse_args(argv)
    # A file the guard cannot read is one refusal named by its path, exit 1,
    # never a traceback: `doc_sources.run`, the boundary of every version tool.
    return boundary("check-version-stamps", lambda: verdict(Path(args.root).resolve(), args.base))


def verdict(root: Path, base: "str | None") -> int:
    """The guard's run over `root`, diffed against `base` when one is given."""
    violations = registry_violations(root)
    violations += manifest_violations(root)
    violations += hardcoded_assert_violations(root)
    marked, refused = history_marker_violations(root)
    violations += refused
    if marked:
        print(f"{len(marked)} line{'' if len(marked) == 1 else 's'} marked as history (`<!-- veles:history -->`): read them in review.")
        for line in marked:
            print(f"  - {line}")
    if base:
        try:
            violations += diff_violations(root, base)
        except subprocess.CalledProcessError as exc:
            print(f"FAILED: cannot diff against base {base}: {exc}", file=sys.stderr)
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
