"""`CI Success` must actually depend on the jobs it lists.

The final ``ci-success`` job in ``.github/workflows/ci.yml`` gates merges
twice over, and the two halves are independent:

  * ``needs: [...]`` — makes the job RUN before ci-success and makes its
    status visible;
  * the ``[[ "${{ needs.X.result }}" == "success" ]]`` chain — makes a
    FAILURE of that job fail ci-success.

A job in ``needs`` but absent from the chain reports its red status on the PR
page and blocks nothing: ``if: always()`` means ci-success still runs, and an
unchecked result is simply never read. That is a gate you can watch fail while
the merge button stays green, and it is the same class of defect as
``doc-contract.yml`` never being in ``needs`` at all.

So the invariant is mechanical, not a checklist: every job in ``needs`` is
either read by the chain or listed in ``CHAIN_EXEMPT`` with its reason.

Deliberately regex-based, not PyYAML. ``gate-contracts.yml`` does now install
one pinned wheel, for ``test_local_ci``'s workflow reader — but this suite is
the guard that decides whether every OTHER guard can refuse, so it stays
buildable from the standard library alone. An import here would put the
meta-guard behind a PyPI fetch: an outage would then read as a red gate on a
clean tree, which is how this repository's npm gate came to be rewritten
(``gate-contracts.yml``, ``npm-audit``). The parsers are unit-tested
RED-then-GREEN on synthetic workflow text below before being pointed at the
real file.
"""

from __future__ import annotations

import unittest

from scripts.tests.ci_gate_workflow import CHAIN_EXEMPT, CI_WORKFLOW, SYNTHETIC, chain_checked_jobs, chain_comparisons, chain_failure_branch, ci_success_needs, guard_invocations, job_block, job_names, strip_comments, trigger_block
from scripts.tests.ci_gate_workflow import CHECKOUT_STEP_RE, REPO_ROOT, step_blocks, step_condition  # noqa: F401  (read by other suites through this module)
from scripts.tests.ci_gate_registry_cases import GuardRegistryShapeTests, GuardWiringTests, GuardRegistryDisarmTests  # noqa: F401  (collected by discovery)
from scripts.tests.ci_gate_diff_cases import DiffScopedGateReachabilityTests, RetargetRerunTests, NoOpEditCannotProduceAGreenCheckTests, NoOpEditParserTests, RetargetGuardParserTests  # noqa: F401  (collected by discovery)
from scripts.tests.ci_gate_trigger_cases import NoOpRunCannotCancelRealCiTests, NoOpRunCannotDisplaceAPendingRealRunTests, ConcurrencyGroupParserTests, CancelInProgressParserTests, GateReachableUnderEveryTriggerTests, TriggerReachabilityParserTests  # noqa: F401  (collected by discovery)
from scripts.tests.ci_gate_pipe_cases import PipeDisarmParserTests, PipeDisarmRealWorkflowTests, CheckoutReachabilityParserTests, CheckoutReachabilityRealWorkflowTests, TypeScriptSdkIsLintedTests  # noqa: F401  (collected by discovery)


class ParserTests(unittest.TestCase):
    """The parsers, pinned on synthetic workflow text."""

    def test_job_names(self) -> None:
        self.assertEqual(
            job_names(SYNTHETIC),
            {"lint", "openapi-drift", "mcp-doc-contract", "ci-success"},
        )

    def test_needs_and_chain_agree_on_a_well_wired_workflow(self) -> None:
        self.assertEqual(
            ci_success_needs(SYNTHETIC), ["lint", "openapi-drift", "mcp-doc-contract"]
        )
        self.assertEqual(
            chain_checked_jobs(SYNTHETIC), {"lint", "openapi-drift", "mcp-doc-contract"}
        )

    def test_a_job_in_needs_but_not_in_the_chain_is_detected(self) -> None:
        # The exact half-wiring this suite exists to refuse.
        broken = SYNTHETIC.replace(
            '          [[ "${{ needs.mcp-doc-contract.result }}" == "success" ]] && \\\n', ""
        )
        self.assertIn("mcp-doc-contract", ci_success_needs(broken))
        self.assertNotIn("mcp-doc-contract", chain_checked_jobs(broken))

    def test_a_job_dropped_from_needs_is_detected(self) -> None:
        broken = SYNTHETIC.replace("needs: [lint, openapi-drift, mcp-doc-contract]", "needs: [lint]")
        self.assertNotIn("mcp-doc-contract", ci_success_needs(broken))

    def test_a_chain_entry_before_the_needs_list_is_not_counted(self) -> None:
        # chain_checked_jobs reads only what FOLLOWS the needs list, so an
        # earlier job mentioning `needs.X.result` cannot fake coverage.
        polluted = SYNTHETIC.replace(
            "  ci-success:", '  decoy:\n    run: echo "${{ needs.ghost.result }}"\n  ci-success:'
        )
        self.assertNotIn("ghost", chain_checked_jobs(polluted))

    def test_a_workflow_without_ci_success_raises(self) -> None:
        with self.assertRaises(AssertionError):
            ci_success_needs("jobs:\n  lint:\n    name: Lint\n")


