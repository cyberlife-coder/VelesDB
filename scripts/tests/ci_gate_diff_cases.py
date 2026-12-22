"""A diff-scoped gate reaches its base; a retargeted or no-op edit of a pull
request cannot produce a green check.

Collected by `test_ci_gate_reachability.py`, which imports the classes:
the file name keeps discovery from running them twice.
"""

from __future__ import annotations

import re
import unittest

from scripts.tests.ci_gate_workflow import BASE_SHA_DIFF_RE, CI_WORKFLOW, WORKFLOW_DIR, asserts_base_is_reachable, checkout_is_full_history, guard_input_listings, job_block, jobs_diffing_against_base, strip_comments


class DiffScopedGateReachabilityTests(unittest.TestCase):
    """A diff-scoped gate needs the history its diff reads.

    `lint` carried two of them — the SAFETY-template verifier and the
    TODO/FIXME governance check — against a default depth-1 checkout, so both
    validated zero files on every pull request while reporting success. The
    three other jobs that diff against the base already asked for
    `fetch-depth: 0` and even carry the comment explaining why, which is what
    makes this a mechanical invariant rather than a matter of taste.
    """

    def setUp(self) -> None:
        self.text = CI_WORKFLOW.read_text(encoding="utf-8")

    def test_every_job_diffing_against_the_base_checks_out_full_history(self) -> None:
        diffing = jobs_diffing_against_base(self.text)
        self.assertTrue(
            diffing,
            "no job diffs against a base SHA any more — drop this suite or fix the parser",
        )
        shallow = sorted(
            job
            for job in diffing
            if not checkout_is_full_history(job_block(strip_comments(self.text), job))
        )
        self.assertEqual(
            shallow,
            [],
            f"job(s) resolving a changed-file list from `git diff $BASE_SHA` "
            f"without `fetch-depth: 0`: {shallow}. On a pull request the base "
            "commit is not in a depth-1 checkout, so the diff fails, the file "
            "list comes back empty and the gate passes having read nothing. "
            "Add `with: {fetch-depth: 0}` to that job's actions/checkout step.",
        )

    def test_the_lint_job_is_one_of_them(self) -> None:
        # Pins the regression specifically: `lint` is where both diff-scoped
        # guards in scripts/guards.json declare they run.
        self.assertIn("lint", jobs_diffing_against_base(self.text))

    def test_a_shallow_checkout_on_a_diffing_job_is_detected(self) -> None:
        # RED-then-GREEN on the real file: removing the fetch-depth from
        # `lint` must make the invariant fail, or the test proves nothing.
        block = job_block(strip_comments(self.text), "lint")
        self.assertTrue(checkout_is_full_history(block))
        self.assertFalse(checkout_is_full_history(block.replace("fetch-depth: 0", "", 1)))

    def test_every_diffing_job_refuses_an_unreachable_base(self) -> None:
        # Belt and braces to fetch-depth: the depth fix makes the base
        # present, this makes its ABSENCE loud instead of silent, for the
        # failure modes fetch-depth cannot cover.
        missing = sorted(
            job
            for job in jobs_diffing_against_base(self.text)
            if not asserts_base_is_reachable(job_block(strip_comments(self.text), job))
        )
        self.assertEqual(
            missing,
            [],
            f"job(s) diffing against a base they never prove is present: {missing}. "
            "A missing base makes `git diff` fail into an empty file list, which "
            "reads exactly like 'nothing changed'. Add the `git cat-file -e "
            "\"$BASE_SHA^{commit}\"` check before the diff.",
        )

    def test_removing_the_reachability_check_is_detected(self) -> None:
        # `lint` carries one check per diff-scoped gate, so the negative
        # control has to remove EVERY occurrence — dropping just the first
        # leaves the second matching and proves nothing.
        block = job_block(strip_comments(self.text), "lint")
        self.assertTrue(asserts_base_is_reachable(block))
        self.assertFalse(
            asserts_base_is_reachable(block.replace("git cat-file -e", "true #"))
        )

    def test_this_changes_own_suite_runs_in_the_required_job(self) -> None:
        # Same reasoning as the mcp-doc-contract suites above: the verifier's
        # self-test must run in `lint`, which `CI Success` reads, and not only
        # in gate-contracts.yml, whose result blocks nothing.
        self.assertIn(
            "scripts.tests.test_verify_unsafe_safety_template",
            job_block(self.text, "lint"),
        )

    def test_a_job_that_does_not_diff_is_not_required_to_be_deep(self) -> None:
        # The invariant must stay scoped to gates that need the history:
        # a synthetic job with a checkout and no base diff is not flagged.
        synthetic = (
            "jobs:\n"
            "  shallow-ok:\n"
            "    steps:\n"
            "      - uses: actions/checkout@v7\n"
            "      - run: cargo fmt --all -- --check\n"
            "  ci-success:\n"
            "    needs: [shallow-ok]\n"
        )
        self.assertEqual(jobs_diffing_against_base(synthetic), set())

    def test_the_diff_gates_skip_deleted_paths(self) -> None:
        # A rename or a removal leaves a path in `git diff --name-only` that
        # is no longer on disk; the guards then warn per missing file. The
        # file list must be filtered at the source instead.
        checked = 0
        for job in sorted(jobs_diffing_against_base(self.text)):
            block = job_block(strip_comments(self.text), job)
            for line in guard_input_listings(block):
                checked += 1
                with self.subTest(job=job, line=line.strip()):
                    self.assertIn(
                        "--diff-filter=d",
                        line,
                        f"{job}: a path list handed to a guard must exclude "
                        "deletions (`--diff-filter=d`) — a removed path is still "
                        "named by `--name-only` but is gone from disk, so the "
                        "guard warns on a file it cannot open",
                    )
        self.assertTrue(checked, "no guard-input listing found — fix the parser")

    def test_a_path_filter_must_keep_deletions(self) -> None:
        # The mirror of the rule above, and the reason it is scoped to
        # `mapfile` rather than to every base diff: `node-windows-changed`
        # and `perf-path-changed` only `grep -q` the names to decide whether
        # to run. Deleting a file under crates/velesdb-node/ is a change that
        # job must still react to, so excluding deletions there would make a
        # deletion-only PR skip it.
        for job in ("node-windows-changed", "perf-path-changed"):
            block = job_block(strip_comments(self.text), job)
            with self.subTest(job=job):
                self.assertEqual(
                    guard_input_listings(block),
                    [],
                    f"{job} is a path filter, not a guard input",
                )
                filters = [
                    line
                    for line in block.split("\n")
                    if BASE_SHA_DIFF_RE.search(line) and "grep -q" in line
                ]
                self.assertTrue(filters, f"{job} no longer greps a base diff")
                for line in filters:
                    self.assertNotIn(
                        "--diff-filter=d",
                        line,
                        f"{job}: a path filter must SEE deletions",
                    )


