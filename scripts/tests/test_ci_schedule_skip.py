"""A scheduled run never re-tests a commit its workflow already passed.

`perf-gate-e2e.yml` and `tsan-concurrency.yml` ran night after night on an
unchanged `develop`, green every time: identical verdicts bought at full
price. The rule, owned by `scripts/ci_schedule_skip.py` and wired once
per workflow through `.github/workflows/schedule-gate.yml`: on a `schedule`
event only, every job is skipped when the commit under test is the head commit
of the workflow's last completed scheduled run on the same branch AND that run
succeeded. A failed or cancelled last run never causes a skip, and anything
the gate cannot read runs.

The decision is pinned here against fake API answers; the wiring of every
scheduled workflow is pinned against the real files below it.
"""

from __future__ import annotations

import http.client
import importlib.util
import os
import sys
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

from scripts.tests.workflow_conditions import ConditionError, conjuncts, load_yaml, triggers, uses_status_function

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
SCRIPT_PATH = REPO_ROOT / "scripts" / "ci_schedule_skip.py"
WORKFLOW_DIR = REPO_ROOT / ".github" / "workflows"
GATE_WORKFLOW = "./.github/workflows/schedule-gate.yml"
GATE_JOB = "schedule-gate"


def load_script():
    spec = importlib.util.spec_from_file_location("ci_schedule_skip", SCRIPT_PATH)
    module = importlib.util.module_from_spec(spec)
    # Registered first: `dataclass` resolves its annotations through it.
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


GATE = load_script()

REPO = "owner/repo"
RUN_ID = "1000"
WORKFLOW_ID = 42
SHA = "a" * 40
OTHER_SHA = "b" * 40
RUN_PATH = f"/repos/{REPO}/actions/runs/{RUN_ID}"
LIST_PREFIX = f"/repos/{REPO}/actions/workflows/{WORKFLOW_ID}/runs?"


def schedule_env(**overrides: str) -> "dict[str, str]":
    env = {
        "GITHUB_EVENT_NAME": "schedule",
        "GITHUB_REPOSITORY": REPO,
        "GITHUB_RUN_ID": RUN_ID,
        "GITHUB_RUN_ATTEMPT": "1",
        "GITHUB_SHA": SHA,
        "GITHUB_REF_NAME": "develop",
    }
    env.update(overrides)
    return env


def past_run(run_id: int, sha: str, conclusion: str) -> "dict[str, object]":
    return {
        "id": run_id,
        "head_sha": sha,
        "status": "completed",
        "conclusion": conclusion,
        "html_url": f"https://github.com/{REPO}/actions/runs/{run_id}",
    }


class FakeApi:
    """Answers the two GETs the gate makes, and records them."""

    def __init__(self, runs: "list[dict[str, object]]") -> None:
        self.runs = runs
        self.paths: "list[str]" = []

    def __call__(self, path: str) -> object:
        self.paths.append(path)
        if path == RUN_PATH:
            return {"id": int(RUN_ID), "workflow_id": WORKFLOW_ID}
        if path.startswith(LIST_PREFIX):
            return {"total_count": len(self.runs), "workflow_runs": self.runs}
        raise AssertionError(f"unexpected API path {path}")


def failing_api(error: BaseException):
    def get_json(path: str) -> object:
        raise error

    return get_json


class NonScheduleEventsAlwaysRun(unittest.TestCase):
    def test_every_other_event_runs_without_asking_the_api(self) -> None:
        # No `workflow_call`: inside a called workflow the event is the
        # caller's, so the gate never sees one (it lives in the top-level
        # scheduled workflow only).
        for event in ("push", "pull_request", "workflow_dispatch", ""):
            with self.subTest(event=event):
                api = FakeApi([past_run(999, SHA, "success")])
                decision = GATE.decide(schedule_env(GITHUB_EVENT_NAME=event), api)
                self.assertFalse(decision.skip)
                self.assertEqual(api.paths, [])

    def test_a_rerun_of_a_scheduled_run_runs(self) -> None:
        # A re-run keeps the `schedule` event. Without this, re-running last
        # night's red would find the green run before it on the same commit
        # and turn the red green without testing anything.
        api = FakeApi([past_run(999, SHA, "success")])
        decision = GATE.decide(schedule_env(GITHUB_RUN_ATTEMPT="2"), api)
        self.assertFalse(decision.skip)
        self.assertEqual(api.paths, [])