class RealWorkflowTests(unittest.TestCase):
    def setUp(self) -> None:
        self.text = CI_WORKFLOW.read_text(encoding="utf-8")
        self.needs = ci_success_needs(self.text)
        self.chain = chain_checked_jobs(self.text)

    def test_every_needed_job_is_checked_by_the_chain(self) -> None:
        unchecked = sorted(set(self.needs) - self.chain - CHAIN_EXEMPT)
        self.assertEqual(
            unchecked,
            [],
            f"job(s) in `CI Success`'s needs whose result nothing reads: {unchecked}. "
            "Add `[[ \"${{ needs.<job>.result }}\" == \"success\" ]] && \\` to the chain, "
            "or document the job in CHAIN_EXEMPT.",
        )

    def test_the_chain_never_reads_a_job_that_is_not_needed(self) -> None:
        # `needs.X.result` for an X outside `needs` evaluates to empty, so the
        # chain would fail forever.
        phantom = sorted(self.chain - set(self.needs))
        self.assertEqual(phantom, [], f"chain reads job(s) absent from needs: {phantom}")

    def test_every_needed_job_is_actually_declared(self) -> None:
        declared = job_names(self.text)
        missing = sorted(set(self.needs) - declared)
        self.assertEqual(missing, [], f"needs names undeclared job(s): {missing}")

    def test_the_mcp_doc_contract_gate_is_required(self) -> None:
        # Named explicitly: this suite's generic invariant would stay green if
        # the job were removed from `needs` AND from the chain together.
        self.assertIn("mcp-doc-contract", job_names(self.text))
        self.assertIn("mcp-doc-contract", self.needs)
        self.assertIn("mcp-doc-contract", self.chain)

    def test_the_openapi_drift_gate_is_required(self) -> None:
        # Same reason as the mcp-doc-contract pin above: the generic
        # invariants would stay green if the job were dropped from `needs`
        # and the chain in the same edit.
        self.assertIn("openapi-drift", job_names(self.text))
        self.assertIn("openapi-drift", self.needs)
        self.assertIn("openapi-drift", self.chain)

    def test_the_needs_list_is_not_empty(self) -> None:
        self.assertTrue(self.needs, "`CI Success` needs nothing — it gates nothing")

    def test_ci_runs_on_every_pull_request(self) -> None:
        # Load-bearing since the gate fold: six guards gave up their own
        # `pull_request` triggers to report inside `CI Success`. A `paths:`
        # filter here would silently stop ALL of them — plus the thirteen jobs
        # that were already required — on any PR touching only unlisted files.
        # The `push` trigger keeps its filter; each folded workflow kept its own.
        block = trigger_block(CI_WORKFLOW.read_text(encoding="utf-8"), "pull_request")
        for key in ("paths:", "paths-ignore:"):
            with self.subTest(key=key):
                self.assertNotIn(
                    key,
                    block,
                    "ci.yml's pull_request trigger must stay unfiltered: every "
                    "required gate now reports through it. Filter individual "
                    "jobs instead, never the workflow.",
                )

    def test_ci_still_runs_when_a_draft_becomes_ready(self) -> None:
        # pr-governance.yml declared `ready_for_review` before it was folded
        # into ci.yml. The default type set is [opened, synchronize, reopened],
        # so folding without spelling the types out here would have narrowed
        # that guard's reach without a single line saying so — exactly the
        # class of silent coverage loss this campaign exists to close.
        block = trigger_block(CI_WORKFLOW.read_text(encoding="utf-8"), "pull_request")
        self.assertIn(
            "ready_for_review",
            block,
            "ci.yml's pull_request types must keep `ready_for_review`: it is not "
            "in the default set, and pr-governance now runs only from here.",
        )


