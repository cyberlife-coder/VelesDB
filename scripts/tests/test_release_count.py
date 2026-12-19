"""A release counts the places it changes (review r18 L2; docs round 26 item 60).

"Bumped N location(s)" summed what each rule matched: a page that a target
rule and the sweep both read was counted twice (the wasm demo, the install
guide: 11 for 6 changes), a place rewritten to the value it held counted
too, so an idempotent rerun printed the same number, and a workspace
release that changed 161 version strings printed 210.

The count is now the number of places the release changes, each once,
read from what it writes. Each test runs a release, as a process, on a copy
of the repository's own pages (every page of the registry and the version
tools), and compares the printed count with the places `git diff` shows.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / "scripts"
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import bump_version as bump  # noqa: E402  (a sibling module, not a package)

#: A place, as `git diff --word-diff` reads one: a run of letters, digits and `_.+-`.
WORD = "[A-Za-z0-9_.+-]+"
#: The two releases, each at a version above the tree's, dated so a run on any day writes the same.
RELEASES = {"workspace": ["8.3.0", "2026-12-18"], "memory": ["--memory", "0.19.0", "2026-12-18"]}


def copy_of_the_pages(directory: str) -> Path:
    """A repository holding the version tools and every page of the registry, as the repository has them, committed."""
    root = Path(directory)
    shutil.copytree(SCRIPTS, root / "scripts", ignore=shutil.ignore_patterns("tests", "__pycache__", "*.pyc"))
    for rel in bump.stamp_pages(ROOT):
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / rel, root / rel)
    git(root, "init", "-q")
    git(root, "add", "-A")
    git(root, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "base")
    return root


def git(root: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, encoding="utf-8", check=True).stdout


def release(root: Path, which: str) -> "tuple[int, int]":
    """The exit code of a release and the count it printed."""
    env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
    done = subprocess.run([sys.executable, "scripts/bump_version.py", *RELEASES[which]], cwd=root, capture_output=True,
                          text=True, encoding="utf-8", env=env, timeout=600)
    printed = re.search(r"Bumped (\d+) location\(s\)", done.stdout)
    return done.returncode, int(printed.group(1)) if printed else -1


def places_in_diff(root: Path) -> int:
    """The places `git diff` shows the work tree changes: in each run of removed and
    added words, the larger of the two counts of words."""
    out = git(root, "diff", "-U0", "--no-color", "--word-diff=porcelain", f"--word-diff-regex={WORD}")
    places, removed, added = 0, 0, 0
    for line in out.splitlines():
        if line.startswith(("diff --git", "index ", "--- ", "+++ ", "@@")) or not line.startswith(("-", "+")):
            places, removed, added = places + max(removed, added), 0, 0
        elif line.startswith("-"):
            removed += len(re.findall(WORD, line[1:]))
        else:
            added += len(re.findall(WORD, line[1:]))
    return places + max(removed, added)


class CountTests(unittest.TestCase):
    def test_the_printed_count_is_the_number_of_places_the_diff_changes(self):
        for which in RELEASES:
            with self.subTest(release=which), tempfile.TemporaryDirectory() as directory:
                root = copy_of_the_pages(directory)
                code, printed = release(root, which)
                self.assertEqual(code, 0)
                self.assertGreater(printed, 0)
                self.assertEqual(printed, places_in_diff(root))

    def test_a_rerun_of_a_release_prints_bumped_0(self):
        for which in RELEASES:
            with self.subTest(release=which), tempfile.TemporaryDirectory() as directory:
                root = copy_of_the_pages(directory)
                self.assertEqual(release(root, which)[0], 0)
                self.assertEqual(release(root, which), (0, 0))


if __name__ == "__main__":
    unittest.main()
