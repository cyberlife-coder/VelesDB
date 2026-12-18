"""What a release publishes, and under which version.

The companion of `test_release_publish_gates`, which pins *whether* a job may
publish (past its train's gate); this suite pins *what* it publishes:

* every publisher that takes a version runs `scripts/check-release-version.py`
  before any push, and a publish is queued, never cancelled midway;
* docker-publish tags the image with the version `validate` checked, never
  with the ref, and `latest` follows that check's decision;
* a called workflow shares its caller's run: its artifact downloads name what
  they take, and no workflow tests for an event name it can never see.
"""

from __future__ import annotations

import re
import unittest

from scripts.tests.test_release_publish_gates import (
    WORKFLOW_DIR,
    ancestors,
    load,
    publishes,
    triggers,
)


# Every publisher that takes a version, and the train whose manifest it is.
VERSION_TAKERS = {
    "release.yml": "workspace",
    "release-memory.yml": "memory",
    "docker-publish.yml": "workspace",
    "release-mcpb.yml": "memory",
}
CHECK = re.compile(r"python3 scripts/check-release-version\.py --train (?P<train>\w+)\b")


def runs_check(job: dict, train: str) -> bool:
    return any(
        (m := CHECK.search(str(step.get("run", "")))) is not None and m.group("train") == train
        for step in job.get("steps") or []
    )


class EveryVersionIsCheckedBeforeAnyPush(unittest.TestCase):
    """`scripts/check-release-version.py` runs before any publish of a given version."""

    def test_every_publishing_job_needs_the_check(self) -> None:
        for workflow, train in VERSION_TAKERS.items():
            jobs = load(workflow)["jobs"]
            checkers = {name for name, job in jobs.items() if runs_check(job, train)}
            with self.subTest(workflow=workflow):
                self.assertTrue(checkers, "no job runs the release-version check")
            for name, job in jobs.items():
                if not publishes(job):
                    continue
                with self.subTest(workflow=workflow, job=name):
                    self.assertTrue(checkers & ancestors(jobs, name), "publishes before the version is checked")

    def test_no_inline_version_comparison_is_left(self) -> None:
        for workflow in VERSION_TAKERS:
            with self.subTest(workflow=workflow):
                text = (WORKFLOW_DIR / workflow).read_text(encoding="utf-8")
                self.assertNotRegex(text, r"WORKSPACE_VERSION|CRATE_VERSION")

    def test_a_publish_is_queued_never_cancelled(self) -> None:
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            document = load(path.name)
            if not any(publishes(job) for job in document["jobs"].values()):
                continue
            blocks = [document.get("concurrency")] + [job.get("concurrency") for job in document["jobs"].values()]
            for block in blocks:
                if isinstance(block, dict):
                    with self.subTest(workflow=path.name, group=block.get("group")):
                        self.assertIn(block.get("cancel-in-progress", False), (False, "false"))

    def test_the_workspace_latest_follows_the_check(self) -> None:
        validate = load("release.yml")["jobs"]["validate"]
        self.assertIn("latest", validate["outputs"])
        steps = load("release.yml")["jobs"]["github-release"]["steps"]
        (create,) = [s for s in steps if str(s.get("uses", "")).startswith("softprops/action-gh-release@")]
        self.assertEqual(create["with"].get("make_latest"), "${{ needs.validate.outputs.latest }}")
        self.assertIn("latest", load("docker-publish.yml")["jobs"]["check"]["outputs"])


