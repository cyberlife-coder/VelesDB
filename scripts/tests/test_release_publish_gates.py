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
the gate or of a need that is gated. The non-publishing list cannot hide a
publisher: a job on it that carries a publish command fails the suite. And no
workflow outside the two trains may publish on a tag push of its own.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

import yaml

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
)
STATUS_FUNCTION = re.compile(r"\b(?:always|cancelled|failure|success)\(\)")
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
    """What the steps execute: each `uses:`, and each `run:` without its shell comments."""
    lines = []
    for step in steps:
        lines.append(str(step.get("uses", "")))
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


def gate_problems(jobs: dict, gate: str, not_publishing: "set[str]") -> "list[str]":
    """Why a train's jobs can publish past its gate; empty when they cannot."""
    problems = (job_problem(jobs, name, gate, not_publishing) for name in jobs)
    return [f"{name}: {problem}" for name, problem in zip(jobs, problems) if problem]


def job_problem(jobs: dict, name: str, gate: str, not_publishing: "set[str]") -> "str | None":
    job = jobs[name]
    if name in not_publishing:
        return "declared non-publishing, but it publishes" if publishes(job) else None
    if gate not in ancestors(jobs, name):
        return f"does not need `{gate}`, directly or transitively"
    condition = " ".join(str(job.get("if", "")).split())
    if not STATUS_FUNCTION.search(condition):
        return None
    demanded = set(re.findall(r"needs\.([a-z0-9-]+)\.result == 'success'", condition))
    if any(need == gate or gate in ancestors(jobs, need) for need in demanded):
        return None
    return f"its status function runs it past a failed `{gate}`"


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

    def test_no_other_workflow_publishes_on_a_tag_push(self) -> None:
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            if path.name in TRAINS:
                continue
            document = load(path.name)
            push = triggers(document).get("push") or {}
            if not push.get("tags"):
                continue
            with self.subTest(workflow=path.name):
                self.assertFalse(
                    any(publishes(job) for job in document["jobs"].values()),
                    "publishes on a tag push, outside both trains' gates",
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


if __name__ == "__main__":
    unittest.main()
