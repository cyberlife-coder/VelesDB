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

import contextlib
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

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
PASSED = "version=8.2.0\ntag=v8.2.0\nis_prerelease=false\nlatest=true\n"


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


class Fixture(unittest.TestCase):
    """A tree with both manifests, a tags file and a $GITHUB_OUTPUT; no test of its own."""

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

    def run_main(self, train: str, version: str, head: "str | None" = HEAD, *extra: str) -> "tuple[int, str]":
        self.output.write_text("", encoding="utf-8")
        argv = ["--train", train, "--version", version, "--root", str(self.root), "--tags-file", str(self.tags)]
        argv += ["--head", head] if head else []
        with mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(self.output)}):
            code = crv.main(argv + list(extra))
        return code, self.output.read_text(encoding="utf-8")


class Main(Fixture):
    def test_the_tagged_commit_of_each_train_passes(self) -> None:
        self.tags.write_text(
            f"{HEAD}\trefs/tags/v8.2.0\n{HEAD}\trefs/tags/velesdb-memory-v0.18.0\n", encoding="utf-8"
        )
        self.assertEqual(self.run_main("workspace", "8.2.0"), (0, PASSED))
        self.assertEqual(
            self.run_main("memory", "0.18.0"),
            (0, "version=0.18.0\ntag=velesdb-memory-v0.18.0\nis_prerelease=false\nlatest=true\n"),
        )

    def test_a_pre_release_passes_unless_final_is_demanded(self) -> None:
        self.tags.write_text(f"{HEAD}\trefs/tags/velesdb-memory-v0.18.0-rc.1\n", encoding="utf-8")
        self.assertEqual(
            self.run_main("memory", "0.18.0-rc.1"),
            (0, "version=0.18.0-rc.1\ntag=velesdb-memory-v0.18.0-rc.1\nis_prerelease=true\nlatest=false\n"),
        )
        # release-mcpb's own dispatch: the MCP registry takes final versions only.
        self.assertEqual(self.run_main("memory", "0.18.0-rc.1", HEAD, "--final"), (1, ""))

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
        self.assertEqual(
            self.run_main("workspace", "8.1.1"), (0, "version=8.1.1\ntag=v8.1.1\nis_prerelease=false\nlatest=false\n")
        )


class AManifestItCannotReadIsRefusedByItsPath(Fixture):
    """The train's manifest is read through `scripts/doc_sources.py`, as every
    version tool reads it: a manifest that is missing, a directory, not UTF-8,
    not TOML or without its version is one refusal naming its path, exit 1,
    never a traceback."""

    CASES = {
        "missing": (None, "it is missing"),
        "a directory": ("dir", "it is a directory"),
        "not UTF-8": (b'[workspace.package]\nversion = "8.2.0"\n\xff\n', "is not UTF-8"),
        "not TOML": (b'[workspace.package\nversion = "8.2.0"\n', "is not TOML"),
        "without its section": (b'[package]\nversion = "8.2.0"\n', "has no [workspace.package] section"),
        "without a version": (b'[workspace.package]\nedition = "2021"\n', "declares no version"),
    }

    def test_each_form_is_one_named_refusal(self) -> None:
        self.tags.write_text(f"{HEAD}\trefs/tags/v8.2.0\n", encoding="utf-8")
        manifest = self.root / "Cargo.toml"
        for case, (content, reason) in self.CASES.items():
            with self.subTest(case=case):
                if manifest.is_dir():
                    manifest.rmdir()
                manifest.unlink(missing_ok=True)
                if content == "dir":
                    manifest.mkdir()
                elif content is not None:
                    manifest.write_bytes(content)
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    self.assertEqual(self.run_main("workspace", "8.2.0"), (1, ""))
                self.assertIn(f"::error::cannot read {manifest}: {reason}", out.getvalue())

    def test_the_memory_manifest_is_read_the_same_way(self) -> None:
        manifest = self.root / "crates" / "velesdb-memory" / "Cargo.toml"
        manifest.unlink()
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(self.run_main("memory", "0.18.0"), (1, ""))
        self.assertIn(f"::error::cannot read {manifest}: it is missing", out.getvalue())


