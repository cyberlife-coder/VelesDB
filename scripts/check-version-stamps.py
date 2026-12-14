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
    excluded — they are governed by check-changelog-zones.py) is derived
    from the version that owns it, so it moves with that version and only
    with it. A stamp line of the workspace is a line `scripts/bump_version.py`
    rewrites: the guard does not describe one, it asks the bumper, applying
    the rules the release applies to that page (its `TARGETS` entries, and
    the sweep when the docs freshness guard reads it) and keeping the lines
    they change. The memory train has no bumper: a stamp of it is a version
    one of its names introduces (`MEMORY_STAMP_RE`). A changed line, on
    either side of the diff, that is a stamp is accepted when an owning
    version moves forward in the same diff, the line is the one the release
    writes for the workspace version it now declares (its date aside only
    where a rule dates the line; elsewhere the release keeps the date the
    page had, so the line must be one it writes from the base page), every
    version of the line one of our names introduces carries the value its
    owner now has, and the line carries the new value. One edit needs no
    release: a catch-up, a stamp line that was stale against an owner the
    diff does not move, rewritten with the version that owner declares and
    nothing else, into a line that carries no other stray (a release that
    missed the line left it there; no later release rewrites it). Every other edit of a stamp line is
    refused, its removal included: a hand edit on develop is a conflict at
    the next back-merge. A page that is renamed adds no line; one rewritten
    past the similarity git pairs names by reads as a new page.

Also refuses a hardcoded `X.Y.Z` literal inside a `contains(...)` assertion
in Rust test files — the serve_tests.rs "8.1.0" that failed the back-merge
CI of #2749; tests must read env!("CARGO_PKG_VERSION").
"""

from __future__ import annotations

import argparse
import datetime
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
#: A stamp of the memory train, which no script writes: a version one of its
#: names introduces, with nothing between them but what a page puts there (a
#: closing back-tick, a table border, blanks, an opening parenthesis) or the
#: `@` of a package spec; or the `` `<name> vX.Y.Z` · Last updated: `` footer
#: of its README. A version glued to a letter is not one (`v0.18.0` in prose
#: names a release by its tag), and a version further on the line is not
#: introduced by the name.
MEMORY_STAMP_RE = re.compile(
    r"(?im)(?:"
    + _MEMORY_NAME + r"(?:`?(?:[ \t]*\|)?[ \t]*\(?|@)(" + _TRIPLE + r")|"
    r"^\s*`" + _MEMORY_NAME + r" v(" + _TRIPLE + r")` · Last updated:"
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


def owning_versions(root: Path, base: str) -> "tuple[dict[str, str], dict[str, str], dict[str, str]]":
    """(the version each train declares now, the ones this diff moved forward, the ones it left as they were), by train."""
    current: "dict[str, str]" = {}
    released: "dict[str, str]" = {}
    held: "dict[str, str]" = {}
    for owner, manifest in OWNING_MANIFESTS.items():
        path = root / manifest
        now = declared_version(path.read_text(encoding="utf-8")) if path.exists() else None
        if now is None:
            continue
        current[owner] = now
        before = _version_at(root, base, manifest)
        if _moved_forward(before, now):
            released[owner] = now
        elif before == now:
            held[owner] = now
    return current, released, held


def versions_of(line: str) -> "list[tuple[str, str | None]]":
    """Every version of a line, with the train it is held to.

    A bare version belongs to the last of our names before it on the line,
    however far: `velesdb-wasm 8.3.0 loads it, 7.0.0 did not` holds two
    versions of the workspace. None when no name of ours precedes it (the
    format version in another cell of the row), and for a release named by
    its tag, `vX.Y.Z`, outside the memory footer: neither is held to a train
    here. Where the workspace release writes the line, `workspace_strays`
    holds the rest.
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


class Page(NamedTuple):
    """A page as the release sees it: the rules it applies there, and the lines they rewrite."""

    path: Path
    formats: "list[str]"

    def written(self, text: str, version: str, date: "datetime.date") -> "list[str]":
        """The lines of `text` once a release to `version` has rewritten them."""
        lines = BUMPER.release_rewrite(text, self.path, self.formats, version, date).split("\n")
        if len(lines) != len(text.split("\n")):
            raise RuntimeError(f"{self.path}: a release rule adds or removes a line; the guard cannot pair them")
        return lines

    def workspace_lines(self, text: str) -> "set[int]":
        """The 1-based lines of `text` the workspace release rewrites."""
        lines = text.split("\n")
        return {n for version, date in PROBES for n, (old, new) in enumerate(zip(lines, self.written(text, version, date)), start=1) if old != new}


