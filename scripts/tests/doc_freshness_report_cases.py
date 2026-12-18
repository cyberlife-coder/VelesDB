"""What `guard_tracked` finds and what `run` prints, pinned whole (docs round 23 item 50).

Both functions of `scripts/check-doc-freshness.py` were past the complexity
bar of a file this branch touches (CCN 12 and 10). These cases hold every
branch of each, output for output, so that their decomposition is a pure
refactor: a tree that is no git work tree, one without an entry document, an
entry document that is not tracked, and each kind of link (tracked, untracked,
missing, a directory with and without a tracked file, one leaving the tree);
then each mode of `run`, quiet and verbose, passing and failing, and a
guard that reports nothing it checked.
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "check-doc-freshness.py"


def _guard():
    """The guard module, loaded once under the name its own tests load it by."""
    if "check_doc_freshness" not in sys.modules:
        spec = importlib.util.spec_from_file_location("check_doc_freshness", SCRIPT_PATH)
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
    return sys.modules["check_doc_freshness"]


cdf = _guard()
UNTRACKED = "exists but is NOT tracked — absent from every clone, every CI run and every worktree."


class TrackedGuardCases(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="doc-tracked-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.root = self.tmp / "repo"
        self.root.mkdir()

    def write(self, rel: str, text: str = "x\n") -> None:
        (self.root / rel).parent.mkdir(parents=True, exist_ok=True)
        (self.root / rel).write_text(text, encoding="utf-8")

    def git(self, *args: str) -> None:
        subprocess.run(["git", "-C", str(self.root), *args], check=True, capture_output=True)

    def test_a_tree_that_is_no_work_tree_is_skipped(self) -> None:
        self.write("README.md", "[a](docs/A.md)\n")
        self.assertEqual(cdf.guard_tracked(self.root), ([], ["  (skipped -- not a git work tree)"]))

    def test_a_tree_without_an_entry_document_sweeps_nothing(self) -> None:
        self.git("init", "-q")
        expected = ("no entry document found at the root: this guard would sweep nothing. "
                    "Expected one of AGENTS.md, CLAUDE.md, CONTRIBUTING.md, README.md, docs/README.md.")
        self.assertEqual(cdf.guard_tracked(self.root), ([expected], []))
        # Through the command line too: a refusal, quiet or verbose, never an
        # IndexError on a guard that reports nothing it checked.
        for verbose in ([], ["-v"]):
            out = io.StringIO()
            with contextlib.redirect_stdout(out), self.subTest(verbose=verbose):
                self.assertEqual(cdf.main(["--root", str(self.root), "--guard", "tracked", *verbose]), 1)
                self.assertIn(f"     - {expected}\n", out.getvalue())
                # A refusal that names no file annotates no file (review r16
                # N3): the prose before its first colon is not a path.
                self.assertIn(f"::error::{expected}\n", out.getvalue())
                self.assertNotIn("::error file=", out.getvalue())

    def test_every_kind_of_link_and_an_untracked_entry_document(self) -> None:
        self.git("init", "-q")
        links = ["docs/A.md", "docs/B.md", "docs/C.md", "crates/x", "crates/y", "../outside.md", "https://example.test/", "#top"]
        self.write("README.md", "".join(f"[l]({link})\n" for link in links))
        self.write("CONTRIBUTING.md", "[a](docs/A.md)\n")
        for rel in ("docs/A.md", "crates/x/lib.rs"):
            self.write(rel)
        self.git("add", "README.md", "CONTRIBUTING.md", "docs/A.md", "crates/x/lib.rs")
        for rel in ("docs/B.md", "crates/y/lib.rs", "AGENTS.md"):
            self.write(rel)
        (self.tmp / "outside.md").write_text("x\n", encoding="utf-8")
        failures, info = cdf.guard_tracked(self.root)
        self.assertEqual(failures, [
            "AGENTS.md: an entry document that is NOT tracked. Every reader is told to start here, and no clone has it.",
            f"README.md: links `crates/y`, which {UNTRACKED}",
            f"README.md: links `docs/B.md`, which {UNTRACKED}",
            "README.md: links `docs/C.md`, which does not exist.",
        ])
        self.assertEqual(info, ["  ok  CONTRIBUTING.md (1 relative link(s))", "  ok  README.md (6 relative link(s))"])


def _fake(failures: "list[str]", info: "list[str]"):
    return lambda root: (list(failures), list(info))


FAKE_GUARDS = {
    "fine": (_fake([], ["first line", "second line"]), "a guard that passes"),
    "broken": (_fake(["a/b.md: one", "c.md: two"], ["checked 2"]), "a guard that fails"),
}


class RunCases(unittest.TestCase):
    def run_guards(self, names: "list[str]", mode: str, verbose: bool) -> "tuple[int, str]":
        out = io.StringIO()
        with mock.patch.dict(cdf.GUARDS, FAKE_GUARDS, clear=True), contextlib.redirect_stdout(out):
            code = cdf.run(Path("."), names, mode, verbose)
        return code, out.getvalue()

    def test_a_pass_quiet_and_verbose(self) -> None:
        head = "== guard 'fine': a guard that passes\n"
        self.assertEqual(self.run_guards(["fine"], "strict", False), (0, head + "   first line\n   PASS (fine)\n\nDoc freshness guards passed.\n"))
        self.assertEqual(self.run_guards(["fine"], "strict", True),
                         (0, head + "   first line\n   second line\n   PASS (fine)\n\nDoc freshness guards passed.\n"))

    def test_a_failure_in_each_mode(self) -> None:
        for mode, label, annotation, code, verdict in (("strict", "FAIL", "error", 1, "Doc freshness guards FAILED."),
                                                       ("warn", "WARN", "warning", 0, "Doc freshness guards passed.")):
            with self.subTest(mode=mode):
                self.assertEqual(self.run_guards(["broken", "fine"], mode, False), (code, (
                    "== guard 'broken': a guard that fails\n   checked 2\n"
                    f"   {label} (broken): 2 problem(s)\n"
                    f"     - a/b.md: one\n::{annotation} file=a/b.md::a/b.md: one\n"
                    f"     - c.md: two\n::{annotation} file=c.md::c.md: two\n\n"
                    "== guard 'fine': a guard that passes\n   first line\n   PASS (fine)\n\n"
                    f"{verdict}\n"
                )))
