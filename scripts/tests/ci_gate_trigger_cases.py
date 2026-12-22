"""A no-op run cannot cancel or displace a real CI run, and the gate is
reachable under every trigger the workflow declares.

Collected by `test_ci_gate_reachability.py`, which imports the classes:
the file name keeps discovery from running them twice.
"""

from __future__ import annotations

import re
import unittest

from scripts.tests.ci_gate_workflow import CHAIN_EXEMPT, CI_WORKFLOW, chain_checked_jobs, job_block, strip_comments
from scripts.tests.ci_gate_diff_cases import RETARGET_GUARD_RE, jobs_with_guard


# ---------------------------------------------------------------------------
# A run that does nothing must not cancel a run that does something
# ---------------------------------------------------------------------------

CANCEL_IN_PROGRESS_RE = re.compile(r"^\s*cancel-in-progress:\s*(.+?)\s*$", re.MULTILINE)


def cancel_in_progress(text: str) -> str:
    """The workflow-level `cancel-in-progress:` value, verbatim."""
    match = CANCEL_IN_PROGRESS_RE.search(text)
    return "" if match is None else match.group(1)


class NoOpRunCannotCancelRealCiTests(unittest.TestCase):
    """The guard makes a title edit cheap; this keeps it from making CI absent.

    `edited` fires on every title and body edit, and every job guards against
    it — so such a run skips all 27 of them. It still joins the concurrency
    group, though, and with an unconditional `cancel-in-progress: true` it
    *cancelled the real run it arrived behind*, leaving an all-skipped run in
    its place. Branch protection accepts a `skipped` required check, so
    `CI Success` then reported green having run nothing: #1465's hole (a
    required check that reflects no actual work) reached through a much more
    common door than the retarget this trigger was added for.

    Seen in production on PR #2125 — run 4312 (`synchronize`) cancelled 28
    seconds in by run 4313, a body edit.
    """

    def setUp(self) -> None:
        self.ci = CI_WORKFLOW.read_text(encoding="utf-8")

    def test_a_no_op_run_does_not_cancel_the_run_it_arrives_behind(self) -> None:
        value = cancel_in_progress(self.ci)
        self.assertTrue(value, "ci.yml declares no `cancel-in-progress:` — parser or workflow broke")
        self.assertNotEqual(
            value,
            "true",
            "an unconditional `cancel-in-progress` lets a title/body edit — whose jobs all "
            "skip — cancel the real CI run and stand in for it. Branch protection accepts "
            "the resulting skipped check, so `CI Success` goes green having run nothing.",
        )
        self.assertRegex(
            value,
            RETARGET_GUARD_RE,
            "`cancel-in-progress` must carry the same predicate as the job guard: a run may "
            "cancel another only when it is not itself a no-op.",
        )

    def test_the_predicate_is_spelled_the_same_as_every_job_guard(self) -> None:
        """Two spellings of \"this run is a no-op\" is how the two drift apart.

        Compared against every guarded job rather than against `ci-success`,
        which stopped carrying the guard in #2232. Generalising it is the
        stronger test anyway: the old one would have missed a single job
        spelling the predicate differently from all the others.
        """
        guard_in_cancel = RETARGET_GUARD_RE.search(cancel_in_progress(self.ci))
        self.assertIsNotNone(guard_in_cancel, "`cancel-in-progress` lost the no-op predicate")
        guarded, _unguarded = jobs_with_guard(self.ci)
        self.assertGreater(len(guarded), 20, "job discovery looks broken, not the guard")
        for job in sorted(guarded):
            with self.subTest(job=job):
                found = RETARGET_GUARD_RE.search(job_block(self.ci, job))
                self.assertIsNotNone(found, f"`{job}` reads as guarded but the regex finds nothing")
                self.assertEqual(
                    guard_in_cancel.group(0),
                    found.group(0),
                    "the concurrency predicate and every job guard must be "
                    "character-identical, so editing one and not the others cannot "
                    "silently reopen the hole",
                )


CONCURRENCY_GROUP_RE = re.compile(r"^\s*group:\s*(.+?)\s*$", re.MULTILINE)


