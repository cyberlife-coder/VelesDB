"""A guard's exit code is not piped away, every step that runs a script has
a checkout, and the TypeScript SDK is linted.

Collected by `test_ci_gate_reachability.py`, which imports the classes:
the file name keeps discovery from running them twice.
"""

from __future__ import annotations

import json
import re
import unittest

from scripts.tests.ci_gate_workflow import REPO_ROOT, WORKFLOW_DIR, invocations_piped_away, job_block, steps_running_scripts_without_checkout


class PipeDisarmParserTests(unittest.TestCase):
    """`invocations_piped_away` sees the shape that shipped, and only it.

    The fixture below is the Binary Size Gate step as it stood — the exact
    text under which `CI Success` went green on a `Binary size gate FAILED`.
    """

    #: The pre-fix step, verbatim in shape: pipe on a backslash continuation.
    SHIPPED = """jobs:
  binary-size:
    steps:
      - uses: actions/checkout@v7
      - name: Check binary sizes against ceilings
        run: |
          python scripts/check_binary_size.py --target-dir target/release \\
            | tee binary-size-report.txt
          cat binary-size-report.txt
"""

    def test_the_shipped_shape_is_detected(self) -> None:
        piped = invocations_piped_away(
            self.SHIPPED, "binary-size", "scripts/check_binary_size.py"
        )
        self.assertEqual(len(piped), 1, piped)
        self.assertIn("| tee", piped[0])

    def test_a_single_line_pipe_is_detected_too(self) -> None:
        """The continuation is what hid it, not what caused it."""
        text = self.SHIPPED.replace(" \\\n           ", "")
        self.assertTrue(
            invocations_piped_away(
                text, "binary-size", "scripts/check_binary_size.py"
            )
        )

    def test_set_o_pipefail_clears_it(self) -> None:
        text = self.SHIPPED.replace(
            "        run: |\n", "        run: |\n          set -o pipefail\n"
        )
        self.assertEqual(
            invocations_piped_away(
                text, "binary-size", "scripts/check_binary_size.py"
            ),
            [],
        )

    def test_set_euo_pipefail_clears_it(self) -> None:
        text = self.SHIPPED.replace(
            "        run: |\n", "        run: |\n          set -euo pipefail\n"
        )
        self.assertEqual(
            invocations_piped_away(
                text, "binary-size", "scripts/check_binary_size.py"
            ),
            [],
        )

    def test_an_explicit_bash_shell_clears_it(self) -> None:
        """GitHub runs `shell: bash` as `bash --noprofile --norc -eo pipefail`."""
        text = self.SHIPPED.replace(
            "        run: |\n", "        shell: bash\n        run: |\n"
        )
        self.assertEqual(
            invocations_piped_away(
                text, "binary-size", "scripts/check_binary_size.py"
            ),
            [],
        )

    def test_pipefail_in_a_neighbouring_step_does_not_cover_this_one(self) -> None:
        text = self.SHIPPED.replace(
            "      - uses: actions/checkout@v7\n",
            "      - name: Something else\n        run: |\n"
            "          set -o pipefail\n          echo hi\n",
        )
        self.assertTrue(
            invocations_piped_away(
                text, "binary-size", "scripts/check_binary_size.py"
            ),
            "one step's pipefail was read as cover for another's",
        )

    def test_a_guard_consuming_a_pipe_is_not_flagged(self) -> None:
        """On the right of a pipe the pipeline's status IS the guard's."""
        text = """jobs:
  lint:
    steps:
      - name: Check
        run: |
          git diff --name-only | xargs python3 scripts/check_binary_size.py
"""
        self.assertEqual(
            invocations_piped_away(text, "lint", "scripts/check_binary_size.py"), []
        )

    def test_a_boolean_or_is_not_read_as_a_pipe(self) -> None:
        text = """jobs:
  lint:
    steps:
      - name: Check
        run: |
          python3 scripts/check_binary_size.py || echo "over ceiling"
"""
        # `|| true` is DISARM_TOKENS' business; this parser must not double-report
        # every `||` as a pipe, or it would flag the `|| status=$?` that keeps
        # the real step's report reaching the run summary.
        self.assertEqual(
            invocations_piped_away(text, "lint", "scripts/check_binary_size.py"), []
        )

    def test_a_redirect_is_not_a_pipe(self) -> None:
        text = """jobs:
  lint:
    steps:
      - name: Check
        run: |
          python3 scripts/check_binary_size.py > report.txt
"""
        self.assertEqual(
            invocations_piped_away(text, "lint", "scripts/check_binary_size.py"), []
        )