# ---------------------------------------------------------------------------
# Retargeting a PR must re-run the gates
# ---------------------------------------------------------------------------

PR_TYPES_RE = re.compile(r"^\s*types:\s*\[([^\]]*)\]", re.MULTILINE)
JOB_ID_RE = re.compile(r"^  ([a-z][a-z0-9_-]*):$", re.MULTILINE)
# The clause that admits `edited` only for a base change. Whitespace-tolerant
# so reformatting the expression does not read as removing it.
# The jobs that must NOT carry the guard, with their reasons — same shape as
# CHAIN_EXEMPT above. `mcp-doc-contract` runs the guard suites' own self-tests,
# and `test_the_gate_job_cannot_opt_out_of_blocking` forbids it any job-level
# `if:` at all: a condition that can skip it can disarm them. It pays for that
# by running on title-only edits, which is one cheap Python job.
#
# `pr-governance` is exempt for a different reason: the guard admits `edited`
# only for a base change, and this is the one job whose INPUT is the title and
# body. Guarded, it was skipped exactly when the thing it reads changed, so a
# PR opened clean and then edited to reintroduce an attribution trailer was
# never re-checked — which is how the trailer on #2157 survived its first edit.
# It surfaces such a violation rather than blocking it: on a body edit
# `CI Success` reports the verdict of the run that did the work for the same
# commit and does not read this job's result; the next push, or a re-run of
# the run that did the work, reads the text as it is then and blocks normally.
RETARGET_GUARD_EXEMPT = {
    "mcp-doc-contract": "runs the guard self-tests; must never be skippable",
    "pr-governance": "reads the title and body; skipping it on an edit is skipping its input",
    "ci-success": (
        "the required check itself: guarded, it reported `skipped` on a body edit and "
        "branch protection accepted that as green (#2232). It runs always and mirrors "
        "instead — see NoOpEditCannotProduceAGreenCheckTests"
    ),
}