def concurrency_group(text: str) -> str:
    """The workflow-level `group:` value, verbatim."""
    match = CONCURRENCY_GROUP_RE.search(text)
    return "" if match is None else match.group(1)


def group_separates_no_op_runs(group: str) -> bool:
    """True when the group keys a no-op run apart from a real one.

    Structural, not evaluated: the value must carry the no-op predicate AND
    `github.run_id`, so that a no-op edit lands in a group of its own while
    every real run keeps sharing one. Checking only for the predicate would
    accept a group that merely *mentions* it.
    """
    return bool(RETARGET_GUARD_RE.search(group)) and "github.run_id" in group


class NoOpRunCannotDisplaceAPendingRealRunTests(unittest.TestCase):
    """`cancel-in-progress` was necessary and not sufficient.

    It governs a run already in flight and says nothing about a run still
    PENDING. GitHub keeps at most one pending run per concurrency group and a
    third arrival evicts the queued one regardless. Measured in production on
    #2316 after `@dependabot rebase`, which pushes the rebased commit and
    edits the body in the same second: run 35197905615 (`synchronize`) was
    created 08:06:20Z and `cancelled` at 08:06:21Z having run 0 jobs, while
    run 35197906019 (`edited`) skipped every gate. `ci-success` refused
    correctly, so nothing merged on a false green -- but the pull request was
    left with no CI at all and only a new commit brings it back (#2327).

    The fix is the group, not the predicate: a no-op edit gets one of its own.
    """

    def setUp(self) -> None:
        self.ci = CI_WORKFLOW.read_text(encoding="utf-8")

    def test_the_group_keys_a_no_op_run_apart_from_the_real_one(self) -> None:
        group = concurrency_group(self.ci)
        self.assertTrue(group, "ci.yml declares no `group:` -- parser or workflow broke")
        self.assertTrue(
            group_separates_no_op_runs(group),
            "a no-op edit shares the real run's concurrency group, so it can evict the "
            "queued real run whatever `cancel-in-progress` says: key it by "
            "`github.run_id` when the no-op predicate holds",
        )

    def test_the_group_predicate_is_spelled_like_every_job_guard(self) -> None:
        found = RETARGET_GUARD_RE.search(concurrency_group(self.ci))
        self.assertIsNotNone(found, "the concurrency group lost the no-op predicate")
        guarded, _unguarded = jobs_with_guard(self.ci)
        self.assertGreater(len(guarded), 20, "job discovery looks broken, not the guard")
        for job in sorted(guarded):
            with self.subTest(job=job):
                in_job = RETARGET_GUARD_RE.search(job_block(self.ci, job))
                self.assertIsNotNone(in_job, f"`{job}` reads as guarded but the regex finds nothing")
                self.assertEqual(found.group(0), in_job.group(0))

    def test_the_check_refuses_the_shape_this_replaced(self) -> None:
        """The positive control: the previous group must not pass.

        A test that only ever sees the fixed file proves the file, not the
        check.
        """
        self.assertFalse(
            group_separates_no_op_runs("${{ github.workflow }}-${{ github.ref }}"),
            "the pre-#2327 group is accepted, so this check would not have caught it",
        )
        self.assertFalse(
            group_separates_no_op_runs(
                "${{ github.workflow }}-${{ github.ref }}-"
                "${{ github.event.action != 'edited' || github.event.changes.base != null }}"
            ),
            "a group that splits no-op from real but reuses ONE key for every no-op run "
            "still lets the next body edit evict a queued one",
        )
        self.assertTrue(
            group_separates_no_op_runs(concurrency_group(self.ci)),
            "the shipped group must pass the same check that refuses those two",
        )


class ConcurrencyGroupParserTests(unittest.TestCase):
    """RED-then-GREEN on synthetic text, per this module's parser contract."""

    def test_parser_reads_a_literal_and_an_expression(self) -> None:
        self.assertEqual(
            concurrency_group("concurrency:\n  group: plain\n  cancel-in-progress: true\n"),
            "plain",
        )
        self.assertEqual(
            concurrency_group("concurrency:\n  group: ${{ a }}-${{ b }}\n"),
            "${{ a }}-${{ b }}",
        )

    def test_parser_returns_empty_when_there_is_no_group(self) -> None:
        self.assertEqual(concurrency_group("on:\n  push:\n"), "")