def memory_lines(text: str) -> "set[int]":
    """The 1-based lines of `text` that hold a stamp of the memory train."""
    return {n for n, line in enumerate(text.split("\n"), start=1) if MEMORY_STAMP_RE.search(line)}


def workspace_strays(line: str, written: "str | None", version: str) -> "list[str]":
    """How a line the workspace release writes departs from what it writes for `version`."""
    if written is None or BUMPER._stamp_date(line, SOME_DAY) == BUMPER._stamp_date(written, SOME_DAY):
        return []
    held, wanted = ANY_TRIPLE_RE.findall(line), ANY_TRIPLE_RE.findall(written)
    stray = [f"{a} where the workspace declares {version}" for a, b in zip(held, wanted) if a != b]
    if stray and len(held) == len(wanted):
        return stray
    return [f"not the line the release writes for the workspace {version}: {written.strip()!r}"]


def line_strays(line: str, written: "str | None", current: "dict[str, str]") -> "list[str]":
    """How a stamp line departs from the versions its owners declare, and from the line the release writes there."""
    stray = workspace_strays(line, written, current.get(WORKSPACE, ""))
    return list(dict.fromkeys(filter(None, stray + [_stray(value, owner, current) for value, owner in versions_of(line)])))


def stamp_refusal(line: str, written: "str | None", current: "dict[str, str]", released: "dict[str, str]") -> str:
    """Why a stamp line is not one its owning version produced, or "".

    `written` is the line the release writes there for the workspace version
    the tree declares, None when the workspace release does not write it.
    """
    stray = line_strays(line, written, current)
    if stray:
        return "it carries " + "; ".join(stray)
    if not released:
        return "no owning version changes in this diff"
    if not _carries_a_move(written, versions_of(line), released):
        return f"it does not carry {' or '.join(sorted(released.values()))}, the version this diff moves to"
    return ""


def _carries_a_move(written: "str | None", versions: "list[tuple[str, str | None]]", released: "dict[str, str]") -> bool:
    """Whether the line is one the workspace release wrote, or carries the version the memory train moved to."""
    if written is not None and WORKSPACE in released:
        return True
    return any(owner == MEMORY and released.get(MEMORY) == value for value, owner in versions)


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


HUNK_RE = re.compile(r"^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@")


class Hunk(NamedTuple):
    """The lines one hunk of the diff removes and adds, each with its 1-based number."""

    removed: "list[tuple[int, str]]"
    added: "list[tuple[int, str]]"


def hunks(root: Path, base: str, *names: str) -> "list[Hunk]":
    """The hunks of a page's diff, read against the name it had at `base`.

    Asked for the new name alone, git shows a renamed page as a new one, with
    every line added. Lines are read after a hunk header: what stands before
    the first one names the files, and a page line may open with `++` as well.
    """
    found: "list[Hunk]" = []
    old = new = 0
    for line in _git(root, "diff", "--unified=0", "-M", base, "--", *names).split("\n"):
        header = HUNK_RE.match(line)
        if header:
            old, new = int(header.group(1)), int(header.group(2))
            found.append(Hunk([], []))
        elif found and line[:1] == "-":
            found[-1].removed.append((old, line[1:]))
            old += 1
        elif found and line[:1] == "+":
            found[-1].added.append((new, line[1:]))
            new += 1
    return found


def _base_text(root: Path, base: str, name: str) -> str:
    shown = subprocess.run(["git", "-C", str(root), "show", f"{base}:{name}"], capture_output=True, text=True)
    return shown.stdout if shown.returncode == 0 else ""


class Verdict(NamedTuple):
    """What a diff is read against: the versions the tree declares, the ones it moved, and the ones it left."""

    current: "dict[str, str]"
    released: "dict[str, str]"
    held: "dict[str, str]"


class Sides(NamedTuple):
    """A changed page on both sides of the diff, and what the release writes on the new one."""

    before: "set[int]"
    after: "set[int]"
    release: "set[int]"
    written: "list[str]"
    #: The lines of `release` the release dates with the day it runs.
    dated: "set[int]"
    #: The lines the release writes on the page as it stood at the base, or
    #: None for a page that was not there.
    from_base: "set[str] | None"


def _sides(root: Path, base: str, names: "tuple[str, ...]", swept: "set[str]", version: "str | None") -> Sides:
    """The stamp lines of the page before and after, and the lines the release writes for `version`."""
    page = Page(root / names[-1], BUMPER.page_formats(names, swept))
    text = (root / names[-1]).read_text(encoding="utf-8")
    release = page.workspace_lines(text)
    written = page.written(text, version, SOME_DAY) if version and release else []
    other_day = page.written(text, version, OTHER_DAY) if written else []
    dated = {n for n, (one, other) in enumerate(zip(written, other_day), start=1) if one != other}
    shown = _base_text(root, base, names[0])
    base_page = Page(root / names[0], page.formats)
    before = base_page.workspace_lines(shown) | memory_lines(shown)
    from_base = set(base_page.written(shown, version, SOME_DAY)) if shown and written else None
    return Sides(before, release | memory_lines(text), release, written, dated, from_base)