def git(root: Path, *args: str) -> str:
    """git in `root`, isolated from any user or system configuration."""
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    command = ["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args]
    return subprocess.run(command, capture_output=True, text=True, check=True, env=env).stdout.strip()


class TheCheckedOutCommitIsReadFromGit(Fixture):
    """Without `--head` -- the only way the workflows run it -- HEAD is `git rev-parse HEAD`."""

    def setUp(self) -> None:
        super().setUp()
        git(self.root, "init", "-q")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "release")
        self.commit = git(self.root, "rev-parse", "HEAD")

    def test_the_tagged_commit_passes(self) -> None:
        self.tags.write_text(f"{self.commit}\trefs/tags/v8.2.0\n", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.2.0", None), (0, PASSED))

    def test_a_later_commit_with_the_same_manifest_is_refused(self) -> None:
        self.tags.write_text(f"{self.commit}\trefs/tags/v8.2.0\n", encoding="utf-8")
        git(self.root, "commit", "-q", "--allow-empty", "-m", "develop after the release")
        self.assertEqual(self.run_main("workspace", "8.2.0", None), (1, ""))

    def test_a_tree_that_is_no_repository_is_refused(self) -> None:
        shutil.rmtree(self.root / ".git")
        self.tags.write_text(f"{self.commit}\trefs/tags/v8.2.0\n", encoding="utf-8")
        self.assertEqual(self.run_main("workspace", "8.2.0", None), (1, ""))


# Recorded answers of `GET /repos/cyberlife-coder/VelesDB/actions/workflows/<train>/runs?head_sha=...`
# (fields trimmed): the 8.2.0 train never concluded success; 0.17.1's did on its third run.
V820 = "0ba299152f5e67d699ed56431812efa5f06e6363"
M0171 = "880475a1150ede17b6b7f5e88025fc789f9ef8c5"
RUNS_820 = {
    "total_count": 3,
    "workflow_runs": [
        {"id": run, "name": "Release", "path": ".github/workflows/release.yml", "event": "workflow_dispatch",
         "head_branch": "v8.2.0", "head_sha": V820, "status": "completed", "conclusion": "failure"}
        for run in (42993972567, 42704896643, 42704732850)
    ],
}
RUNS_0171 = {
    "total_count": 3,
    "workflow_runs": [
        {"id": run, "name": "Release velesdb-memory", "path": ".github/workflows/release-memory.yml",
         "event": "workflow_dispatch", "head_branch": "velesdb-memory-v0.17.1", "head_sha": M0171,
         "status": "completed", "conclusion": conclusion}
        for run, conclusion in ((42239625521, "success"), (42202042841, "failure"), (42191941018, "failure"))
    ],
}


T820 = "v8.2.0"
T0171 = "velesdb-memory-v0.17.1"
MEMORY_RUN = RUNS_0171["workflow_runs"][0]


def one_run(**fields: object) -> dict:
    return {"total_count": 1, "workflow_runs": [{**MEMORY_RUN, **fields}]}


class ASidePublisherDispatchFollowsItsTrain(unittest.TestCase):
    """docker-publish and release-mcpb, dispatched alone, publish only what their train published."""

    def test_a_successful_train_run_of_the_tag_passes(self) -> None:
        self.assertIsNone(crv.train_run_problem(RUNS_0171, "release-memory.yml", M0171, T0171))

    def test_a_train_that_never_succeeded_on_the_tag_is_refused(self) -> None:
        problem = crv.train_run_problem(RUNS_820, "release.yml", V820, T820)
        self.assertIn("concluded success", problem)
        # The remedy that exists: a re-run while GitHub keeps it, else a dispatch of the train.
        self.assertIn("re-run", problem)
        self.assertIn("dispatch release.yml from v8.2.0", problem)

    def test_a_success_of_another_version_on_the_same_commit_is_refused(self) -> None:
        # rc.1 and the final release tagged on one commit: the rc's train
        # succeeded, the final's failed. The final is not published by the rc's run.
        answer = {"workflow_runs": [
            {**MEMORY_RUN, "head_branch": "velesdb-memory-v0.17.1-rc.1", "conclusion": "success"},
            {**MEMORY_RUN, "head_branch": T0171, "conclusion": "failure"},
        ]}
        self.assertIsNotNone(crv.train_run_problem(answer, "release-memory.yml", M0171, T0171))
        self.assertIsNone(crv.train_run_problem(answer, "release-memory.yml", M0171, "velesdb-memory-v0.17.1-rc.1"))

    def test_each_field_of_the_run_must_be_the_train_s(self) -> None:
        for fields in (
            {"head_sha": V820},
            {"head_branch": "develop"},
            {"path": ".github/workflows/release-mcpb.yml"},
            {"path": "release-memory.yml"},
            {"status": "in_progress", "conclusion": None},
            {"conclusion": "skipped"},
        ):
            with self.subTest(fields=fields):
                self.assertIsNotNone(crv.train_run_problem(one_run(**fields), "release-memory.yml", M0171, T0171))
        self.assertIsNone(crv.train_run_problem(one_run(), "release-memory.yml", M0171, T0171))

    def test_an_empty_or_unreadable_answer_is_refused(self) -> None:
        for answer in ({"total_count": 0, "workflow_runs": []}, {}, {"message": "Not Found"}, [], None, "x",
                       {"workflow_runs": ["x"]}):
            with self.subTest(answer=answer):
                self.assertIsNotNone(crv.train_run_problem(answer, "release.yml", V820, T820))

    def test_the_train_s_own_call_reads_no_run(self) -> None:
        # Called by its train, the github context is the train's: its gate already holds.
        ref = "cyberlife-coder/VelesDB/.github/workflows/release.yml@refs/tags/v8.2.0"
        with mock.patch.object(crv, "_train_runs", side_effect=AssertionError("read")):
            self.assertIsNone(crv.dispatch_problem("workspace", T820, V820, {"GITHUB_WORKFLOW_REF": ref}))

    def test_an_unknown_caller_or_a_failed_read_is_refused(self) -> None:
        self.assertIsNotNone(crv.dispatch_problem("workspace", T820, V820, {}))
        env = {"GITHUB_WORKFLOW_REF": "o/r/.github/workflows/docker-publish.yml@refs/tags/v8.2.0", "GITHUB_REPOSITORY": "o/r"}
        failure = subprocess.CalledProcessError(1, ["gh"])
        with mock.patch.object(crv, "_train_runs", side_effect=failure):
            self.assertIsNotNone(crv.dispatch_problem("workspace", T820, V820, env))
        with mock.patch.object(crv, "_train_runs", side_effect=ValueError("not JSON")):
            self.assertIsNotNone(crv.dispatch_problem("workspace", T820, V820, env))


FAKE_GH = """#!/bin/sh
printf '%s\\n' "$@" > "$FAKE_GH_ARGV"
cat "$FAKE_GH_ANSWER"
"""


class TheTrainRunsAreReadFromTheTrainEndpoint(unittest.TestCase):
    """`gh` itself is replaced, not `_train_runs`: the request the script makes is pinned."""

    def setUp(self) -> None:
        self.bin = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.bin)
        gh = self.bin / "gh"
        gh.write_text(FAKE_GH, encoding="utf-8")
        gh.chmod(0o755)
        self.argv = self.bin / "argv"
        self.answer = self.bin / "answer.json"
        env = {"PATH": f"{self.bin}{os.pathsep}{os.environ.get('PATH', '')}",
               "FAKE_GH_ARGV": str(self.argv), "FAKE_GH_ANSWER": str(self.answer)}
        patcher = mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)

    def dispatch(self, train: str, tag: str, sha: str, answer: object) -> "str | None":
        self.answer.write_text(json.dumps(answer), encoding="utf-8")
        environ = {"GITHUB_WORKFLOW_REF": f"o/r/.github/workflows/release-mcpb.yml@refs/tags/{tag}", "GITHUB_REPOSITORY": "o/r"}
        return crv.dispatch_problem(train, tag, sha, environ)

    def test_the_request_is_the_train_s_runs_on_the_commit(self) -> None:
        self.assertIsNone(self.dispatch("memory", T0171, M0171, RUNS_0171))
        self.assertEqual(
            self.argv.read_text(encoding="utf-8").splitlines(),
            ["api", f"repos/o/r/actions/workflows/release-memory.yml/runs?head_sha={M0171}&per_page=100"],
        )

    def test_the_recorded_failure_is_refused_through_gh(self) -> None:
        self.assertIsNotNone(self.dispatch("workspace", T820, V820, RUNS_820))
        self.assertIn("actions/workflows/release.yml/runs", self.argv.read_text(encoding="utf-8"))

    def test_an_answer_that_is_not_json_is_refused(self) -> None:
        self.answer.write_text("<html>", encoding="utf-8")
        environ = {"GITHUB_WORKFLOW_REF": "o/r/.github/workflows/docker-publish.yml@x", "GITHUB_REPOSITORY": "o/r"}
        self.assertIsNotNone(crv.dispatch_problem("workspace", T820, V820, environ))


class MainReadsTheTrainRunOnDemand(Fixture):
    def test_main_refuses_a_dispatch_the_train_never_published(self) -> None:
        self.tags.write_text(f"{V820}\trefs/tags/v8.2.0\n", encoding="utf-8")
        env = {"GITHUB_WORKFLOW_REF": "o/r/.github/workflows/docker-publish.yml@refs/tags/v8.2.0", "GITHUB_REPOSITORY": "o/r"}
        with mock.patch.dict(os.environ, env), mock.patch.object(crv, "_train_runs", return_value=RUNS_820):
            self.assertEqual(self.run_main("workspace", "8.2.0", V820, "--train-run"), (1, ""))
            self.assertEqual(self.run_main("workspace", "8.2.0", V820)[0], 0)
        succeeded = {"workflow_runs": [{**RUNS_820["workflow_runs"][0], "conclusion": "success"}]}
        with mock.patch.dict(os.environ, env), mock.patch.object(crv, "_train_runs", return_value=succeeded) as runs:
            self.assertEqual(self.run_main("workspace", "8.2.0", V820, "--train-run"), (0, PASSED))
        runs.assert_called_once_with("o/r", "release.yml", V820)


if __name__ == "__main__":
    unittest.main()