class CancelInProgressParserTests(unittest.TestCase):
    """RED-then-GREEN on synthetic text, per this module's parser contract."""

    def test_parser_reads_a_literal_and_an_expression(self) -> None:
        self.assertEqual(
            cancel_in_progress("concurrency:\n  group: g\n  cancel-in-progress: true\n"),
            "true",
        )
        self.assertEqual(
            cancel_in_progress("concurrency:\n  group: g\n  cancel-in-progress: ${{ a != b }}\n"),
            "${{ a != b }}",
        )

    def test_parser_reports_absence_rather_than_guessing(self) -> None:
        self.assertEqual(cancel_in_progress("concurrency:\n  group: g\n"), "")


# ---------------------------------------------------------------------------
# Every trigger the workflow declares must be able to satisfy the gate
# ---------------------------------------------------------------------------

# `on:` keys that are events, in the position PR_TRIGGER_RE would find them.
# Anchored at four spaces under `on:` so a job key never matches.
DECLARED_TRIGGER_RE = re.compile(r"^  ([a-z_]+):\s*$", re.MULTILINE)
EVENT_NAME_RE = re.compile(r"github\.event_name\s*==\s*'([a-z_]+)'")

# Triggers a chain-checked job may exclude, and why. Empty on purpose: there is
# currently no trigger under which the gate is allowed to be unsatisfiable, and
# an entry here would be a documented hole rather than an accidental one.
TRIGGER_EXEMPT: "dict[tuple[str, str], str]" = {}


def declared_triggers(text: str) -> "list[str]":
    """Events the workflow's `on:` block subscribes to, in declaration order."""
    stripped = strip_comments(text)
    start = stripped.find("\non:\n")
    if start == -1:
        raise AssertionError("no `on:` block found")
    end = stripped.find("\njobs:\n", start)
    block = stripped[start : end if end != -1 else len(stripped)]
    return DECLARED_TRIGGER_RE.findall(block)


def job_condition(text: str, job: str) -> str:
    """One job's whole `if:` value, folded continuation lines included.

    Reading only the `if:` line would make a condition written as a YAML block
    (`if: >-` with the expression indented beneath) parse as *no* condition —
    and "no condition" is the reachable-everywhere verdict below, so a
    reformat nobody thought of as a change would silently empty the check.
    """
    head = job_block(strip_comments(text), job).split("\n    steps:", 1)[0]
    lines = head.split("\n")
    for index, line in enumerate(lines):
        if not line.startswith("    if:"):
            continue
        parts = [line[len("    if:") :].strip()]
        for follower in lines[index + 1 :]:
            if follower.strip() and not follower.startswith("      "):
                break
            parts.append(follower.strip())
        return " ".join(part for part in parts if part)
    return ""


def job_event_names(text: str, job: str) -> "set[str]":
    """The `github.event_name == '…'` literals in one job's `if:`.

    An empty set means the job does not constrain the event at all, which is
    the reachable-everywhere case — not the unreachable one.
    """
    return set(EVENT_NAME_RE.findall(job_condition(text, job)))


