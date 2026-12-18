"""Every job that publishes waits for its train's one pre-publish gate.

`release-memory.yml`'s `publish-npm` needed only `[validate, build-node]`, so
when the Upgrade Guard failed -- a store written by the previous release did
not survive the new code -- the crate was held back and npm shipped anyway.
`release-mcpb.yml` started on the same tag push, in parallel with the guard,
and published to the MCP registry whatever it said. On the workspace train,
`github-release` read every need through `always()` except `validate-all`, and
`docker-publish.yml` pushed images on the tag in parallel with it.

The rule, one owner per train:

* `release-memory.yml`: `upgrade-guard`;
* `release.yml`: `validate-all`.

Every job of a train, apart from the declared non-publishing ones, needs the
gate directly or through a job that does; a job whose `if:` uses a status
function (which runs it past a failed need) must itself demand `success` of
the gate or of a need that is gated, as a top-level `&&` term -- and so must
every job a publisher needs on its way to the gate, publishing or not. The
conditions are read by `workflow_conditions`, the reader the schedule-gate
suite shares. The non-publishing list cannot hide a publisher: a job on it
that carries a publish command fails the suite. And no workflow outside the
two trains may publish on anything that follows a release: a tag push, a
`release` event, or a `workflow_run` of a workflow that publishes or tags.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

import yaml

from scripts.tests.workflow_conditions import (
    ConditionError,
    conjuncts,
    demanded_successes,
    uses_status_function,
)

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
WORKFLOW_DIR = REPO_ROOT / ".github" / "workflows"

TRAINS = {
    "release-memory.yml": (
        "upgrade-guard",
        {"validate", "upgrade-guard", "build-node", "build-daemon-archive", "build-wizard", "build-wizard-source"},
    ),
    "release.yml": (
        "validate-all",
        # back-merge opens a pull request; summary writes a table.
        {"validate", "validate-all", "build", "package-skills", "back-merge", "summary"},
    ),
}

# Commands and actions that publish something outside this repository's CI.
PUBLISH_MARKERS = re.compile(
    r"\bcargo publish\b(?![^\n]*--dry-run)"
    r"|\bnpm publish\b"
    r"|\btwine upload\b"
    r"|pypa/gh-action-pypi-publish"
    r"|\bgh release (?:create|upload|edit)\b"
    r"|softprops/action-gh-release"
    r"|mcp-publisher publish"
    r"|imagetools create"
    r"|docker/build-push-action"
    r"|\bdocker (?:image )?push\b"
    r"|\bmaturin (?:upload|publish)\b"
    # maturin-action runs the maturin command named in its `command:` input.
    r"|maturin-action@\S* (?:upload|publish)\b"
)
LOCAL_CALL = re.compile(r"^\./\.github/workflows/(?P<name>[^/]+\.ya?ml)$")


def load(name: str) -> dict:
    return yaml.safe_load((WORKFLOW_DIR / name).read_text(encoding="utf-8"))


def triggers(document: dict) -> dict:
    # PyYAML reads the bare key `on` as the boolean True.
    found = document.get("on", document.get(True)) or {}
    return found if isinstance(found, dict) else {name: None for name in found}


def as_list(value: object) -> "list[str]":
    if value is None:
        return []
    return [value] if isinstance(value, str) else list(value)


def publishes(job: dict) -> bool:
    """Whether the job, or a local workflow it calls, carries a publish marker."""
    called = LOCAL_CALL.match(str(job.get("uses", "")))
    if called:
        return any(publishes(inner) for inner in load(called.group("name"))["jobs"].values())
    return bool(PUBLISH_MARKERS.search(step_text(job.get("steps") or [])))


def step_text(steps: "list[dict]") -> str:
    """What the steps execute: each `uses:` with its `command:` input, and each
    `run:` without its shell comments."""
    lines = []
    for step in steps:
        lines.append(f"{step.get('uses', '')} {(step.get('with') or {}).get('command', '')}")
        lines.extend(
            line for line in str(step.get("run", "")).splitlines() if not line.strip().startswith("#")
        )
    return "\n".join(lines)


def ancestors(jobs: dict, name: str) -> "set[str]":
    """Every job `name` needs, directly or transitively."""
    seen: "set[str]" = set()
    stack = as_list(jobs[name].get("needs"))
    while stack:
        need = stack.pop()
        if need not in seen:
            seen.add(need)
            stack.extend(as_list(jobs[need].get("needs")))
    return seen


def gated(jobs: dict, name: str, gate: str) -> bool:
    """Whether `name` can run only once `gate` has succeeded.

    Without a status function the runner adds `success()`, so one gated need
    is enough. With one, a failed need no longer skips the job: only the
    needs its condition demands `success` of, as a top-level `&&` term, carry
    the gate. Anything the condition reader cannot vouch for is not gated.
    """
    if name == gate:
        return True
    job = jobs[name]
    needs = as_list(job.get("needs"))
    condition = str(job.get("if", ""))
    try:
        if uses_status_function(condition):
            needs = [need for need in needs if need in demanded_successes(conjuncts(condition))]
    except ConditionError:
        return False
    return any(gated(jobs, need, gate) for need in needs)


def release_workflow_names() -> "set[str]":
    """The `name:` of every workflow that publishes, and of the one that tags."""
    names = {load("tag-release.yml")["name"]}
    for path in sorted(WORKFLOW_DIR.glob("*.yml")):
        document = load(path.name)
        if any(publishes(job) for job in document["jobs"].values()):
            names.add(document["name"])
    return names


def release_trigger(on: dict, releases: "set[str]") -> "str | None":
    """The trigger that starts a workflow after a release, if it has one."""
    if "release" in on:
        return "release"
    if "push" in on and pushes_tags(on["push"] or {}):
        return "push.tags"
    watched = set(as_list((on.get("workflow_run") or {}).get("workflows")))
    return "workflow_run" if watched & releases else None


def pushes_tags(push: dict) -> bool:
    # A push filtered on branches only never runs for a tag; with no ref
    # filter at all (paths are not read for a tag) it runs for every tag.
    if push.get("tags") or push.get("tags-ignore"):
        return True
    return not (push.get("branches") or push.get("branches-ignore"))


def gate_problems(jobs: dict, gate: str, not_publishing: "set[str]") -> "list[str]":
    """Why a train's jobs can publish past its gate; empty when they cannot."""
    problems = (job_problem(jobs, name, gate, not_publishing) for name in jobs)
    return [f"{name}: {problem}" for name, problem in zip(jobs, problems) if problem]


