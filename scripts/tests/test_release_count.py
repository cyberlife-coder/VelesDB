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

What it prints per file (review r19 L2; docs round 27 item 64) was one line
per rule with what that rule matched: two lines for a page two rules read,
and 168 lines on a complete rerun before its `Bumped 0`. It is one line per
file the release changes, with the places it changed there, and nothing for
a file it leaves as it is.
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


def run_release(root: Path, which: str) -> "subprocess.CompletedProcess[str]":
    """A release, as a process."""
    env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
    return subprocess.run([sys.executable, "scripts/bump_version.py", *RELEASES[which]], cwd=root, capture_output=True,
                          text=True, encoding="utf-8", env=env, timeout=600)


def release(root: Path, which: str) -> "tuple[int, int]":
    """The exit code of a release and the count it printed."""
    done = run_release(root, which)
    printed = re.search(r"Bumped (\d+) location\(s\)", done.stdout)
    return done.returncode, int(printed.group(1)) if printed else -1


#: The line a release prints for a file it changed: the file and the places it changed there.
FILE_LINE = re.compile(r"(?m)^  OK   (\S+): (\d+)$")


def places_in_diff(root: Path, *paths: str) -> int:
    """The places `git diff` shows the work tree changes (in `paths`, when
    given): in each run of removed and added words, the larger of the two
    counts of words."""
    out = git(root, "diff", "-U0", "--no-color", "--word-diff=porcelain", f"--word-diff-regex={WORD}", "--", *paths)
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

    def test_each_file_it_changes_prints_one_line_with_the_places_it_changed_there(self):
        for which in RELEASES:
            with self.subTest(release=which), tempfile.TemporaryDirectory() as directory:
                root = copy_of_the_pages(directory)
                done = run_release(root, which)
                self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
                lines = FILE_LINE.findall(done.stdout)
                changed = git(root, "diff", "--name-only").split()
                self.assertEqual(sorted(rel for rel, _n in lines), sorted(changed), "one line per changed file, and only those")
                self.assertEqual({rel: int(n) for rel, n in lines}, {rel: places_in_diff(root, rel) for rel in changed})
                self.assertEqual(done.stdout.splitlines()[: len(lines)], [line for line in done.stdout.splitlines() if line.startswith("  ")])

    def test_a_rerun_of_a_release_prints_bumped_0_and_no_file(self):
        for which in RELEASES:
            with self.subTest(release=which), tempfile.TemporaryDirectory() as directory:
                root = copy_of_the_pages(directory)
                self.assertEqual(release(root, which)[0], 0)
                done = run_release(root, which)
                self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
                self.assertRegex(done.stdout, r"\A\nBumped 0 location\(s\) to [0-9.]+\.\nNext: [^\n]+\n\Z")


    def test_a_page_and_a_link_to_it_are_one_file(self):
        """A page the registry reaches twice, by its name and through a
        symbolic link to it, is written once and counted once (review r19
        nit 5; docs round 27 item 65): it printed 176 for 175 places."""
        with tempfile.TemporaryDirectory() as directory:
            root = copy_of_the_pages(directory)
            (root / "docs/LINKED.md").symlink_to("getting-started.md")
            git(root, "add", "-A")
            git(root, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "link")
            done = run_release(root, "workspace")
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            lines = FILE_LINE.findall(done.stdout)
            self.assertEqual(sorted(rel for rel, _n in lines), sorted(git(root, "diff", "--name-only").split()))
            self.assertIn(f"Bumped {places_in_diff(root)} location(s)", done.stdout)
            self.assertTrue((root / "docs/LINKED.md").is_symlink())

    def test_a_crate_readme_that_is_a_link_keeps_its_crate_s_name(self):
        """The footer names the crate of the page's own directory, not of the
        directory its file is in: the release missed it and stopped (review
        r20 N3; docs round 28 item 71)."""
        rel = "crates/velesdb-cli/README.md"
        with tempfile.TemporaryDirectory() as directory:
            root = copy_of_the_pages(directory)
            git(root, "mv", rel, "docs/CLI_README.md")
            (root / rel).symlink_to("../../docs/CLI_README.md")
            git(root, "add", "-A")
            git(root, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "link")
            done = run_release(root, "workspace")
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertIn("`velesdb-cli v8.3.0`", (root / "docs/CLI_README.md").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