def hunk_refusals(hunk: Hunk, sides: Sides, verdict: Verdict) -> "list[tuple[str, str]]":
    """(line, why) for the stamp lines of one hunk that no release wrote.

    An added stamp line is judged on its own. A removed one is refused where
    no added line already was, when nothing moved in the diff, or when the
    hunk takes out more stamp lines than it puts back.
    """
    hunk = _without_catch_ups(hunk, sides, verdict)
    refused = [(line, why) for number, line in hunk.added if (why := _added_refusal(number, line, sides, verdict))]
    return refused or _removed_refusal(hunk, sides, verdict)


def caught_up(line: str, held: "dict[str, str]") -> "str | None":
    """`line` with each version its owner left behind set to the one that owner declares, or None when none was."""
    found = [(m, owner) for m, (_, owner) in zip(ANY_TRIPLE_RE.finditer(line), versions_of(line))]
    stale = [(m, owner) for m, owner in found if _stray(m.group(), owner, held)]
    if not stale:
        return None
    parts, at = [], 0
    for match, owner in stale:
        parts += [line[at : match.start()], held[owner]]
        at = match.end()
    return "".join(parts) + line[at:]


def _without_catch_ups(hunk: Hunk, sides: Sides, verdict: Verdict) -> Hunk:
    """The hunk less each stamp line it brings up to the version its owner declares, paired in order.

    A catch-up is a stamp line that was stale against an owner this diff does
    not move, rewritten with that owner's version and nothing else, into a line
    that carries no other stray: the one edit of a stamp made by hand.
    """
    pairs = zip(_stamp_rows(hunk.removed, sides.before), _stamp_rows(hunk.added, sides.after))
    caught = [(old, new) for old, new in pairs if _is_catch_up(old[1], new, sides, verdict)]
    return Hunk(_rows_less(hunk.removed, [old for old, _ in caught]), _rows_less(hunk.added, [new for _, new in caught]))


def _stamp_rows(rows: "list[tuple[int, str]]", stamps: "set[int]") -> "list[tuple[int, str]]":
    return [row for row in rows if row[0] in stamps]


def _rows_less(rows: "list[tuple[int, str]]", gone: "list[tuple[int, str]]") -> "list[tuple[int, str]]":
    return [row for row in rows if row not in gone]


def _is_catch_up(old: str, new: "tuple[int, str]", sides: Sides, verdict: Verdict) -> bool:
    number, line = new
    if caught_up(old, verdict.held) != line:
        return False
    written = sides.written[number - 1] if number in sides.release else None
    return not line_strays(line, written, verdict.current)


def _added_refusal(number: int, line: str, sides: Sides, verdict: Verdict) -> str:
    if number not in sides.after:
        return ""
    written = sides.written[number - 1] if number in sides.release else None
    why = stamp_refusal(line, written, verdict.current, verdict.released)
    if why or written is None or number in sides.dated or sides.from_base is None or line in sides.from_base:
        return why
    return _kept_date_refusal(verdict)


def _kept_date_refusal(verdict: Verdict) -> str:
    """A line whose rule writes no date, written with one the page did not have."""
    version = verdict.current.get(WORKSPACE, "")
    return f"not the line the release writes for the workspace {version}: its rule writes no date, and keeps the one the page had"


def _removed_refusal(hunk: Hunk, sides: Sides, verdict: Verdict) -> "list[tuple[str, str]]":
    removed = [line for number, line in hunk.removed if number in sides.before]
    put_back = sum(number in sides.after for number, _ in hunk.added)
    if not removed or (verdict.released and len(removed) <= put_back):
        return []
    return [(removed[0], "the line the release writes is gone" if verdict.released else "no owning version changes in this diff")]


def page_violations(root: Path, base: str, names: "tuple[str, ...]", verdict: Verdict, swept: "set[str]") -> "list[str]":
    """The refusals of one page: every stamp line it adds or removes, judged by hunk."""
    sides = _sides(root, base, names, swept, verdict.current.get(WORKSPACE))
    return [
        f"{names[-1]}: edits a version stamp: {line.strip()!r} — {why}. A stamp moves with the version "
        "that owns it (scripts/bump_version.py at a release), never by hand"
        for hunk in hunks(root, base, *names)
        for line, why in hunk_refusals(hunk, sides, verdict)
    ]


def diff_violations(root: Path, base: str) -> list[str]:
    verdict = Verdict(*owning_versions(root, base))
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