def job_problem(jobs: dict, name: str, gate: str, not_publishing: "set[str]") -> "str | None":
    job = jobs[name]
    if name in not_publishing:
        return "declared non-publishing, but it publishes" if publishes(job) else None
    if gated(jobs, name, gate):
        return None
    if gate not in ancestors(jobs, name):
        return f"does not need `{gate}`, directly or transitively"
    return f"a status function runs it, or a job it needs, past a failed `{gate}`"


class TrainsPublishOnlyPastTheirGate(unittest.TestCase):
    def test_every_publishing_job_waits_for_the_gate(self) -> None:
        for workflow, (gate, not_publishing) in TRAINS.items():
            with self.subTest(workflow=workflow):
                jobs = load(workflow)["jobs"]
                self.assertIn(gate, jobs)
                self.assertEqual(not_publishing - set(jobs), set(), "a declared job no longer exists")
                self.assertEqual(gate_problems(jobs, gate, not_publishing), [])

    def test_the_trains_do_publish(self) -> None:
        # The phenomenon first: a marker list that matched nothing would make
        # every check above vacuous.
        expected = {
            "release-memory.yml": {"publish-crate", "publish-npm", "publish-mcpb", "publish-release-notes"},
            "release.yml": {"publish-crates", "publish-npm", "publish-docker", "github-release"},
        }
        for workflow, names in expected.items():
            jobs = load(workflow)["jobs"]
            for name in names:
                with self.subTest(workflow=workflow, job=name):
                    self.assertTrue(publishes(jobs[name]))

    def test_no_other_workflow_publishes_after_a_release(self) -> None:
        releases = release_workflow_names()
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            if path.name in TRAINS:
                continue
            document = load(path.name)
            trigger = release_trigger(triggers(document), releases)
            if trigger is None:
                continue
            with self.subTest(workflow=path.name, trigger=trigger):
                self.assertFalse(
                    any(publishes(job) for job in document["jobs"].values()),
                    f"publishes on `{trigger}`, outside both trains' gates",
                )

    def test_the_side_publishers_are_called_by_a_train_only(self) -> None:
        for workflow, caller, job in (
            ("release-mcpb.yml", "release-memory.yml", "publish-mcpb"),
            ("docker-publish.yml", "release.yml", "publish-docker"),
        ):
            with self.subTest(workflow=workflow):
                self.assertEqual(set(triggers(load(workflow))), {"workflow_call", "workflow_dispatch"})
                self.assertEqual(load(caller)["jobs"][job]["uses"], f"./.github/workflows/{workflow}")


