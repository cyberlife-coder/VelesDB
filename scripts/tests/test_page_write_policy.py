"""A release replaces a page only where `write_bytes` could write it (review r19 nits 1-3; docs round 27 item 65).

A page is replaced by a temporary file renamed over it, which needs more
than the page's own write bit: the rename writes the page's directory, a
new file is the runner's and a hard link to the page keeps the old text.
So a page whose directory the runner may not write passed the pre-check
and the release wrote ten files before it failed, a page owned by another
user became the runner's, and a page with two names was split in two.

The policy, which `doc_sources.writable` states: a page is refused by
name, before the release writes anything, when its mode grants no write
(even to root, who could write it), when the runner may not write and
search its directory, when it has more than one hard link, and when the
runner cannot give its replacement its owner and group, which it keeps.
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

from scripts.tests.test_one_error_boundary import SCRIPTS, run, tree

if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import bump_version as bump  # noqa: E402  (a sibling module, not a package)
import doc_sources  # noqa: E402

TEXT = "Applies to: velesdb-core 8.2.0\n"
ACCESS = os.access


def refused(page: Path) -> str:
    """What the version tools print when `page` cannot be written, as `run` reports it."""
    err = io.StringIO()
    with contextlib.redirect_stderr(err):
        code = doc_sources.run("tool", lambda: doc_sources.write_page(page, TEXT.replace("8.2.0", "8.3.0")))
    assert code == 1, err.getvalue()
    return err.getvalue()


def no_writes_in(directory: Path):
    """`os.access` as it answers a runner who may not write `directory`."""
    def access(path, mode, *args, **kwargs):
        if Path(path) == directory and mode & os.W_OK:
            return False
        return ACCESS(path, mode, *args, **kwargs)
    return access


#: The fields of a `stat` result the owner check reads.
OWNER, GROUP = 4, 5


def another_user_s(name: str, field: int = OWNER):
    """The page `name` read as a page of another user, or of another group, in the runner's directory."""
    stat = Path.stat

    def foreign(path, **kwargs):
        fields = list(stat(path, **kwargs))
        return os.stat_result(fields[:field] + [fields[field] + (path.name == name)] + fields[field + 1:])
    return mock.patch.object(Path, "stat", foreign)


def status(root: Path) -> str:
    return subprocess.run(["git", "-C", str(root), "status", "--porcelain"], capture_output=True, text=True, check=True).stdout