class BlockingBehaviourTests(unittest.TestCase):
    """Presence is not blocking, and only blocking blocks.

    Everything above proves the job is WIRED. None of it proved that a
    failure of the job fails anything — and five one-word edits were measured
    to leave the whole suite green: commenting the chain line out, weakening
    `== "success"` to `!= "cancelled"`, replacing the `|| { …; exit 1; }` tail
    with `|| true`, adding `continue-on-error: true` to the job, and passing
    `--mode warn` to the guard so it reports and exits 0.

    That last one is not hypothetical: `scripts/check-doc-contract.sh` says in
    its own header that four routes entered this repository undocumented
    "while the sweep was disarmed" under `DOC_CONTRACT_MODE=warn`. The mode
    was never taken back out. So the invocation line is pinned too.
    """

    def setUp(self) -> None:
        self.text = CI_WORKFLOW.read_text(encoding="utf-8")

    def test_every_chain_entry_demands_success_exactly(self) -> None:
        weak = [
            (job, operator, expected)
            for job, operator, expected in chain_comparisons(self.text)
            if (operator, expected) != ("==", "success")
        ]
        self.assertEqual(weak, [], f"chain entries that do not demand success: {weak}")

    def test_the_chain_covers_every_entry_it_reads(self) -> None:
        # chain_comparisons is stricter than chain_checked_jobs; if one sees a
        # job the other does not, the comparison regex has drifted.
        self.assertEqual(
            {job for job, _op, _expected in chain_comparisons(self.text)},
            chain_checked_jobs(self.text),
        )

    def test_the_failure_branch_exits_non_zero(self) -> None:
        branch = chain_failure_branch(self.text)
        self.assertIn("exit 1", branch, f"the chain's failure branch cannot fail: {branch!r}")

    def test_the_gate_job_cannot_opt_out_of_blocking(self) -> None:
        # Comment-stripped: the job's own comment NAMES `continue-on-error`
        # to explain why it must not be there, and a raw substring search
        # read that prose as the setting. Caught by this very test.
        block = strip_comments(job_block(self.text, "mcp-doc-contract"))
        self.assertNotIn("continue-on-error", block, "the gate job can be made non-blocking")
        self.assertNotRegex(block, r"(?m)^    if:", "a job-level `if:` can skip the gate")

    def test_every_python_suite_of_this_change_runs_in_the_required_job(self) -> None:
        # gate-contracts.yml's `unittest discover` picks these up too, but it
        # is NOT in `CI Success`'s needs, and `CI Success` is the only
        # required check on develop — so a suite reached only from there is a
        # suite whose red does not block. Shipping one inside a change whose
        # thesis is "an unrequired gate protects nothing" would be the same
        # mistake, one level down.
        block = job_block(self.text, "mcp-doc-contract")
        for suite in (
            "scripts.tests.test_check_mcp_doc_contract",
            "scripts.tests.test_ci_gate_reachability",
            "scripts.tests.test_skill_copies_are_identical",
            "scripts.tests.test_ci_toolchain_pin",
        ):
            with self.subTest(suite=suite):
                self.assertIn(suite, block)

    def test_the_guard_is_invoked_in_strict_mode(self) -> None:
        invocations = guard_invocations(self.text, "check-mcp-doc-contract.py")
        self.assertTrue(invocations, "ci.yml never runs the MCP doc-contract guard")
        for line in invocations:
            with self.subTest(line=line):
                self.assertNotIn("--mode warn", line)
                self.assertNotIn("|| true", line)
                self.assertNotIn("continue-on-error", line)


