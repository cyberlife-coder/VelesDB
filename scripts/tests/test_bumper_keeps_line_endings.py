"""A release keeps each file's line endings (review r14 L3; docs round 21 item 44).

The one reader of the version tools reads a CRLF (or CR) line end as LF, so
every rule matches one way; the bumpers wrote that text back, so a release
turned every CRLF page it touched into an LF one, and its diff held every
line of the page. A bumper now writes each line back with the end it had:
a release changes the version and nothing else.
"""

from __future__ import annotations

import contextlib
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests import test_one_error_boundary as boundary
from scripts.tests.test_one_error_boundary import SCRIPTS, run, tree

if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import doc_sources  # noqa: E402  (a sibling module, not a package)

#: A page with CRLF ends, one LF line and a CR one among them, and a stamp the release moves.
PAGE = "docs/GUIDE.md"
CRLF = b"# Guide\r\n\r\nRun it.\nThen stop.\r\r\nLast updated: 2026-12-01 \xc2\xb7 Applies to: velesdb-core 8.2.0\r\n"


class LineEndingTests(unittest.TestCase):
    def test_a_release_changes_the_version_only(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            (root / PAGE).write_bytes(CRLF)
            subprocess.run(["git", "-C", str(root), "add", "-A"], check=True)
            done = run(root, "bumper")
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertEqual((root / PAGE).read_bytes(), CRLF.replace(b"8.2.0", b"8.3.0"))

    def test_a_memory_release_keeps_a_crlf_manifest(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            manifest = root / "crates/velesdb-memory/Cargo.toml"
            data = manifest.read_bytes().replace(b"\n", b"\r\n")
            manifest.write_bytes(data)
            done = run(root, "memory bumper")
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertEqual(manifest.read_bytes(), data.replace(b"0.18.0", b"0.19.0"))



class AtomicWriteTests(unittest.TestCase):
    """A page is replaced at once (review r17 nit 4; docs round 25 item 58):
    written beside it, synced, then renamed over it, so an interrupted write
    leaves the old bytes, never part of the new ones."""

    def test_the_new_bytes_and_mode_and_nothing_else(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_bytes(CRLF)
            page.chmod(0o755)
            text = doc_sources.read_page(page).replace("8.2.0", "8.3.0")
            self.assertTrue(doc_sources.write_page(page, text))
            self.assertEqual(page.read_bytes(), CRLF.replace(b"8.2.0", b"8.3.0"))
            self.assertEqual(page.stat().st_mode & 0o777, 0o755)
            self.assertEqual(os.listdir(directory), ["GUIDE.md"])

    def test_an_interrupted_write_leaves_the_old_bytes_and_no_temporary_file(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_bytes(CRLF)
            text = doc_sources.read_page(page).replace("8.2.0", "8.3.0")
            with mock.patch("os.replace", side_effect=OSError("interrupted")), self.assertRaises(doc_sources.UnwritableSource):
                doc_sources.write_page(page, text)
            self.assertEqual(page.read_bytes(), CRLF)
            self.assertEqual(os.listdir(directory), ["GUIDE.md"])

    def test_the_new_bytes_are_synced_before_the_rename(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_bytes(CRLF)
            calls = []
            with mock.patch("os.fsync", side_effect=lambda fd: calls.append("fsync")), \
                    mock.patch("os.replace", side_effect=lambda *a: calls.append("replace")):
                doc_sources.write_page(page, doc_sources.read_page(page).replace("8.2.0", "8.3.0"))
            self.assertEqual(calls, ["fsync", "replace"])


class WriteSemanticsTests(unittest.TestCase):
    """A page is written as `write_bytes` writes it (review r18 nits 2-4; docs
    round 26 item 61): through a symbolic link, and never over a page that
    may not be written; a write that fails names the page."""

    def test_a_linked_page_is_written_through_its_link(self):
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "real").mkdir()
            target, link = Path(directory) / "real" / "GUIDE.md", Path(directory) / "GUIDE.md"
            target.write_bytes(CRLF)
            link.symlink_to(target)
            self.assertTrue(doc_sources.write_page(link, doc_sources.read_page(link).replace("8.2.0", "8.3.0")))
            self.assertTrue(link.is_symlink())
            self.assertEqual(target.read_bytes(), CRLF.replace(b"8.2.0", b"8.3.0"))
            self.assertEqual(sorted(os.listdir(directory)), ["GUIDE.md", "real"])
            self.assertEqual(os.listdir(target.parent), ["GUIDE.md"])

    def test_a_read_only_page_is_refused_by_name_and_left_as_it_is(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_bytes(CRLF)
            page.chmod(0o444)
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                code = doc_sources.run("tool", lambda: doc_sources.write_page(page, "x\n"))
            self.assertEqual(code, 1)
            self.assertEqual(err.getvalue(), f"tool: cannot write {page}: it is read-only\n")
            self.assertEqual((page.read_bytes(), page.stat().st_mode & 0o777), (CRLF, 0o444))

    def test_a_write_the_system_refuses_names_the_page(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_bytes(CRLF)
            err = io.StringIO()
            with mock.patch("tempfile.mkstemp", side_effect=PermissionError(13, "Permission denied")), contextlib.redirect_stderr(err):
                code = doc_sources.run("tool", lambda: doc_sources.write_page(page, "x\n"))
            self.assertEqual(code, 1)
            self.assertEqual(err.getvalue(), f"tool: cannot write {page}: the system will not write it (Permission denied)\n")
            self.assertEqual(page.read_bytes(), CRLF)

    def test_a_release_refuses_a_read_only_page_before_its_first_write(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            (root / "docs/GUIDE.md").chmod(0o444)
            done = run(root, "bumper")
            self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
            self.assertIn(f"bump_version: cannot write {root / 'docs/GUIDE.md'}: it is read-only", done.stderr)
            self.assertEqual(subprocess.run(["git", "-C", str(root), "status", "--porcelain"], capture_output=True, text=True, check=True).stdout, "")


#: A release whose `k`-th page write kills the process before it writes, as
#: an interruption between two pages would: `K` and the bumper's arguments.
INTERRUPTED = """
import os, runpy, sys
sys.path.insert(0, "scripts")
import doc_sources
replace, writes, k = doc_sources._replace, [], int(sys.argv[1])
def interrupted(path, data):
    writes.append(path)
    if len(writes) == k:
        os._exit(9)
    replace(path, data)
doc_sources._replace = interrupted
sys.argv = ["scripts/bump_version.py", *sys.argv[2:]]
runpy.run_path("scripts/bump_version.py", run_name="__main__")
"""


def diff(root: Path) -> str:
    return subprocess.run(["git", "-C", str(root), "diff"], capture_output=True, text=True, check=True).stdout


class RerunTests(unittest.TestCase):
    """A release across files is not atomic; a rerun completes it (review r18
    nit 7; docs round 26 item 62): each page write of both bumpers is
    interrupted in turn, and the rerun leaves the diff of one clean run."""

    def test_a_rerun_completes_a_release_interrupted_at_each_write(self):
        for tool in ("bumper", "memory bumper"):
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                self.assertEqual(run(root, tool).returncode, 0)
                clean = diff(root)
            writes = clean.count("diff --git")
            self.assertGreater(writes, 1)
            for k in range(1, writes + 1):
                with self.subTest(tool=tool, k=k), tempfile.TemporaryDirectory() as directory:
                    root = tree(directory)
                    args = boundary.TOOLS[tool][1:]
                    killed = subprocess.run([sys.executable, "-c", INTERRUPTED, str(k), *args], cwd=root, capture_output=True, text=True)
                    self.assertEqual(killed.returncode, 9, killed.stdout + killed.stderr)
                    self.assertEqual(diff(root).count("diff --git"), k - 1)
                    again = run(root, tool)
                    self.assertEqual(again.returncode, 0, again.stdout + again.stderr)
                    self.assertEqual(diff(root), clean)
                    self.assertEqual(run(root, tool).stdout.count("Bumped 0 location(s)"), 1)


if __name__ == "__main__":
    unittest.main()