class GateProblemsRefusesEachShape(unittest.TestCase):
    """The checker, against the mutants it exists for."""

    GATE = "guard"
    JOBS = {
        "validate": {"steps": []},
        "guard": {"needs": "validate", "steps": []},
        "build": {"needs": "validate", "steps": []},
        "publish": {"needs": ["build", "guard"], "steps": [{"run": "npm publish"}]},
        "verify": {
            "needs": ["publish"],
            "if": "always() && needs.publish.result == 'success'",
            "steps": [],
        },
    }
    NOT_PUBLISHING = {"validate", "guard", "build"}

    def problems(self, **changes: dict) -> "list[str]":
        jobs = {name: dict(job) for name, job in self.JOBS.items()}
        for name, change in changes.items():
            jobs[name].update(change)
        return gate_problems(jobs, self.GATE, self.NOT_PUBLISHING)

    def test_a_well_gated_train_passes(self) -> None:
        self.assertEqual(self.problems(), [])

    def test_a_publisher_without_the_gate_is_refused(self) -> None:
        # The publish-npm shape: needs only the build.
        self.assertTrue(self.problems(publish={"needs": ["build"]}))

    def test_a_status_function_past_the_gate_is_refused(self) -> None:
        # The github-release shape: always(), the gate needed but never read.
        self.assertTrue(self.problems(publish={"if": "always() && needs.build.result == 'success'"}))

    def test_a_status_function_that_reads_the_gate_passes(self) -> None:
        self.assertEqual(
            self.problems(publish={"if": "always() && needs.guard.result == 'success'"}), []
        )

    def test_a_publisher_hidden_in_the_non_publishing_list_is_refused(self) -> None:
        self.assertTrue(self.problems(build={"steps": [{"run": "cargo publish -p x"}]}))

    def test_a_publish_named_in_a_shell_comment_is_not_a_publish(self) -> None:
        self.assertEqual(self.problems(build={"steps": [{"run": "# then npm publish\necho ok"}]}), [])

    def test_a_dry_run_is_not_a_publish(self) -> None:
        self.assertEqual(self.problems(build={"steps": [{"run": "cargo publish --dry-run -p x"}]}), [])

    def test_a_success_demand_inside_an_or_is_refused(self) -> None:
        # m5: the demand is there, but an `||` beside it accepts a failure too.
        demand = "(needs.guard.result == 'success' || needs.guard.result == 'failure')"
        self.assertTrue(self.problems(publish={"if": f"always() && {demand}"}))

    def test_a_top_level_or_after_the_demand_is_refused(self) -> None:
        # m6: `a && b || c` binds as `(a && b) || c`; `c` alone runs it.
        self.assertTrue(
            self.problems(publish={"if": "always() && needs.guard.result == 'success' || inputs.force"})
        )

    def test_a_status_function_on_a_job_the_publisher_needs_is_refused(self) -> None:
        # m17b: the build needs the gate but runs past it, and the publisher
        # needs only the build.
        self.assertTrue(
            self.problems(
                build={"needs": ["validate", "guard"], "if": "always() && needs.validate.result == 'success'"},
                publish={"needs": ["build"]},
            )
        )

    def test_a_build_that_demands_the_gate_carries_it_to_the_publisher(self) -> None:
        self.assertEqual(
            self.problems(
                build={"needs": ["validate", "guard"], "if": "always() && needs.guard.result == 'success'"},
                publish={"needs": ["build"]},
            ),
            [],
        )

    def test_a_parenthesis_inside_a_string_neither_hides_nor_breaks_the_demand(self) -> None:
        demand = "needs.guard.result == 'success'"
        self.assertEqual(
            self.problems(publish={"if": f"always() && {demand} && !contains(github.ref, ')')"}), []
        )
        self.assertTrue(
            self.problems(publish={"if": f"always() && (github.ref == '(') || ({demand} == ')')"})
        )

    def test_a_status_function_named_in_a_string_is_not_one(self) -> None:
        # Without a status function a failed need skips the job: the gate is
        # read through `needs` alone.
        self.assertEqual(self.problems(publish={"if": "!contains(github.ref, 'always()')"}), [])

    def test_maturin_and_docker_pushes_are_publishes(self) -> None:
        for step in (
            {"run": "docker push ghcr.io/x/y:1"},
            {"run": "maturin upload dist/*"},
            {"run": "maturin publish"},
            {"uses": "PyO3/maturin-action@v1", "with": {"command": "upload", "args": "dist/*"}},
            {"uses": "PyO3/maturin-action@v1", "with": {"command": "publish"}},
        ):
            with self.subTest(step=step):
                self.assertTrue(self.problems(build={"steps": [step]}))
        built = {"uses": "PyO3/maturin-action@v1", "with": {"command": "sdist"}}
        self.assertEqual(self.problems(build={"steps": [built]}), [])


