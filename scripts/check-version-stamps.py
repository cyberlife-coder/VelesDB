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
  * diff-scoped (--base REF): a line carrying a version stamp in a Markdown
    file (CHANGELOGs excluded — they are governed by
    check-changelog-zones.py) is derived from the version that owns it, so
    it moves with that version and only with it. An added or modified stamp
    line is accepted when an owning version — the workspace's, or the one
    the `velesdb-memory` train carries on its own — moves forward in the same
    diff, every stamp of the line carries the value its owner now has, and
    the line carries the new value. That is what `scripts/bump_version.py`
    produces, and the release commit is checked like any other. Every other
    edit of a stamp line is refused: a hand edit on develop is a conflict at
    the next back-merge.

Also refuses a hardcoded `X.Y.Z` literal inside a `contains(...)` assertion
in Rust test files — the serve_tests.rs "8.1.0" that failed the back-merge
CI of #2749; tests must read env!("CARGO_PKG_VERSION").
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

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
_NAME = r"\b(?:" + "|".join(sorted(PACKAGES, key=len, reverse=True)) + r")(?![\w-])"

#: A stamp is a version one of our own names introduces: the name, then the
#: version, with nothing between them but what a page puts there (a closing
#: back-tick, a table border, blanks, an opening parenthesis) or the `@` of a
#: package spec. Four shapes, each one a line a release writes:
#:
#:   * a package of the list above, or `workspace`, and a bare triple right
#:     after it. A triple glued to a letter is not one, which keeps a release
#:     named by its tag in prose (`velesdb-core` pinned by git tag `v3.9.0`)
#:     out of the pattern; and a version further on the line is not introduced
#:     by the name: `velesdb-core requires tokio 1.40.0` holds no stamp;
#:   * `Applies to: <product> X.Y.Z` and `currently X.Y.Z`;
#:   * `covers vX.Y.Z`, the clause of the ROADMAP header (`roadmap_current`);
#:   * `` `<crate> vX.Y.Z` · Last updated: `` at the start of a line, the
#:     footer of a crate README (`crate_footer_stamp`).
#:
#: The `v` prefix is accepted in the last two only: they are anchored on the
#: words a release writes around the version, not on a name any sentence may
#: carry. A dependency line of a sample (`velesdb-core = "X.Y.Z"`) is not a
#: stamp here: `check-doc-freshness.py --guard versions` holds its value, and
#: a sample is added and reworded on develop like any other text.
STAMP_RE = re.compile(
    r"(?im)(?:"
    + _NAME + r"(?:`?(?:[ \t]*\|)?[ \t]*\(?|@)(?<![\w.])(" + _TRIPLE + r")|"
    r"\bapplies to:[ \t]*[\w-]+[ \t]+(" + _TRIPLE + r")|"
    r"\bcurrently[ \t]+`?(" + _TRIPLE + r")|"
    r"\bcovers\s+v?(" + _TRIPLE + r")|"
    r"^\s*`[\w-]+ v(" + _TRIPLE + r")` · Last updated:"
    r")"
)
#: Any dotted triple of a line, `v` prefix or not: how a line is asked whether
#: it carries the version a release moved to.
ANY_TRIPLE_RE = re.compile(r"(?<![\d.])" + _TRIPLE)
#: Where each owning version is declared: the workspace's, and the one the
#: `velesdb-memory` train (the crate and its node binding) carries on its own.
OWNING_MANIFESTS = ("Cargo.toml", "crates/velesdb-memory/Cargo.toml")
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


def owning_versions(root: Path, base: str) -> "tuple[set[str], set[str]]":
    """(what each owning version is now, the ones this diff moved forward)."""
    current: set[str] = set()
    released: set[str] = set()
    for manifest in OWNING_MANIFESTS:
        path = root / manifest
        now = declared_version(path.read_text(encoding="utf-8")) if path.exists() else None
        if now is None:
            continue
        current.add(now)
        if _moved_forward(_version_at(root, base, manifest), now):
            released.add(now)
    return current, released


def stamp_values(line: str) -> "list[str]":
    """The version of every stamp of a line."""
    return [next(v for v in m.groups() if v) for m in STAMP_RE.finditer(line)]


def stamp_refusal(line: str, current: "set[str]", released: "set[str]") -> str:
    """Why an added stamp line is not one its owning version produced, or ""."""
    if not released:
        return "no owning version changes in this diff"
    stray = sorted(set(stamp_values(line)) - current)
    if stray:
        return f"it carries {', '.join(stray)}, which no owning version declares"
    if not released & set(ANY_TRIPLE_RE.findall(line)):
        return f"it does not carry {' or '.join(sorted(released))}, the version this diff moves to"
    return ""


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


def added_lines(root: Path, base: str, *names: str) -> "list[str]":
    """The lines the diff adds to a page, read against the name it had at `base`.

    Asked for the new name alone, git shows a renamed page as a new one, with
    every line added. Lines are read after the first hunk header: what stands
    before it names the files, and a page line may open with `++` as well.
    """
    diff = _git(root, "diff", "--unified=0", "-M", base, "--", *names)
    _, _, hunks = diff.partition("\n@@")
    return [line[1:] for line in hunks.splitlines() if line.startswith("+")]


def diff_violations(root: Path, base: str) -> list[str]:
    violations: list[str] = []
    current, released = owning_versions(root, base)
    for names in changed_pages(root, base):
        rel = names[-1]
        if VERSIONED_MD_EXCLUDE.search(rel):
            continue
        for line in added_lines(root, base, *names):
            refusal = stamp_refusal(line, current, released) if STAMP_RE.search(line) else ""
            if refusal:
                violations.append(
                    f"{rel}: edits a version stamp: {line.strip()!r} — {refusal}. A stamp moves "
                    "with the version that owns it (scripts/bump_version.py at a release), "
                    "never by hand"
                )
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