class DirectoryTests(unittest.TestCase):
    def test_a_page_in_a_directory_the_runner_may_not_write_is_refused_by_name(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_text(TEXT, encoding="utf-8")
            with mock.patch("os.access", no_writes_in(Path(directory))):
                self.assertEqual(refused(page), f"tool: cannot write {page}: its directory {directory} may not be written\n")
            self.assertEqual(page.read_text(encoding="utf-8"), TEXT)

    def test_a_release_refuses_it_before_its_first_write(self):
        with tempfile.TemporaryDirectory() as directory:
            first, second = Path(directory) / "a" / "A.md", Path(directory) / "b" / "B.md"
            for page in (first, second):
                page.parent.mkdir()
                page.write_text(TEXT, encoding="utf-8")
            texts = {first: TEXT.replace("8.2.0", "8.3.0"), second: TEXT.replace("8.2.0", "8.3.0")}
            with mock.patch("os.access", no_writes_in(second.parent)), self.assertRaisesRegex(ValueError, "B.md: its directory .* may not be written"):
                bump._write(texts)
            self.assertEqual([page.read_text(encoding="utf-8") for page in (first, second)], [TEXT, TEXT])

    @unittest.skipIf(hasattr(os, "geteuid") and os.geteuid() == 0, "root may write any directory")
    def test_a_read_only_directory_is_refused_as_its_runner_finds_it(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "docs" / "GUIDE.md"
            page.parent.mkdir()
            page.write_text(TEXT, encoding="utf-8")
            page.parent.chmod(0o555)
            try:
                self.assertEqual(refused(page), f"tool: cannot write {page}: its directory {page.parent} may not be written\n")
            finally:
                page.parent.chmod(0o755)


class HardLinkTests(unittest.TestCase):
    def test_a_page_with_two_names_is_refused_by_name(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_text(TEXT, encoding="utf-8")
            os.link(page, Path(directory) / "OTHER.md")
            self.assertEqual(
                refused(page),
                f"tool: cannot write {page}: it has 2 hard links, and replacing it would leave the others on the old text\n",
            )
            self.assertEqual(page.read_text(encoding="utf-8"), TEXT)

    def test_a_release_refuses_it_before_its_first_write(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(str(Path(directory) / "repo"))
            os.link(root / "docs/GUIDE.md", Path(directory) / "GUIDE.copy")
            done = run(root, "bumper")
            self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
            self.assertIn(f"bump_version: cannot write {root / 'docs/GUIDE.md'}: it has 2 hard links", done.stderr)
            self.assertEqual(status(root), "")


class OwnerTests(unittest.TestCase):
    @unittest.skipUnless(hasattr(os, "geteuid") and os.geteuid() == 0, "only root gives a file away")
    def test_a_page_keeps_its_owner_and_group(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_text(TEXT, encoding="utf-8")
            os.chown(page, 65534, 65534)
            self.assertTrue(doc_sources.write_page(page, TEXT.replace("8.2.0", "8.3.0")))
            self.assertEqual((page.stat().st_uid, page.stat().st_gid), (65534, 65534))

    def test_a_page_whose_owner_cannot_be_kept_is_refused_by_name(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "GUIDE.md"
            page.write_text(TEXT, encoding="utf-8")
            with mock.patch("os.chown", side_effect=PermissionError(1, "Operation not permitted"), create=True):
                self.assertEqual(refused(page), f"tool: cannot write {page}: its owner and group cannot be kept (Operation not permitted)\n")
            self.assertEqual(page.read_text(encoding="utf-8"), TEXT)
            self.assertEqual(os.listdir(directory), ["GUIDE.md"], "no temporary file is left")

    def test_a_release_refuses_it_before_its_first_write(self):
        """r20 N2: the page was refused when its turn came, 31 files into the release."""
        with tempfile.TemporaryDirectory() as directory:
            first, second = Path(directory) / "A.md", Path(directory) / "B.md"
            for page in (first, second):
                page.write_text(TEXT, encoding="utf-8")
            texts = {first: TEXT.replace("8.2.0", "8.3.0"), second: TEXT.replace("8.2.0", "8.3.0")}
            with another_user_s("B.md"), mock.patch("os.chown", side_effect=PermissionError(1, "Operation not permitted"), create=True):
                with self.assertRaisesRegex(ValueError, "B.md: its owner and group cannot be kept \\(Operation not permitted\\)"):
                    bump._write(texts)
            self.assertEqual([page.read_text(encoding="utf-8") for page in (first, second)], [TEXT, TEXT])
            self.assertEqual(sorted(os.listdir(directory)), ["A.md", "B.md"], "no temporary file is left")

    def test_the_runner_s_own_page_of_another_group_is_asked_of_the_system_too(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(os.path.realpath(directory)) / "B.md"
            page.write_text(TEXT, encoding="utf-8")
            refusal = PermissionError(1, "Operation not permitted")
            with another_user_s("B.md", GROUP), mock.patch("os.chown", side_effect=refusal, create=True) as chown:
                with self.assertRaisesRegex(ValueError, "its owner and group cannot be kept"):
                    doc_sources.writable(page)
            self.assertEqual(chown.call_args.args[1:], (os.geteuid(), os.getegid() + 1))
            self.assertEqual(os.listdir(directory), ["B.md"])

    def test_the_check_leaves_no_file_beside_a_page_it_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "B.md"
            page.write_text(TEXT, encoding="utf-8")
            with another_user_s("B.md"), mock.patch("os.chown", create=True) as chown:
                doc_sources.writable(page)
            self.assertEqual(chown.call_count, 1, "the owner is asked of the system")
            self.assertEqual(os.listdir(directory), ["B.md"])


class ReadOnlyTests(unittest.TestCase):
    """The checks behind two claims of the policy that no test held (r20 N5)."""

    def test_a_page_the_system_will_not_let_the_runner_write_is_refused_whatever_its_mode(self):
        """A read-only filesystem: `os.access` answers no there, to root too, on a page of mode 0644."""
        with tempfile.TemporaryDirectory() as directory:
            page = Path(os.path.realpath(directory)) / "GUIDE.md"
            page.write_text(TEXT, encoding="utf-8")
            with mock.patch("os.access", no_writes_in(page)):
                self.assertEqual(refused(page), f"tool: cannot write {page}: it is read-only\n")
            self.assertEqual(page.read_text(encoding="utf-8"), TEXT)

    def test_the_directory_of_a_linked_page_is_the_one_its_file_is_in(self):
        """The rename happens beside the file a link names, not beside the link."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(os.path.realpath(directory))
            page, link = root / "pages" / "GUIDE.md", root / "links" / "GUIDE.md"
            for path in (page, link):
                path.parent.mkdir()
            page.write_text(TEXT, encoding="utf-8")
            link.symlink_to(page)
            with mock.patch("os.access", no_writes_in(page.parent)):
                self.assertEqual(refused(link), f"tool: cannot write {link}: its directory {page.parent} may not be written\n")
            with mock.patch("os.access", no_writes_in(link.parent)):
                self.assertTrue(doc_sources.write_page(link, TEXT.replace("8.2.0", "8.3.0")))


if __name__ == "__main__":
    unittest.main()