RETARGET_GUARD_RE = re.compile(
    r"github\.event\.action\s*!=\s*'edited'\s*\|\|\s*github\.event\.changes\.base\s*!=\s*null"
)


def pull_request_types(text: str) -> list[str]:
    """Event types the workflow's `pull_request:` trigger subscribes to."""
    match = PR_TYPES_RE.search(text)
    if match is None:
        return []
    return [t.strip() for t in match.group(1).split(",") if t.strip()]


def jobs_with_guard(text: str) -> tuple[list[str], list[str]]:
    """Splits ci.yml's top-level jobs into (guarded, unguarded)."""
    starts = [(m.group(1), m.start()) for m in JOB_ID_RE.finditer(text)]
    # `on:` keys (push/pull_request/workflow_dispatch) match the job shape;
    # everything from `jobs:` onward is a real job.
    jobs_at = text.index("\njobs:\n")
    starts = [(name, at) for name, at in starts if at > jobs_at]
    guarded, unguarded = [], []
    for index, (name, at) in enumerate(starts):
        end = starts[index + 1][1] if index + 1 < len(starts) else len(text)
        block = text[at:end]
        head = block.split("\n    steps:", 1)[0]
        (guarded if RETARGET_GUARD_RE.search(head) else unguarded).append(name)
    return guarded, unguarded


class RetargetRerunTests(unittest.TestCase):
    """Changing a PR's base must not leave a stale verdict or absent checks.

    Retargeting emits `pull_request.edited` and nothing else — no
    `synchronize`, no `reopened`. Before this, neither workflow listened to
    it, with two consequences seen in production on PR #2118:

      * `PR Governance` kept reporting its refusal against the *old* base
        forever. Re-running cannot clear that: GitHub replays the original
        event payload, stale `BASE_REF` included.
      * `ci.yml` (filtered to `branches: [main, develop]`) had never run at
        all for a PR opened against a feature branch, so after retargeting
        onto develop the required `CI Success` check was *absent* — the
        #1465 failure mode, which blocks a merge with no way out.
    """

    def setUp(self) -> None:
        self.ci = CI_WORKFLOW.read_text(encoding="utf-8")
        self.governance = (WORKFLOW_DIR / "pr-governance.yml").read_text(encoding="utf-8")

    def test_both_workflows_listen_for_a_retarget(self) -> None:
        for label, text in (("ci.yml", self.ci), ("pr-governance.yml", self.governance)):
            with self.subTest(workflow=label):
                self.assertIn(
                    "edited",
                    pull_request_types(text),
                    f"{label} must subscribe to `edited`, the only event a base change emits; "
                    "without it a retargeted PR keeps a stale verdict and never re-runs",
                )

    def test_every_ci_job_guards_against_a_title_only_edit(self) -> None:
        guarded, unguarded = jobs_with_guard(self.ci)
        unguarded = [j for j in unguarded if j not in RETARGET_GUARD_EXEMPT]
        self.assertEqual(
            unguarded,
            [],
            "`edited` also fires on every title/body edit. Each job must admit it only "
            "when `github.event.changes.base` is set, or routine description edits cost a "
            f"full CI run. Unguarded: {unguarded}",
        )
        self.assertGreater(len(guarded), 20, "job discovery looks broken, not the guard")

    def test_the_exempt_job_really_is_unguarded(self) -> None:
        """An exemption nobody exercises is an exemption that has rotted."""
        _guarded, unguarded = jobs_with_guard(self.ci)
        for job in RETARGET_GUARD_EXEMPT:
            with self.subTest(job=job):
                self.assertIn(
                    job,
                    unguarded,
                    f"`{job}` is listed exempt but now carries the guard — drop the "
                    "exemption, or the list is documenting a rule that no longer holds",
                )

    def test_ci_success_runs_on_a_no_op_edit_instead_of_skipping(self) -> None:
        """The inversion of the rule this test used to assert, and why.

        It used to require `ci-success` to carry the guard, reasoning that a
        job asserting `result == 'success'` over needs that skip would turn
        every description edit RED, and that skipping with them was safe
        because "a skipped check-run is accepted by branch protection".

        That acceptance is the hole. Measured on PR #2231: a body edit produced
        a run where all 27 gates and `ci-success` skipped, the PR reported
        `CI Success: skipping` and `mergeStateStatus: CLEAN`, and it was
        mergeable with no gate having run on the head commit (#2232).

        The premise stays true — an unguarded job asserting over skipped needs
        would be red on every edit — so the job branches before the chain
        rather than skipping. `NoOpEditCannotProduceAGreenCheckTests` pins that
        branch; this test only pins that the job is reachable at all.
        """
        header = self.ci[self.ci.index("\n  ci-success:") :].split("\n    steps:", 1)[0]
        self.assertNotRegex(
            header,
            RETARGET_GUARD_RE,
            "`ci-success` carries the title-edit guard again, so it skips on a body edit — "
            "and branch protection reads a skipped required check as satisfied (#2232)",
        )
        self.assertRegex(
            header,
            r"(?m)^    if:\s*always\(\)\s*$",
            "`ci-success` must run on every event; anything narrower reintroduces a state "
            "where the required check is absent or skipped rather than earned",
        )