class GateReachableUnderEveryTriggerTests(unittest.TestCase):
    """A gate entry that cannot run under a trigger makes the gate unsatisfiable.

    `ci-success` asserts `result == 'success'` for each job it reads. A job
    that its own `if:` excludes for the current event comes back `skipped`,
    never `success`, so the chain fails however green everything else is.

    This bit in production on PR #2141. `python-integrations` admitted only
    `pull_request` and `push`, so a manual `workflow_dispatch` — the escape
    hatch this file's own comments name for the #1465 "required check is
    absent" failure mode — could only ever produce a RED `CI Success`. That is
    strictly worse than the hole it plugs: an absent check blocks a merge, a
    red one *replaces a green check-run of the same name* on the head SHA.
    Dispatch run 4378 overwrote the green verdict pull_request run 4380 had
    already recorded for the same commit.

    The rule is mechanical rather than a review habit: for every job the chain
    reads, the set of events its `if:` admits must cover every event the `on:`
    block declares. `sonarcloud` is out of scope by construction — it is in
    `needs` but deliberately absent from the chain (see CHAIN_EXEMPT), so it
    can skip freely.
    """

    def setUp(self) -> None:
        self.ci = CI_WORKFLOW.read_text(encoding="utf-8")

    def test_the_workflow_declares_the_triggers_this_suite_assumes(self) -> None:
        """Fail loudly if trigger discovery breaks, rather than vacuously pass."""
        triggers = declared_triggers(self.ci)
        for expected in ("push", "pull_request", "workflow_dispatch"):
            self.assertIn(expected, triggers, f"trigger discovery found {triggers}")

    def test_every_chain_entry_can_run_under_every_declared_trigger(self) -> None:
        triggers = declared_triggers(self.ci)
        unreachable = []
        for job in sorted(chain_checked_jobs(self.ci)):
            admitted = job_event_names(self.ci, job)
            if not admitted:
                continue
            for trigger in triggers:
                if trigger not in admitted and (job, trigger) not in TRIGGER_EXEMPT:
                    unreachable.append(f"{job} cannot run on {trigger}")
        self.assertEqual(
            unreachable,
            [],
            "`ci-success` demands `success` from each of these, so a trigger the job "
            "excludes makes the gate unsatisfiable under that trigger — a required check "
            f"that is permanently red. Add the event to the job's `if:`. Found: {unreachable}",
        )

    def test_the_job_that_regressed_admits_the_manual_trigger(self) -> None:
        """The specific case above, named so a regression reads as itself."""
        self.assertIn(
            "workflow_dispatch",
            job_event_names(self.ci, "python-integrations"),
            "a manual dispatch is the documented way out of an absent `CI Success`; "
            "with this job excluded it can only ever produce a red one",
        )

    def test_the_exempt_job_is_out_of_the_chain_not_merely_tolerated(self) -> None:
        """`sonarcloud` skips on dispatch; that is only safe while it is unread."""
        self.assertNotIn("sonarcloud", chain_checked_jobs(self.ci))
        self.assertIn("sonarcloud", CHAIN_EXEMPT)


class TriggerReachabilityParserTests(unittest.TestCase):
    """RED-then-GREEN on synthetic text, per this module's parser contract."""

    WORKFLOW = (
        "name: X\n"
        "\non:\n"
        "  push:\n    branches: [main]\n"
        "  pull_request:\n    types: [opened]\n"
        "  workflow_dispatch:\n"
        "\njobs:\n"
        "  alpha:\n    name: A\n"
        "    if: github.event_name == 'pull_request' || github.event_name == 'push'\n"
        "    steps:\n      - run: true\n"
        "  beta:\n    name: B\n    steps:\n      - run: true\n"
    )

    def test_trigger_parser_reads_the_on_block_and_stops_at_jobs(self) -> None:
        self.assertEqual(
            declared_triggers(self.WORKFLOW),
            ["push", "pull_request", "workflow_dispatch"],
        )

    def test_event_parser_reads_a_disjunction(self) -> None:
        self.assertEqual(
            job_event_names(self.WORKFLOW, "alpha"), {"pull_request", "push"}
        )

    def test_a_job_that_does_not_constrain_the_event_reads_as_unconstrained(self) -> None:
        self.assertEqual(job_event_names(self.WORKFLOW, "beta"), set())

    def test_event_parser_reads_a_folded_condition(self) -> None:
        """A condition written as a YAML block is still a condition."""
        text = (
            "name: X\n"
            "\non:\n  push:\n  workflow_dispatch:\n"
            "\njobs:\n"
            "  alpha:\n    name: A\n"
            "    if: >-\n"
            "      github.event_name == 'push' ||\n"
            "      github.event_name == 'workflow_dispatch'\n"
            "    steps:\n      - run: true\n"
        )
        self.assertEqual(
            job_event_names(text, "alpha"), {"push", "workflow_dispatch"}
        )

    def test_a_commented_out_condition_does_not_count_as_admitting(self) -> None:
        """The disarm this module's `strip_comments` exists for, at job level."""
        text = self.WORKFLOW.replace(
            "    if: github.event_name == 'pull_request' || github.event_name == 'push'\n",
            "    # if: github.event_name == 'pull_request'\n",
        )
        self.assertEqual(job_event_names(text, "alpha"), set())
