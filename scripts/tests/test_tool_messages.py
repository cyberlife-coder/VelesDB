"""The version tools' refusals read whole, whatever the locale (review r9 nits, r10 N1).

* Under `LC_ALL=C` with Python's UTF-8 overrides off and no
  `PYTHONIOENCODING`, a refusal holding `—` or a non-ASCII path crashed with
  `UnicodeEncodeError`, and the findings were lost. The stamp guard, the sync
  check, the docs freshness guard and the bumper share one setup of their
  output streams (`utf8_console.utf8_streams`): UTF-8, with any character it
  cannot write escaped.
* The stale-tree refusal names the bumper run that fixes the line, for its
  train, with the version to pass.
* A `*TARGETS` table the stamp guard cannot read as a literal is a named
  refusal, not a traceback.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest

from scripts.tests.version_stamps_fixture import ROOT, StampRepo, mod

SCRIPTS = ROOT / "scripts"
#: An ASCII-only locale, the UTF-8 overrides off, and no output encoding set.
ASCII_ONLY = {"LC_ALL": "C", "LANG": "C", "PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0"}
TOOLS = ("check-version-stamps.py", "check-version-sync.py", "check-doc-freshness.py", "bump_version.py")


def run(script: str, *args: str) -> subprocess.CompletedProcess:
    env = {key: value for key, value in os.environ.items() if key != "PYTHONIOENCODING"}
    return subprocess.run([sys.executable, str(SCRIPTS / script), *args], capture_output=True, env={**env, **ASCII_ONLY}, check=False)


class OutputEncodingTests(unittest.TestCase):
    def test_a_stamp_refusal_is_printed_under_an_ascii_locale(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = StampRepo(directory, {"docs/GUIDE.md": "# Guide\n\nApplies to: velesdb-core 8.2.0\n"})
            repo.write({"docs/GUIDE.md": "# Guide\n\nApplies to: velesdb-core 8.1.0\n"})
            done = run("check-version-stamps.py", "--root", str(repo.root), "--base", "HEAD")
        self.assertNotIn(b"Traceback", done.stderr, done.stderr.decode("utf-8", "replace"))
        self.assertEqual(done.returncode, 1)
        self.assertIn("edits a version stamp: 'Applies to: velesdb-core 8.1.0' — ", done.stdout.decode("utf-8"))

    def test_the_shared_setup_writes_utf8_to_an_ascii_stream(self):
        import io

        sys.path.insert(0, str(SCRIPTS))
        import utf8_console

        raw = io.BytesIO()
        stream = io.TextIOWrapper(raw, encoding="ascii", errors="strict")
        utf8_console.utf8_streams(stream)
        stream.write("a stamp — \udcc3 kept\n")
        stream.flush()
        self.assertEqual(raw.getvalue(), "a stamp — \\udcc3 kept\n".encode("utf-8"))

    def test_every_tool_sets_its_streams_up_through_the_shared_setup(self):
        for script in TOOLS:
            with self.subTest(script=script):
                self.assertIn("utf8_streams()", (SCRIPTS / script).read_text(encoding="utf-8"))


class NonAsciiPathTests(unittest.TestCase):
    """Review r10 N1: a page whose name is not ASCII, under an ASCII-only locale."""

    PAGE = "docs/caf\u00e9.md"

    def test_the_stamp_guard_reads_a_changed_page_with_a_non_ascii_name(self):
        for after, code in (("Applies to: velesdb-core 8.1.0\n", 1), ("Applies to: velesdb-core 8.2.0\nMore.\n", 0)):
            with self.subTest(after=after), tempfile.TemporaryDirectory() as directory:
                repo = StampRepo(directory, {self.PAGE: "# Caf\n\nApplies to: velesdb-core 8.2.0\n"})
                repo.write({self.PAGE: "# Caf\n\n" + after, "docs/na\u00efve.md": "# New\n"})
                done = run("check-version-stamps.py", "--root", str(repo.root), "--base", "HEAD")
                self.assertNotIn(b"Traceback", done.stderr, done.stderr.decode("utf-8", "replace"))
                self.assertEqual(done.returncode, code, done.stdout.decode("utf-8", "replace"))

    def test_both_guards_list_git_paths_through_one_helper(self):
        for script in ("check-version-stamps.py", "check-doc-freshness.py"):
            with self.subTest(script=script):
                self.assertIn("from git_paths import git_fields", (SCRIPTS / script).read_text(encoding="utf-8"))

    def test_the_freshness_guard_lists_a_non_ascii_name_as_the_file_system_names_it(self):
        import importlib.util

        spec = importlib.util.spec_from_file_location("check_doc_freshness_for_paths", SCRIPTS / "check-doc-freshness.py")
        guard = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(guard)
        with tempfile.TemporaryDirectory() as directory:
            repo = StampRepo(directory, {self.PAGE: "# Caf\n"})
            self.assertIn(self.PAGE, guard.tracked_files(repo.root))


class StaleTreeMessageTests(unittest.TestCase):
    def test_the_refusal_names_the_bumper_run_of_its_train(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = StampRepo(directory, {"docs/GUIDE.md": "# Guide\n"})
            repo.write({"docs/GUIDE.md": "# Guide\n\nApplies to: velesdb-core 8.1.0\n\nApplies to: velesdb-memory 0.17.0\n"})
            code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/GUIDE.md:3: stale version stamp", out)
        self.assertIn("run `python3 scripts/bump_version.py 8.2.0`", out)
        self.assertIn("docs/GUIDE.md:5: stale version stamp", out)
        self.assertIn("run `python3 scripts/bump_version.py --memory 0.18.0`", out)


class UnreadableTableTests(unittest.TestCase):
    def test_a_table_that_is_not_a_literal_is_a_named_refusal(self):
        source = 'TARGETS = [("docs/A.md", "toml")] + EXTRA\n'
        with tempfile.TemporaryDirectory() as directory:
            repo = StampRepo(directory, {"scripts/bump_version.py": 'TARGETS = [("docs/A.md", "toml")]\n'})
            repo.write({"scripts/bump_version.py": source})
            violations = mod.target_violations(repo.root, "HEAD")
        self.assertEqual(len(violations), 1, violations)
        self.assertIn("scripts/bump_version.py: TARGETS is not a literal list", violations[0])


if __name__ == "__main__":
    unittest.main()