# ---------------------------------------------------------------------------
# A no-op edit must not be able to produce a green required check
# ---------------------------------------------------------------------------

#: The condition identifying a run triggered by a title/body edit — the exact
#: negation of `RETARGET_GUARD_RE`. Spelled once so the mirror step and the
#: guard cannot drift into describing different sets of runs.
NO_OP_EDIT_RE = re.compile(
    r"github\.event\.action\s*==\s*'edited'\s*&&\s*github\.event\.changes\.base\s*==\s*null"
)


def ci_success_steps(text: str) -> "list[str]":
    """The `- name:` step blocks of `ci-success`, in order."""
    block = text[text.index("\n  ci-success:") :]
    following = re.search(r"\n  (?=\S)", block[1:])
    if following is not None:
        block = block[: following.start() + 1]
    steps = block.split("\n      - name:")
    return [("- name:" + s) for s in steps[1:]]


def mirror_binding(text: str) -> "tuple[str | None, bool]":
    """(the id the mirror step declares, whether `Check results` reads THAT id).

    GitHub evaluates `steps.<unknown>.conclusion` to '' rather than failing, so
    a reference that no longer matches the declared id silences the chain
    instead of breaking it. Only reading the id from the mirror itself catches
    the drift.
    """
    steps = ci_success_steps(text)
    mirror = next((s for s in steps if NO_OP_EDIT_RE.search(s)), "")
    declared = re.search(r"^\s*id:\s*([\w-]+)\s*$", mirror, re.M)
    if declared is None:
        return None, False
    chain = next((s for s in steps if "Check results" in s), "")
    bound = re.search(
        rf"^\s*if:\s*steps\.{re.escape(declared.group(1))}\.conclusion\s*==\s*'skipped'\s*$",
        chain,
        re.M,
    )
    return declared.group(1), bound is not None