class ScheduledRunDecision(unittest.TestCase):
    def decide(self, runs: "list[dict[str, object]]"):
        api = FakeApi(runs)
        return GATE.decide(schedule_env(), api), api

    def test_no_previous_run_runs(self) -> None:
        decision, _ = self.decide([])
        self.assertFalse(decision.skip)

    def test_last_success_on_the_same_commit_skips_and_says_why(self) -> None:
        decision, _ = self.decide([past_run(999, SHA, "success")])
        self.assertTrue(decision.skip)
        self.assertIn(SHA, decision.reason)
        self.assertIn(f"https://github.com/{REPO}/actions/runs/999", decision.reason)

    def test_last_success_on_another_commit_runs(self) -> None:
        decision, _ = self.decide([past_run(999, OTHER_SHA, "success")])
        self.assertFalse(decision.skip)

    def test_a_failed_last_run_runs_even_after_an_older_success_on_the_commit(self) -> None:
        decision, _ = self.decide(
            [past_run(999, SHA, "failure"), past_run(998, SHA, "success")]
        )
        self.assertFalse(decision.skip)
        self.assertIn("failure", decision.reason)

    def test_a_cancelled_last_run_runs(self) -> None:
        for conclusion in ("cancelled", "timed_out", "startup_failure", None):
            with self.subTest(conclusion=conclusion):
                decision, _ = self.decide(
                    [past_run(999, SHA, conclusion), past_run(998, SHA, "success")]
                )
                self.assertFalse(decision.skip)

    def test_the_deciding_run_itself_is_not_its_own_predecessor(self) -> None:
        decision, _ = self.decide(
            [past_run(int(RUN_ID), SHA, "success"), past_run(999, OTHER_SHA, "success")]
        )
        self.assertFalse(decision.skip)

    def test_the_listing_asks_for_completed_scheduled_runs_of_this_workflow_and_branch(self) -> None:
        _, api = self.decide([])
        self.assertEqual(api.paths[0], RUN_PATH)
        listing = api.paths[1]
        self.assertTrue(listing.startswith(LIST_PREFIX), listing)
        for parameter in ("event=schedule", "status=completed", "branch=develop"):
            with self.subTest(parameter=parameter):
                self.assertIn(parameter, listing.split("?", 1)[1].split("&"))


class FailOpen(unittest.TestCase):
    def test_an_api_error_runs(self) -> None:
        errors = (
            urllib.error.HTTPError("u", 403, "rate limited", {}, None),
            urllib.error.URLError("unreachable"),
            TimeoutError("slow"),
            ValueError("not json"),
            http.client.IncompleteRead(b"{\"workflow_"),
            http.client.BadStatusLine("garbage"),
            http.client.RemoteDisconnected("closed"),
        )
        for error in errors:
            with self.subTest(error=type(error).__name__):
                decision = GATE.decide(schedule_env(), failing_api(error))
                self.assertFalse(decision.skip)

    def test_a_bug_in_the_gate_is_not_read_as_an_unreadable_api(self) -> None:
        # The catch boundary is explicit, not `except Exception`: an error
        # outside the reading failures fails the gate job loudly (and the
        # callers' `!cancelled()` still runs their jobs).
        with self.assertRaises(RuntimeError):
            GATE.decide(schedule_env(), failing_api(RuntimeError("bug")))

    def test_a_malformed_answer_runs(self) -> None:
        for answer in ({}, {"workflow_runs": None}, [], {"workflow_runs": [{"id": 1}]}):
            with self.subTest(answer=answer):
                def get_json(path: str, answer=answer) -> object:
                    if path == RUN_PATH:
                        return {"workflow_id": WORKFLOW_ID}
                    return answer

                self.assertFalse(GATE.decide(schedule_env(), get_json).skip)

    def test_a_missing_variable_runs(self) -> None:
        for name in ("GITHUB_REPOSITORY", "GITHUB_RUN_ID", "GITHUB_SHA", "GITHUB_REF_NAME"):
            with self.subTest(name=name):
                env = schedule_env()
                del env[name]
                api = FakeApi([past_run(999, SHA, "success")])
                self.assertFalse(GATE.decide(env, api).skip)