class PipeDisarmRealWorkflowTests(unittest.TestCase):
    """The fix is in the tree, and the guard reads it as fixed."""

    def test_the_binary_size_step_sets_pipefail(self) -> None:
        text = (REPO_ROOT / ".github/workflows/binary-size.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn("set -o pipefail", text)

    def test_dropping_pipefail_from_the_real_workflow_is_detected(self) -> None:
        text = (REPO_ROOT / ".github/workflows/binary-size.yml").read_text(
            encoding="utf-8"
        )
        broken = text.replace("          set -o pipefail\n", "")
        self.assertNotEqual(broken, text, "the anchor moved; this test is stale")
        self.assertTrue(
            invocations_piped_away(
                broken, "binary-size", "scripts/check_binary_size.py"
            ),
            "removing `set -o pipefail` from the live workflow turns nothing red",
        )


class CheckoutReachabilityParserTests(unittest.TestCase):
    """`steps_running_scripts_without_checkout` sees the shape that shipped."""

    #: pr-governance.yml as it stood: guarded checkout, unguarded script step.
    SHIPPED = """jobs:
  governance:
    steps:
      - name: Checkout head branch
        if: ${{ github.event_name == 'pull_request' }}
        uses: actions/checkout@v7
        with:
          fetch-depth: 0
      - name: Reject AI attribution in tracked content
        run: |
          python3 scripts/check-ai-attribution.py --tree
"""

    def test_the_shipped_shape_is_detected(self) -> None:
        offenders = steps_running_scripts_without_checkout(self.SHIPPED, "governance")
        self.assertEqual(len(offenders), 1, offenders)
        self.assertIn("tracked content", offenders[0][0])

    def test_an_unconditional_checkout_clears_it(self) -> None:
        text = self.SHIPPED.replace(
            "        if: ${{ github.event_name == 'pull_request' }}\n", "", 1
        )
        self.assertEqual(
            steps_running_scripts_without_checkout(text, "governance"), []
        )

    def test_a_step_sharing_the_checkout_condition_is_not_flagged(self) -> None:
        """Both gated on the same event: the step never runs checkout-less."""
        text = self.SHIPPED.replace(
            "      - name: Reject AI attribution in tracked content\n        run: |",
            "      - name: Reject AI attribution in tracked content\n"
            "        if: ${{ github.event_name == 'pull_request' }}\n        run: |",
        )
        self.assertEqual(
            steps_running_scripts_without_checkout(text, "governance"), []
        )

    def conditioned(self, checkout: str, step: str) -> str:
        """SHIPPED with these two `if:` expressions, written bare."""
        text = self.SHIPPED.replace("${{ github.event_name == 'pull_request' }}", checkout)
        return text.replace(
            "      - name: Reject AI attribution in tracked content\n        run: |",
            f"      - name: Reject AI attribution in tracked content\n        if: {step}\n        run: |",
        )

    def test_a_step_that_narrows_the_checkout_condition_is_not_flagged(self) -> None:
        """One leg of a matrix: the step runs on fewer events than the checkout."""
        text = self.conditioned("needs.x.outputs.relevant == 'true'", "needs.x.outputs.relevant == 'true' && (matrix.leg == 'server')")
        self.assertEqual(steps_running_scripts_without_checkout(text, "governance"), [])

    def test_a_step_that_widens_the_checkout_condition_is_flagged(self) -> None:
        for step in (
            "needs.x.outputs.relevant == 'true' || always()",
            "needs.x.outputs.relevant == 'true' && (matrix.leg == 'server') || always()",
            "needs.x.outputs.relevant == 'true' && (matrix.leg == 'server' || always())",
            "(matrix.leg == 'server') && needs.x.outputs.relevant == 'true'",
            "needs.x.outputs.relevant == 'true' &&",
        ):
            with self.subTest(step=step):
                text = self.conditioned("needs.x.outputs.relevant == 'true'", step)
                self.assertEqual(len(steps_running_scripts_without_checkout(text, "governance")), 1)

    def test_a_step_running_no_script_is_not_flagged(self) -> None:
        text = self.SHIPPED.replace(
            "          python3 scripts/check-ai-attribution.py --tree", "          echo hi"
        )
        self.assertEqual(
            steps_running_scripts_without_checkout(text, "governance"), []
        )


class CheckoutReachabilityRealWorkflowTests(unittest.TestCase):
    """The fix is in the tree, and removing it is detected."""

    WORKFLOW = REPO_ROOT / ".github/workflows/pr-governance.yml"

    def test_the_governance_checkout_is_unconditional(self) -> None:
        text = self.WORKFLOW.read_text(encoding="utf-8")
        self.assertEqual(
            steps_running_scripts_without_checkout(text, "governance"), []
        )

    def test_re_guarding_the_checkout_is_detected(self) -> None:
        text = self.WORKFLOW.read_text(encoding="utf-8")
        broken = text.replace(
            "      - name: Checkout head branch\n        uses: actions/checkout@",
            "      - name: Checkout head branch\n"
            "        if: ${{ github.event_name == 'pull_request' }}\n"
            "        uses: actions/checkout@",
            1,
        )
        self.assertNotEqual(broken, text, "the anchor moved; this test is stale")
        self.assertTrue(
            steps_running_scripts_without_checkout(broken, "governance"),
            "re-guarding the checkout turns nothing red",
        )


PROPAGATION_GUARD = WORKFLOW_DIR / "propagation-guard.yml"
TS_SDK_PACKAGE = REPO_ROOT / "sdks" / "typescript" / "package.json"
TS_SDK_VITEST_CONFIG = REPO_ROOT / "sdks" / "typescript" / "vitest.config.ts"


def npm_scripts_run_by(workflow_text: str, job_name: str) -> set[str]:
    """The `npm run <script>` names a named job invokes.

    Scoped to one job so a step in a neighbouring job cannot stand in for a
    missing one here -- the failure this pins is a step absent from THIS job
    while three others run npm in the same file.
    """
    block = job_block(workflow_text, job_name)
    return set(re.findall(r"npm run ([A-Za-z0-9:_-]+)", block))


class TypeScriptSdkIsLintedTests(unittest.TestCase):
    """`npm run lint` is a step, and `lint` still means eslint.

    `git grep -n eslint .github/` finds nothing in this repository and always
    will: the workflow calls the package script, and the script calls eslint.
    Reading the absence of the word as an absence of the gate is what #2328
    reported -- correctly at the time it was written, since the SDK job ran
    only typecheck and vitest, so eslint, typescript-eslint and @types/node
    bumps were never exercised and a lint error merged green. #2282 added the
    step. Nothing pinned it, which is the half that outlives the fix: a step
    no test names can be dropped by the next person to tidy the job.

    Two assertions, because either alone is satisfiable without linting
    anything: the job must run the script, and the script must run eslint.
    `"lint": "echo ok"` passes the first and fails the second.
    """

    JOB = "typescript-sdk"

    def setUp(self) -> None:
        self.workflow = PROPAGATION_GUARD.read_text(encoding="utf-8")
        self.package = json.loads(TS_SDK_PACKAGE.read_text(encoding="utf-8"))

    def test_the_sdk_job_runs_the_lint_script(self) -> None:
        run = npm_scripts_run_by(self.workflow, self.JOB)
        self.assertTrue(
            run,
            f"no `npm run` found in `{self.JOB}` -- the job was renamed or the parser broke",
        )
        self.assertIn(
            "lint",
            run,
            "the TypeScript SDK job installs the SDK and never lints it, so an eslint "
            "or typescript-eslint bump is never exercised and a lint error merges green "
            f"(#2328). Steps found: {sorted(run)}",
        )

    def test_the_lint_script_still_runs_eslint(self) -> None:
        script = self.package.get("scripts", {}).get("lint", "")
        self.assertTrue(script, "sdks/typescript/package.json defines no `lint` script")
        self.assertIn(
            "eslint",
            script,
            f"`npm run lint` no longer runs eslint ({script!r}), so the workflow step "
            "above passes while nothing is linted",
        )

    def test_the_job_s_other_two_gates_are_named_here_too(self) -> None:
        """Typecheck and the vitest suite, equally unnamed by any test before.

        Not scope creep: all three sit in one job and none was pinned. They
        are asserted differently because the workflow spells them
        differently -- `npm run typecheck` against `npm test`, npm's builtin
        alias, which no `npm run` parser can see. A single parser that
        appeared to cover all three would be the illusion, not the coverage.
        """
        run = npm_scripts_run_by(self.workflow, self.JOB)
        self.assertLessEqual(
            {"typecheck", "lint", "test:coverage"}, run, f"steps found: {sorted(run)}"
        )

    def test_the_suite_runs_under_coverage_so_the_thresholds_bind(self) -> None:
        """`vitest.config.ts` declares per-file thresholds; only `--coverage` reads them.

        The job ran `npm test` (`vitest run`), so the thresholds were evaluated
        by nothing and three files drifted below them unseen (#2383). Three
        links, each droppable on its own: the job runs `test:coverage`, the
        script passes `--coverage`, and the config still declares thresholds.
        """
        self.assertIn("test:coverage", npm_scripts_run_by(self.workflow, self.JOB))
        script = self.package.get("scripts", {}).get("test:coverage", "")
        self.assertRegex(
            script,
            r"\bvitest run\b.*--coverage\b",
            f"`npm run test:coverage` no longer runs vitest under coverage ({script!r})",
        )
        self.assertRegex(
            TS_SDK_VITEST_CONFIG.read_text(encoding="utf-8"),
            re.compile(r"^\s*thresholds\s*:\s*\{", re.MULTILINE),
            "vitest.config.ts declares no `thresholds:` key, so running under "
            "coverage enforces nothing",
        )

    def test_the_lint_script_covers_the_tests_too(self) -> None:
        """`eslint src` left tests/ unlinted, 7 errors deep (#2364)."""
        targets = self.package.get("scripts", {}).get("lint", "").split()[1:]
        self.assertLessEqual({"src", "tests"}, set(targets), f"lint targets: {targets}")

    def test_the_typecheck_script_covers_the_tests_too(self) -> None:
        """`tsc --noEmit` reads tsconfig.json, which excludes tests/, and vitest
        transpiles with esbuild, which strips types without checking them -- so
        tests/ was linted but never type-checked, 141 errors deep (#2393). The
        fix compiles the suite under tsconfig.eslint.json; this pins both ends
        of that wiring: the script names the project, and the project still
        includes tests/."""
        script = self.package.get("scripts", {}).get("typecheck", "")
        self.assertIn(
            "tsconfig.eslint.json",
            script,
            f"`npm run typecheck` no longer compiles the project that covers "
            f"tests/ ({script!r}), so test files merge type-unsafe again",
        )
        project = json.loads(
            (TS_SDK_PACKAGE.parent / "tsconfig.eslint.json").read_text(encoding="utf-8")
        )
        include = project.get("include", [])
        self.assertTrue(
            any("tests" in entry for entry in include),
            f"tsconfig.eslint.json no longer includes tests/: {include}",
        )

    def test_the_parser_refuses_a_job_that_lost_the_step(self) -> None:
        """The positive control, on the shape this replaces."""
        without_lint = self.workflow.replace(
            "      - name: Lint\n"
            "        working-directory: sdks/typescript\n"
            "        run: npm run lint\n",
            "",
        )
        self.assertNotEqual(
            without_lint, self.workflow, "the Lint step was not found verbatim -- fixture drift"
        )
        self.assertNotIn("lint", npm_scripts_run_by(without_lint, self.JOB))
        self.assertIn("lint", npm_scripts_run_by(self.workflow, self.JOB))