class NoOpEditCannotProduceAGreenCheckTests(unittest.TestCase):
    """`CI Success` never reports a verdict no execution produced.

    A run triggered by a description edit skips all 27 gate jobs, so their
    `result`s say nothing. Before #2232 `ci-success` skipped with them and
    branch protection accepted the skip: PR #2231 read `CI Success: skipping`,
    `mergeStateStatus: CLEAN`, and was mergeable on a commit no gate had run
    against.

    It now runs always and takes one of two paths — mirror the real run's
    verdict, or assert over needs that actually ran. Both can refuse; neither
    can pass on nothing. These tests pin that shape.
    """

    def setUp(self) -> None:
        self.ci = CI_WORKFLOW.read_text(encoding="utf-8")
        self.steps = ci_success_steps(self.ci)

    def test_the_job_has_a_step_scoped_to_a_no_op_edit(self) -> None:
        matching = [s for s in self.steps if NO_OP_EDIT_RE.search(s)]
        self.assertEqual(
            len(matching),
            1,
            "exactly one `ci-success` step may carry the no-op-edit condition; "
            f"found {len(matching)}",
        )

    def test_the_mirror_never_judges_from_skipped_needs(self) -> None:
        """Reading `needs.*.result` on a no-op run is reading nothing."""
        mirror = next(s for s in self.steps if NO_OP_EDIT_RE.search(s))
        self.assertNotIn(
            "needs.",
            mirror,
            "the no-op step reads a `needs` result, but on the run it exists for "
            "every one of them is `skipped`",
        )

    def test_the_mirror_can_refuse(self) -> None:
        mirror = next(s for s in self.steps if NO_OP_EDIT_RE.search(s))
        self.assertIn(
            "exit 1",
            mirror,
            "the no-op step has no failing path, so it can only ever report success",
        )

    def test_every_refusal_names_what_clears_it(self) -> None:
        """Re-running the other run is not enough, and the first version of these messages said it was.

        Branch protection evaluates EVERY check-run carrying the required name
        on a commit, not the most recent. So the failure this step records keeps
        the pull request BLOCKED even once a green re-run lands beside it —
        measured on #2243: two `CI Success` check-runs on one SHA, 23:18
        failure and 23:54 success, `mergeStateStatus: BLOCKED` with no red check
        visible to `gh pr checks`. Two things replace this failure: a new
        commit, or this run itself re-run once the other one is green.

        An error message that sends the reader down a path that cannot work
        costs more than no message: they follow it, watch it fail, and stop
        trusting the next one.
        """
        mirror = next(s for s in self.steps if NO_OP_EDIT_RE.search(s))
        refusals = [line for line in mirror.splitlines() if "::error::" in line]
        self.assertEqual(
            len(refusals),
            2,
            f"expected the two refusal paths (no run, and timeout), found {len(refusals)}",
        )
        for line in refusals:
            with self.subTest(refusal=line[:60]):
                self.assertIn(
                    "new commit",
                    line,
                    "a refusal must say that a new commit clears it",
                )
                self.assertIn(
                    "re-run this run",
                    line,
                    "a refusal must say which run to re-run: re-running only the other "
                    "one leaves this failed check-run on the same SHA",
                )

    def test_exactly_one_step_produces_the_verdict(self) -> None:
        r"""The chain stands down exactly when the MIRROR ran — bound by its id.

        The first version matched `steps\.\w+\.conclusion`, any identifier.
        Renaming the mirror's `id:` without its reference then made the
        reference evaluate to '', so `Check results` never ran and `CI Success`
        went green having read no `needs` result — #2232 reopened, with every
        test in this class green (#2246, P2-a, shown by mutation). The id is now
        read from the mirror step itself.
        """
        ident, bound = mirror_binding(self.ci)
        self.assertIsNotNone(
            ident, "the mirror step declares no `id:`, so nothing can reference its conclusion"
        )
        self.assertTrue(
            bound,
            f"`Check results` must be conditioned on `steps.{ident}.conclusion`, the id "
            "the mirror declares; any other identifier evaluates to '' and silences the chain",
        )

    def test_the_two_conditions_are_exact_negations(self) -> None:
        """One spelling drifting from the other reopens the hole silently."""
        mirror = next(s for s in self.steps if NO_OP_EDIT_RE.search(s))
        self.assertIsNotNone(RETARGET_GUARD_RE.search(self.ci), "the guard vanished from ci.yml")
        self.assertNotRegex(
            mirror,
            RETARGET_GUARD_RE,
            "the no-op step carries the guard's own predicate as well as its negation",
        )