class EveryTriggerThatFollowsARelease(unittest.TestCase):
    """`release_trigger`, against each way a workflow can start after a release."""

    RELEASES = {"Release"}

    def trigger(self, on: dict) -> "str | None":
        return release_trigger(on, self.RELEASES)

    def test_each_trigger_is_found(self) -> None:
        for on in (
            {"push": {"tags": ["v*"]}},
            {"push": {"tags-ignore": ["nightly"]}},
            {"push": None},
            {"push": {"paths": ["src/**"]}},
            {"release": {"types": ["published"]}},
            {"release": None},
            {"workflow_run": {"workflows": ["Release"], "types": ["completed"]}},
        ):
            with self.subTest(on=on):
                self.assertIsNotNone(self.trigger(on))

    def test_branch_pushes_and_other_workflows_are_not_releases(self) -> None:
        for on in (
            {"push": {"branches": ["develop"]}},
            {"push": {"branches-ignore": ["main"]}},
            {"workflow_run": {"workflows": ["CI"]}},
            {"pull_request": None, "schedule": [{"cron": "0 0 * * *"}]},
        ):
            with self.subTest(on=on):
                self.assertIsNone(self.trigger(on))

    def test_the_release_workflows_are_found_by_name(self) -> None:
        names = release_workflow_names()
        for workflow in (*TRAINS, "tag-release.yml", "release-mcpb.yml", "docker-publish.yml"):
            with self.subTest(workflow=workflow):
                self.assertIn(load(workflow)["name"], names)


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
                            line, "type=raw,value=latest,enable=${{ !contains(inputs.version, '-') }}"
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
