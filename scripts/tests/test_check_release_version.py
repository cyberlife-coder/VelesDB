"""`scripts/check-release-version.py`: a publisher pushes only the version its tree is.

docker-publish took any `version` on a manual dispatch and tagged whatever ref
it ran on as that release, and a leading `v` made metadata-action drop the
semver tags and push `latest` alone. release.yml compared the tag with the
workspace version for a final release only, so a `-rc` could be cut from any
tree. One script now owns the check, run before any push by every publisher
that takes a version, and the decision whether that version may move `latest`.
"""

from __future__ import annotations

import importlib.util
import os
import sys
import tempfile
import types
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "check-release-version.py"


def _load_script() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("check_release_version", SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


crv = _load_script()

WORKSPACE = '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "{version}"\nedition = "2021"\n'
MEMORY = '[package]\nname = "velesdb-memory"\nversion = "{version}"\n\n[dependencies.x]\nversion = "9.9.9"\n'


def tree(workspace: str = "8.2.0", memory: str = "0.18.0") -> Path:
    root = Path(tempfile.mkdtemp())
    (root / "crates" / "velesdb-memory").mkdir(parents=True)
    (root / "Cargo.toml").write_text(WORKSPACE.format(version=workspace), encoding="utf-8")
    (root / "crates" / "velesdb-memory" / "Cargo.toml").write_text(
        MEMORY.format(version=memory), encoding="utf-8"
    )
    return root


class VersionProblem(unittest.TestCase):
    def test_the_tree_version_and_its_pre_releases_pass(self) -> None:
        for version, manifest in (
            ("8.2.0", "8.2.0"),
            ("8.2.0-rc.1", "8.2.0"),
            ("8.2.0-rc.1", "8.2.0-rc.1"),
            ("0.18.0-beta.2.x-y", "0.18.0"),
        ):
            with self.subTest(version=version, manifest=manifest):
                self.assertIsNone(crv.version_problem(version, manifest))

    def test_each_wrong_version_is_refused(self) -> None:
        for version, manifest in (
            ("8.1.0", "8.2.0"),  # another release's version
            ("8.1.0-rc.1", "8.2.0"),  # an rc cut from a tree that is not that release
            ("8.2.0", "8.2.0-rc.1"),  # a final release from an rc tree
            ("v8.2.0", "8.2.0"),  # metadata-action then pushes `latest` alone
            ("8.2", "8.2.0"),
            ("8.2.0-", "8.2.0"),
            ("8.2.0-rc..1", "8.2.0"),
            ("8.2.0+build", "8.2.0"),
            ("", "8.2.0"),
            (" 8.2.0", "8.2.0"),
        ):
            with self.subTest(version=version, manifest=manifest):
                self.assertIsNotNone(crv.version_problem(version, manifest))


class MovesLatest(unittest.TestCase):
    TAGS = ["v8.1.0", "v8.2.0", "v7.9.4", "v8.3.0-rc.1", "velesdb-memory-v0.18.0"]

    def test_the_highest_final_release_moves_latest(self) -> None:
        self.assertTrue(crv.moves_latest("8.2.0", self.TAGS, "v"))
        self.assertTrue(crv.moves_latest("8.2.1", self.TAGS, "v"))
        self.assertTrue(crv.moves_latest("9.0.0", [], "v"))

    def test_a_backport_never_moves_latest(self) -> None:
        self.assertFalse(crv.moves_latest("8.1.1", self.TAGS, "v"))
        self.assertFalse(crv.moves_latest("7.9.5", self.TAGS, "v"))

    def test_a_pre_release_never_moves_latest(self) -> None:
        self.assertFalse(crv.moves_latest("8.3.0-rc.2", self.TAGS, "v"))

    def test_versions_compare_as_numbers_not_text(self) -> None:
        self.assertFalse(crv.moves_latest("8.9.0", ["v8.10.0"], "v"))
        self.assertTrue(crv.moves_latest("8.10.0", ["v8.9.0"], "v"))

    def test_another_train_tags_are_not_compared(self) -> None:
        tags = ["velesdb-memory-v0.18.0", "v8.2.0"]
        self.assertTrue(crv.moves_latest("0.18.0", tags, "velesdb-memory-v"))
        self.assertFalse(crv.moves_latest("0.17.2", tags, "velesdb-memory-v"))

    def test_ls_remote_output_is_read(self) -> None:
        text = "abc\trefs/tags/v8.2.0\ndef\trefs/tags/v8.1.0\n\nv7.0.0\n"
        self.assertEqual(crv.read_tags(text), ["v8.2.0", "v8.1.0", "v7.0.0"])


class Main(unittest.TestCase):
    def run_main(self, *argv: str) -> "tuple[int, str]":
        output = Path(tempfile.mkdtemp()) / "out"
        output.write_text("", encoding="utf-8")
        previous = os.environ.get("GITHUB_OUTPUT")
        os.environ["GITHUB_OUTPUT"] = str(output)
        try:
            code = crv.main(list(argv))
        finally:
            if previous is None:
                os.environ.pop("GITHUB_OUTPUT")
            else:
                os.environ["GITHUB_OUTPUT"] = previous
        return code, output.read_text(encoding="utf-8")

    def test_each_train_reads_its_own_manifest(self) -> None:
        root = str(tree())
        self.assertEqual(self.run_main("--train", "workspace", "--version", "8.2.0", "--root", root)[0], 0)
        self.assertEqual(self.run_main("--train", "memory", "--version", "0.18.0", "--root", root)[0], 0)
        self.assertEqual(self.run_main("--train", "memory", "--version", "8.2.0", "--root", root)[0], 1)
        self.assertEqual(self.run_main("--train", "workspace", "--version", "v8.2.0", "--root", root)[0], 1)

    def test_the_latest_decision_is_an_output(self) -> None:
        root = tree()
        tags = root / "tags.txt"
        tags.write_text("a\trefs/tags/v8.2.0\nb\trefs/tags/v8.3.0\n", encoding="utf-8")
        argv = ("--train", "workspace", "--root", str(root), "--tags-file", str(tags))
        self.assertEqual(self.run_main(*argv, "--version", "8.2.0"), (0, "latest=false\n"))
        tags.write_text("a\trefs/tags/v8.2.0\nb\trefs/tags/v8.1.0\n", encoding="utf-8")
        self.assertEqual(self.run_main(*argv, "--version", "8.2.0"), (0, "latest=true\n"))

    def test_a_refused_version_writes_no_decision(self) -> None:
        root = tree()
        tags = root / "tags.txt"
        tags.write_text("", encoding="utf-8")
        argv = ("--train", "workspace", "--root", str(root), "--tags-file", str(tags))
        self.assertEqual(self.run_main(*argv, "--version", "8.1.0"), (1, ""))


if __name__ == "__main__":
    unittest.main()