class DockerTagsComeFromTheTrainVersion(unittest.TestCase):
    """docker-publish tags the image with the version `validate` checked.

    It read `github.ref`: inside the call that is the caller's tag, but a
    dispatch of the train from a branch published images tagged after the
    branch, or none at all.
    """

    @classmethod
    def setUpClass(cls) -> None:
        cls.document = load("docker-publish.yml")
        cls.code = "\n".join(
            line
            for line in (WORKFLOW_DIR / "docker-publish.yml").read_text(encoding="utf-8").splitlines()
            if not line.strip().startswith("#")
        )

    def metadata_steps(self) -> "list[dict]":
        return [
            step
            for job in self.document["jobs"].values()
            for step in job.get("steps") or []
            if str(step.get("uses", "")).startswith("docker/metadata-action@")
        ]

    def test_it_never_reads_the_ref(self) -> None:
        self.assertNotRegex(self.code, r"github\.ref|GITHUB_REF|ref_name")

    def test_the_version_is_a_required_input_of_both_triggers(self) -> None:
        on = triggers(self.document)
        for trigger in ("workflow_call", "workflow_dispatch"):
            with self.subTest(trigger=trigger):
                version = on[trigger]["inputs"]["version"]
                self.assertIs(version["required"], True)
                self.assertEqual(version["type"], "string")

    def test_every_tag_is_derived_from_the_input(self) -> None:
        steps = self.metadata_steps()
        self.assertEqual(len(steps), 2)
        for step in steps:
            with self.subTest(step=step.get("name")):
                self.assertEqual(step["with"]["flavor"].strip(), "latest=false")
                for line in step["with"]["tags"].strip().splitlines():
                    if line.startswith("type=semver,"):
                        self.assertTrue(line.endswith(",value=v${{ inputs.version }}"), line)
                    else:
                        self.assertEqual(
                            line, "type=raw,value=latest,enable=${{ needs.check.outputs.latest == 'true' }}"
                        )

    def test_the_manifest_is_inspected_under_the_input(self) -> None:
        steps = self.document["jobs"]["merge-manifest"]["steps"]
        (inspect,) = [step for step in steps if "imagetools inspect" in str(step.get("run", ""))]
        self.assertEqual(inspect.get("env"), {"VERSION": "${{ inputs.version }}"})
        self.assertIn(":${VERSION}", inspect["run"])

    def test_the_train_passes_the_validated_version(self) -> None:
        job = load("release.yml")["jobs"]["publish-docker"]
        self.assertEqual(job.get("with"), {"version": "${{ needs.validate.outputs.version }}"})


class CalledWorkflowsShareTheCallersRun(unittest.TestCase):
    """Inside a `workflow_call`, the run, its artifacts and its event are the caller's."""

    def called(self) -> "dict[str, dict]":
        documents = {path.name: load(path.name) for path in sorted(WORKFLOW_DIR.glob("*.yml"))}
        return {name: doc for name, doc in documents.items() if "workflow_call" in triggers(doc)}

    def test_the_called_workflows_are_found(self) -> None:
        self.assertLessEqual(
            {"release-mcpb.yml", "docker-publish.yml", "memory-upgrade-guard.yml"}, set(self.called())
        )

    def test_every_artifact_download_names_what_it_takes(self) -> None:
        # Without a name or pattern a download takes every artifact of the run:
        # release-mcpb's bundles directory received the caller's npm bindings,
        # daemon archives and wizard builds along with the .mcpb files.
        for name, document in self.called().items():
            for job_name, job in document["jobs"].items():
                for step in job.get("steps") or []:
                    if not str(step.get("uses", "")).startswith("actions/download-artifact@"):
                        continue
                    with self.subTest(workflow=name, job=job_name, step=step.get("name")):
                        given = step.get("with") or {}
                        self.assertTrue(given.get("name") or given.get("pattern"))

    def test_the_mcpb_release_takes_only_mcpb_bundles(self) -> None:
        steps = load("release-mcpb.yml")["jobs"]["release-and-publish"]["steps"]
        (download,) = [s for s in steps if str(s.get("uses", "")).startswith("actions/download-artifact@")]
        self.assertEqual(download["with"].get("pattern"), "mcpb-*")
        self.assertIs(download["with"].get("merge-multiple"), True)

    def test_no_workflow_tests_for_an_event_it_cannot_see(self) -> None:
        # `github.event_name` is never `workflow_call`: a called workflow sees
        # its caller's event, so a branch on that name is dead code.
        pattern = re.compile(r"event_name\s*[!=]=\s*'workflow_call'|'workflow_call'\s*[!=]=\s*github\.event_name")
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            with self.subTest(workflow=path.name):
                self.assertNotRegex(path.read_text(encoding="utf-8"), pattern)


if __name__ == "__main__":
    unittest.main()