class NoOpEditParserTests(unittest.TestCase):
    """RED-then-GREEN on synthetic text, per this module's parser contract."""

    SYNTHETIC = """\
jobs:
  ci-success:
    name: CI Success
    if: always()
    steps:
      - name: Mirror
        id: mirror
        if: github.event.action == 'edited' && github.event.changes.base == null
        run: exit 1
      - name: Check results
        if: steps.mirror.conclusion == 'skipped'
        run: echo ok
  next-job:
    name: Something else
"""

    def test_step_parser_stops_at_the_next_job(self) -> None:
        steps = ci_success_steps(self.SYNTHETIC)
        self.assertEqual(len(steps), 2)
        self.assertIn("Mirror", steps[0])
        self.assertNotIn("Something else", steps[1])

    def test_the_no_op_condition_is_recognised(self) -> None:
        self.assertRegex(ci_success_steps(self.SYNTHETIC)[0], NO_OP_EDIT_RE)

    def test_the_binding_holds_when_the_ids_match(self) -> None:
        self.assertEqual(mirror_binding(self.SYNTHETIC), ("mirror", True))

    def test_a_condition_widened_past_the_mirror_breaks_the_binding(self) -> None:
        """`|| always()` after the skip test runs the chain on every edit too:
        two steps would then produce a verdict, which is what this binding
        exists to rule out. An unanchored match read it as bound."""
        widened = self.SYNTHETIC.replace(
            "conclusion == 'skipped'", "conclusion == 'skipped' || always()"
        )
        self.assertNotEqual(widened, self.SYNTHETIC, "CONTROL: the fixture carries the condition")
        self.assertEqual(mirror_binding(widened), ("mirror", False))

    def test_a_renamed_mirror_id_breaks_the_binding(self) -> None:
        renamed = self.SYNTHETIC.replace("id: mirror", "id: mirror_verdict")
        self.assertEqual(mirror_binding(renamed), ("mirror_verdict", False))

    def test_a_missing_condition_is_detected(self) -> None:
        without = self.SYNTHETIC.replace(
            "if: github.event.action == 'edited' && github.event.changes.base == null",
            "if: always()",
        )
        self.assertEqual(
            [s for s in ci_success_steps(without) if NO_OP_EDIT_RE.search(s)],
            [],
            "the parser reports a condition the text does not carry",
        )


class RetargetGuardParserTests(unittest.TestCase):
    """RED-then-GREEN on synthetic text, per this module's parser contract."""

    GUARD = "github.event.action != 'edited' || github.event.changes.base != null"

    def test_types_parser_reads_the_list(self) -> None:
        self.assertEqual(
            pull_request_types("on:\n  pull_request:\n    types: [opened, edited]\n"),
            ["opened", "edited"],
        )
        self.assertEqual(pull_request_types("on:\n  push:\n"), [])

    def test_guard_parser_separates_guarded_from_unguarded(self) -> None:
        text = (
            "on:\n  pull_request:\n    types: [opened]\n"
            "\njobs:\n"
            f"  alpha:\n    name: A\n    if: {self.GUARD}\n    steps:\n      - run: true\n"
            "  beta:\n    name: B\n    steps:\n      - run: true\n"
        )
        guarded, unguarded = jobs_with_guard(text)
        self.assertEqual((guarded, unguarded), (["alpha"], ["beta"]))

    def test_guard_parser_accepts_a_composed_condition(self) -> None:
        text = (
            "on:\n  pull_request:\n    types: [opened]\n"
            "\njobs:\n"
            f"  alpha:\n    name: A\n    if: (always()) && ({self.GUARD})\n    steps:\n      - run: true\n"
        )
        self.assertEqual(jobs_with_guard(text), (["alpha"], []))

    def test_guard_parser_ignores_a_match_inside_steps(self) -> None:
        """A guard in a step is not a guard on the job."""
        text = (
            "on:\n  pull_request:\n    types: [opened]\n"
            "\njobs:\n"
            f"  alpha:\n    name: A\n    steps:\n      - if: {self.GUARD}\n        run: true\n"
        )
        self.assertEqual(jobs_with_guard(text), ([], ["alpha"]))
