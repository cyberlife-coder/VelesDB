"""`scripts/check-release-version.py`: a publisher pushes only the commit its version's tag names.

docker-publish took any `version` on a manual dispatch and tagged whatever ref
it ran on as that release, and a leading `v` made metadata-action drop the
semver tags and push `latest` alone. release.yml compared the tag with the
workspace version for a final release only, so a `-rc` could be cut from any
tree. Comparing strings was not enough either: right after a release,
`develop` still says that version, so it could be re-tagged as the release.
One script now owns the check, run before any push by every publisher that
takes a version: the version is well-formed, its tag exists, and the
checked-out commit IS that tag's commit. It also decides whether the version
may move `latest`.
"""

from __future__ import annotations

import importlib.util
import os
import shutil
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
HEAD = "a" * 40
OTHER = "b" * 40
TAG_OBJECT = "c" * 40


class VersionProblem(unittest.TestCase):
    def test_the_tree_version_and_its_pre_releases_pass(self) -> None:
        for version, manifest in (
            ("8.2.0", "8.2.0"),
            ("8.2.0-rc.1", "8.2.0"),
            ("8.2.0-rc.1", "8.2.0-rc.1"),
            ("0.18.0-beta.2.x-y", "0.18.0"),
            ("8.2.0-0", "8.2.0"),
            ("8.2.0-rc.0a", "8.2.0"),  # alphanumeric: a leading zero is allowed
            ("0.0.0", "0.0.0"),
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
            ("8.2.0\n", "8.2.0"),  # `$` matches before a final newline; fullmatch does not
            ("08.2.0", "08.2.0"),  # SemVer 2.0 section 2: no leading zeros
            ("8.02.0", "8.02.0"),
            ("8.2.0-rc.01", "8.2.0"),  # section 9: numeric identifiers too
        ):
            with self.subTest(version=version, manifest=manifest):
                self.assertIsNotNone(crv.version_problem(version, manifest))


class TagCommit(unittest.TestCase):
    """The version names a commit: its tag's, peeled through an annotated tag."""

    def test_a_lightweight_tag_names_its_own_object(self) -> None:
        refs = crv.read_refs(f"{HEAD}\trefs/tags/v8.2.0\n{OTHER}\trefs/tags/v8.1.0\n")
        self.assertEqual(crv.tag_commit(refs, "v8.2.0"), HEAD)

    def test_an_annotated_tag_is_peeled(self) -> None:
        refs = crv.read_refs(f"{TAG_OBJECT}\trefs/tags/v8.2.0\n{HEAD}\trefs/tags/v8.2.0^{{}}\n")
        self.assertEqual(crv.tag_commit(refs, "v8.2.0"), HEAD)

    def test_a_missing_tag_names_nothing(self) -> None:
        self.assertIsNone(crv.tag_commit(crv.read_refs(f"{HEAD}\trefs/tags/v8.1.0\n"), "v8.2.0"))
        self.assertIsNone(crv.tag_commit({}, "v8.2.0"))

    def test_each_refusal_names_its_cause(self) -> None:
        # An empty list means the ls-remote pattern read nothing, not that the
        # release is untagged: the operator is told which.
        self.assertIn("empty", crv.commit_problem({}, "v8.2.0", HEAD))
        self.assertIn("does not exist", crv.commit_problem({"v8.1.0": HEAD}, "v8.2.0", HEAD))
        self.assertIn("not the checked-out commit", crv.commit_problem({"v8.2.0": OTHER}, "v8.2.0", HEAD))
        self.assertIsNone(crv.commit_problem({"v8.2.0": HEAD}, "v8.2.0", HEAD))

    def test_the_tag_names_are_the_peeled_ones(self) -> None:
        refs = crv.read_refs(f"{TAG_OBJECT}\trefs/tags/v8.2.0\n{HEAD}\trefs/tags/v8.2.0^{{}}\n")
        self.assertEqual(crv.tag_names(refs), ["v8.2.0"])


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


class Main(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        (self.root / "crates" / "velesdb-memory").mkdir(parents=True)
        self.manifests("8.2.0", "0.18.0")
        self.tags = self.root / "tags.txt"
        self.output = self.root / "out"

    def manifests(self, workspace: str, memory: str) -> None:
        (self.root / "Cargo.toml").write_text(WORKSPACE.format(version=workspace), encoding="utf-8")
        (self.root / "crates" / "velesdb-memory" / "Cargo.toml").write_text(
            MEMORY.format(version=memory), encoding="utf-8"
        )

    def run_main(self, train: str, version: str, head: str = HEAD) -> "tuple[int, str]":
        self.output.write_text("", encoding="utf-8")
        previous = os.environ.get("GITHUB_OUTPUT")
        os.environ["GITHUB_OUTPUT"] = str(self.output)
        try:
            code = crv.main(
                ["--train", train, "--version", version, "--root", str(self.root),
                 "--tags-file", str(self.tags), "--head", head]
            )
        finally:
            if previous is None:
                os.environ.pop("GITHUB_OUTPUT")
            else:
                os.environ["GITHUB_OUTPUT"] = previous
        return code, self.output.read_text(encoding="utf-8")

    def test_the_tagged_commit_of_each_train_passes(self) -> None:
        self.tags.write_text(
            f"{HEAD}\trefs/tags/v8.2.0\n{HEAD}\trefs/tags/velesdb-memory-v0.18.0\n", encoding="utf-8"
        )
        self.assertEqual(self.run_main("workspace", "8.2.0"), (0, "latest=true\n"))
        self.assertEqual(self.run_main("memory", "0.18.0"), (0, "latest=true\n"))

    def test_the_same_version_on_another_commit_is_refused(self) -> None:
        # develop right after the 8.2.0 release: its manifest says 8.2.0 too.
        self.tags.write_text(f"{OTHER}\trefs/tags/v8.2.0\n", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.2.0"), (1, ""))

    def test_an_annotated_tag_is_followed_to_its_commit(self) -> None:
        self.tags.write_text(f"{TAG_OBJECT}\trefs/tags/v8.2.0\n{HEAD}\trefs/tags/v8.2.0^{{}}\n", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.2.0")[0], 0)
        self.assertEqual(self.run_main("workspace", "8.2.0", head=TAG_OBJECT)[0], 1)

    def test_a_version_without_its_tag_is_refused(self) -> None:
        self.tags.write_text(f"{HEAD}\trefs/tags/v8.1.0\n", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.2.0"), (1, ""))

    def test_an_empty_or_unreadable_tag_list_is_refused(self) -> None:
        self.tags.write_text("", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.2.0"), (1, ""))
        self.tags.unlink()
        self.assertEqual(self.run_main("workspace", "8.2.0"), (1, ""))

    def test_a_wrong_version_is_refused_before_the_tags_are_read(self) -> None:
        self.tags.write_text(f"{HEAD}\trefs/tags/v8.1.0\n{HEAD}\trefs/tags/vv8.2.0\n", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.1.0"), (1, ""))
        self.assertEqual(self.run_main("workspace", "v8.2.0"), (1, ""))

    def test_a_backport_on_its_own_tag_does_not_move_latest(self) -> None:
        self.manifests("8.1.1", "0.18.0")
        self.tags.write_text(f"{HEAD}\trefs/tags/v8.1.1\n{OTHER}\trefs/tags/v8.2.0\n", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.1.1"), (0, "latest=false\n"))


if __name__ == "__main__":
    unittest.main()
