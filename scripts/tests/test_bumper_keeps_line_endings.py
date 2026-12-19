"""A release keeps each file's line endings (review r14 L3; docs round 21 item 44).

The one reader of the version tools reads a CRLF (or CR) line end as LF, so
every rule matches one way; the bumpers wrote that text back, so a release
turned every CRLF page it touched into an LF one, and its diff held every
line of the page. A bumper now writes each line back with the end it had:
a release changes the version and nothing else.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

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
            with mock.patch("os.replace", side_effect=OSError("interrupted")), self.assertRaises(OSError):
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


class RerunTests(unittest.TestCase):
    """A release across files is not atomic; a rerun completes it (review r17 nit 4)."""

    def test_a_rerun_completes_a_release_and_changes_no_written_file(self):
        for tool in ("bumper", "memory bumper"):
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                self.assertEqual(run(root, tool).returncode, 0)
                written = {path: path.read_bytes() for path in root.rglob("*") if path.is_file() and ".git" not in path.parts}
                again = run(root, tool)
                with self.subTest(tool=tool):
                    self.assertEqual(again.returncode, 0, again.stdout + again.stderr)
                    self.assertEqual({path: path.read_bytes() for path in written}, written)


if __name__ == "__main__":
    unittest.main()
