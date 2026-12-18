"""A release keeps each file's line endings (review r14 L3; docs round 21 item 44).

The one reader of the version tools reads a CRLF (or CR) line end as LF, so
every rule matches one way; the bumpers wrote that text back, so a release
turned every CRLF page it touched into an LF one, and its diff held every
line of the page. A bumper now writes each line back with the end it had:
a release changes the version and nothing else.
"""

from __future__ import annotations

import subprocess
import tempfile
import unittest

from scripts.tests.test_one_error_boundary import run, tree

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


if __name__ == "__main__":
    unittest.main()