class MainWritesTheVerdict(unittest.TestCase):
    def run_main(self, decision) -> "tuple[int, str, str]":
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "output"
            summary = Path(tmp) / "summary"
            env = {"GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary)}
            with mock.patch.dict(os.environ, env, clear=True), mock.patch.object(
                GATE, "decide", return_value=decision
            ), mock.patch("builtins.print"):
                code = GATE.main()
            return code, output.read_text(encoding="utf-8"), summary.read_text(encoding="utf-8")

    def test_a_skip_is_an_output_and_a_summary_that_says_why(self) -> None:
        code, output, summary = self.run_main(GATE.Decision(True, "commit `x` already passed: URL"))
        self.assertEqual(code, 0)
        self.assertEqual(output, "skip=true\n")
        self.assertIn("commit `x` already passed: URL", summary)
        self.assertIn("workflow_dispatch", summary)

    def test_a_run_is_an_output_too(self) -> None:
        code, output, summary = self.run_main(GATE.Decision(False, "no previous run"))
        self.assertEqual(code, 0)
        self.assertEqual(output, "skip=false\n")
        self.assertIn("no previous run", summary)


def workflow_documents() -> "dict[str, dict]":
    return {
        path.name: load_yaml(path.read_text(encoding="utf-8"))
        for path in sorted(WORKFLOW_DIR.glob("*.yml"))
    }


def as_list(value: object) -> "list[str]":
    if value is None:
        return []
    return [value] if isinstance(value, str) else list(value)


def condition(job: dict) -> str:
    return " ".join(str(job.get("if", "")).split())


STATUS_TERMS = ("!cancelled()", "always()")
GATE_TERM = f"needs.{GATE_JOB}.outputs.skip != 'true'"


def gate_condition_problem(expression: str) -> "str | None":
    """Why ``expression`` is not ``<status> && <gate clause> [&& <term>]...``.

    Read by `workflow_conditions`, the reader the release-gate suite uses too:
    a top-level `||` is refused, since `status && gate && a || b` binds as
    `(status && gate && a) || b` and `b` then runs the job on a run the gate
    skipped. Every other term is ANDed with the gate clause, so it can only
    narrow when the job runs; a second status function is refused, because
    `success()` would skip the job when the gate itself failed.
    """
    try:
        terms = conjuncts(expression)
    except ConditionError as error:
        return str(error)
    # The runner ignores case in function names and string comparisons.
    if terms[0].lower() not in STATUS_TERMS:
        return f"does not start with one of {STATUS_TERMS}: {expression!r}"
    if [term.lower() for term in terms[1:2]] != [GATE_TERM]:
        return f"its second term is not `{GATE_TERM}`: {expression!r}"
    if any(uses_status_function(term) for term in terms[2:]):
        return f"a second status function would fail it closed: {expression!r}"
    return None


# A scheduled workflow exempt from the gate, and why. Each entry is a workflow
# whose scheduled run means something on unchanged code.
EXEMPT = {
    # A weekly run applies newly released CodeQL queries to code no pull
    # request touched: unchanged code is its whole point.
    "codeql.yml",
}
# The scheduled workflows this rule was written for. Asserted present so the
# wiring tests below cannot pass by finding nothing to check.
KNOWN_SCHEDULED = {
    "perf-gate-e2e.yml",
    "bench-sift1m-nightly.yml",
    "tsan-concurrency.yml",
    "registry-drift.yml",
    "quality-deep.yml",
    "feature-powerset.yml",
    "bench-scalability.yml",
}


class EveryScheduledWorkflowIsGated(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.documents = workflow_documents()
        cls.gated = {
            name: document
            for name, document in cls.documents.items()
            if "schedule" in triggers(document) and name not in EXEMPT
        }

    def test_the_known_scheduled_workflows_are_all_found(self) -> None:
        self.assertEqual(KNOWN_SCHEDULED - set(self.gated), set())

    def test_every_exemption_is_still_a_scheduled_workflow(self) -> None:
        for name in EXEMPT:
            with self.subTest(workflow=name):
                self.assertIn("schedule", triggers(self.documents[name]))
                self.assertNotIn(GATE_JOB, self.documents[name]["jobs"])

    def test_each_has_the_gate_job_with_only_the_permissions_it_needs(self) -> None:
        for name, document in self.gated.items():
            with self.subTest(workflow=name):
                gate = document["jobs"].get(GATE_JOB)
                self.assertIsNotNone(gate, f"{name} has no `{GATE_JOB}` job")
                self.assertEqual(gate.get("uses"), GATE_WORKFLOW)
                self.assertEqual(gate.get("permissions"), {"actions": "read", "contents": "read"})
                self.assertNotIn("actions", document.get("permissions") or {})

    def test_every_other_job_waits_for_the_gate_and_obeys_it(self) -> None:
        for name, document in self.gated.items():
            for job_name, job in document["jobs"].items():
                if job_name == GATE_JOB:
                    continue
                with self.subTest(workflow=name, job=job_name):
                    self.assertIn(GATE_JOB, as_list(job.get("needs")))
                    # A top-level term, read by the shared reader: a substring
                    # would also match the clause inside an `||` or a string.
                    self.assertIn(GATE_TERM, [term.lower() for term in conjuncts(str(job.get("if", "")))])

    def test_a_gate_that_failed_to_decide_leaves_the_jobs_running(self) -> None:
        # Without a status function a job needing a failed gate is skipped:
        # fail closed. `!cancelled()` keeps it running; `always()` would also
        # run it after the workflow was cancelled.
        for name, document in self.gated.items():
            for job_name, job in document["jobs"].items():
                if job_name == GATE_JOB:
                    continue
                with self.subTest(workflow=name, job=job_name):
                    self.assertIsNone(gate_condition_problem(str(job.get("if", ""))))


class GateConditionStructure(unittest.TestCase):
    PREFIX = "${{ !cancelled() && needs.schedule-gate.outputs.skip != 'true'"

    def test_accepted_shapes(self) -> None:
        for expression in (
            self.PREFIX + " }}",
            self.PREFIX + " && (github.event_name == 'schedule' || inputs.run_miri) }}",
            "${{ always() && needs.schedule-gate.outputs.skip != 'true' && (a != 'b') }}",
            # A conjunction needs no parentheses: no `||` can bind past it.
            self.PREFIX + " && a != 'b' }}",
            self.PREFIX + " && a != 'b' && (c || d) }}",
            # A parenthesis inside a string is a character, not a group.
            self.PREFIX + " && (contains(github.ref, ')')) }}",
            self.PREFIX + " && (github.head_ref != '(' || inputs.it''s) }}",
            # The runner's spellings: no spaces, a spaced negation, any case.
            "${{ ! cancelled() && needs.schedule-gate.outputs.skip!='true' }}",
            "${{ Always() && needs.schedule-gate.outputs.skip != 'TRUE' }}",
        ):
            with self.subTest(expression=expression):
                self.assertIsNone(gate_condition_problem(expression))

    def test_refused_shapes(self) -> None:
        for expression in (
            self.PREFIX + " && github.event_name == 'schedule' || inputs.run_miri }}",
            self.PREFIX + " && (github.event_name == 'schedule') || (inputs.run_miri) }}",
            # Strings that balance the parentheses around a top-level `||`.
            self.PREFIX + " && (github.ref == '(' ) || ( inputs.run_miri == ')' ) }}",
            self.PREFIX + " && (github.ref == 'unterminated) }}",
            # A second status function fails the job closed when the gate failed.
            self.PREFIX + " && success() }}",
            self.PREFIX + " && SUCCESS() }}",
            # Closed early: the rest is text, and the whole value always true.
            "${{ !cancelled() }} && needs.schedule-gate.outputs.skip != 'true' }}",
            "${{ !cancelled() }} && ${{ needs.schedule-gate.outputs.skip != 'true' }}",
            "${{ needs.schedule-gate.outputs.skip != 'true' }}",
            "${{ github.event_name == 'schedule' || inputs.run_miri }}",
        ):
            with self.subTest(expression=expression):
                self.assertIsNotNone(gate_condition_problem(expression))

    def test_the_quality_deep_precedence_mutant_is_refused(self) -> None:
        # The real file, with miri's group unparenthesized.
        path = WORKFLOW_DIR / "quality-deep.yml"
        text = path.read_text(encoding="utf-8")
        live = "&& (github.event_name == 'schedule' || inputs.run_miri) }}"
        self.assertEqual(text.count(live), 1)
        mutant = load_yaml(
            text.replace(live, "&& github.event_name == 'schedule' || inputs.run_miri }}")
        )
        self.assertIsNotNone(gate_condition_problem(mutant["jobs"]["miri"]["if"]))


class TheGateWorkflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.document = workflow_documents()["schedule-gate.yml"]

    def test_it_is_only_ever_called(self) -> None:
        self.assertEqual(set(triggers(self.document)), {"workflow_call"})

    def test_it_exposes_the_skip_output(self) -> None:
        outputs = triggers(self.document)["workflow_call"]["outputs"]
        self.assertIn("skip", outputs)

    def test_it_runs_the_one_script_with_the_token(self) -> None:
        (job,) = self.document["jobs"].values()
        runs = [step for step in job["steps"] if "run" in step]
        self.assertEqual([step["run"].strip() for step in runs], ["python3 scripts/ci_schedule_skip.py"])
        self.assertIn("GITHUB_TOKEN", runs[0].get("env", {}))
        self.assertEqual(self.document.get("permissions"), {"actions": "read", "contents": "read"})


if __name__ == "__main__":
    unittest.main()