class OpenApiDriftStepTests(unittest.TestCase):
    """The openapi-drift step must RUN the generator, and prove it did.

    `generate_openapi_spec_files` is cfg-gated on `openapi` + `prometheus`
    — the only features that move the published document — so under
    `--features openapi` it is an ordinary test (#2592). `cargo test`
    exits 0 when its filter matches nothing, so an invocation that reaches
    no test greens while the spec drifts. Two shapes do exactly that:
    passing `--ignored` (the test is ignored no longer, so the flag now
    filters it OUT) and renaming the function without updating the filter.
    The step is pinned against both: the exact-name filter and the
    run-summary assertion are what make the job's green mean "regenerated
    and compared", not "ran nothing".
    """

    def setUp(self) -> None:
        self.text = CI_WORKFLOW.read_text(encoding="utf-8")
        self.block = strip_comments(job_block(self.text, "openapi-drift"))

    def test_the_step_invokes_the_generator_by_its_exact_name(self) -> None:
        self.assertIn("tests::generate_openapi_spec_files -- --exact", self.block)

    def test_the_invocation_carries_no_ignored_flag(self) -> None:
        run_lines = [
            line
            for line in self.block.split("\n")
            if "generate_openapi_spec_files" in line
        ]
        self.assertTrue(run_lines, "the openapi-drift job names no generator test")
        for line in run_lines:
            with self.subTest(line=line):
                self.assertNotIn("--ignored", line)
                self.assertNotIn("--include-ignored", line)

    def test_the_step_fails_when_zero_tests_ran(self) -> None:
        # The proof the gate fired: the summary line cargo prints only when a
        # test actually ran. Dropping this grep puts the vacuous-green shape
        # back — a `cargo test` that matched nothing still exits 0.
        self.assertIn('grep -q "test result: ok. 1 passed"', self.block)

    def test_the_regen_pipe_cannot_swallow_a_test_failure(self) -> None:
        # `cargo test … | tee` under the default `bash -e` discards cargo's
        # exit status — the binary-size job's shipped shape, which this very
        # suite exists because of.
        self.assertIn("set -o pipefail", self.block)

    def test_the_committed_files_remain_the_comparator(self) -> None:
        self.assertIn(
            "git diff --exit-code docs/openapi.json docs/openapi.yaml", self.block
        )


class DisarmTests(unittest.TestCase):
    """Each disarm above, replayed on the REAL workflow text, must be RED."""

    def setUp(self) -> None:
        self.text = CI_WORKFLOW.read_text(encoding="utf-8")

    def _chain_line(self) -> str:
        line = '          [[ "${{ needs.mcp-doc-contract.result }}" == "success" ]] && \\'
        self.assertIn(line, self.text, "the chain line changed shape — update this test")
        return line

    def test_commenting_the_chain_line_out_is_detected(self) -> None:
        line = self._chain_line()
        broken = self.text.replace(line, "          # " + line.strip())
        self.assertIn("mcp-doc-contract", ci_success_needs(broken))
        self.assertNotIn("mcp-doc-contract", chain_checked_jobs(broken))

    def test_weakening_the_comparison_is_detected(self) -> None:
        line = self._chain_line()
        broken = self.text.replace(line, line.replace('== "success"', '!= "cancelled"'))
        weak = [c for c in chain_comparisons(broken) if c[1:] != ("==", "success")]
        self.assertEqual(weak, [("mcp-doc-contract", "!=", "cancelled")])

    def test_neutering_the_failure_branch_is_detected(self) -> None:
        broken = self.text.replace('|| { echo "❌ CI failed"; exit 1; }', "|| true")
        self.assertNotIn("exit 1", chain_failure_branch(broken))

    def test_continue_on_error_on_the_gate_job_is_detected(self) -> None:
        broken = self.text.replace(
            "  mcp-doc-contract:\n    name: MCP Doc Contract\n",
            "  mcp-doc-contract:\n    name: MCP Doc Contract\n    continue-on-error: true\n",
        )
        self.assertIn("continue-on-error", job_block(broken, "mcp-doc-contract"))

    def test_warn_mode_on_the_invocation_is_detected(self) -> None:
        invocation = guard_invocations(self.text, "check-mcp-doc-contract.py")[0]
        broken = self.text.replace(invocation, invocation + " --mode warn")
        self.assertIn(
            "--mode warn", guard_invocations(broken, "check-mcp-doc-contract.py")[0]
        )


if __name__ == "__main__":
    unittest.main()
