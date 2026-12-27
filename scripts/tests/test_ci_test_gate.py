"""Contract tests for the process wrappers used by the Node and WASM jobs."""

from __future__ import annotations

import subprocess
import contextlib
import io
import re
import tomllib
import unittest
from pathlib import Path
from unittest import mock

from scripts import ci_test_runner


class RunStagesTests(unittest.TestCase):
    def test_every_stage_runs_in_order(self) -> None:
        stages = (
            ci_test_runner.Stage("install", ("npm", "install")),
            ci_test_runner.Stage("build", ("npx", "napi", "build")),
            ci_test_runner.Stage("test", ("npm", "test")),
        )
        completed = subprocess.CompletedProcess([], 0)

        with mock.patch.object(
            ci_test_runner.subprocess, "run", return_value=completed
        ) as run, contextlib.redirect_stdout(io.StringIO()):
            result = ci_test_runner.run_stages(stages, Path("/fixture"))

        self.assertEqual(result, 0)
        self.assertEqual(
            [call.args[0] for call in run.call_args_list],
            [list(stage.command) for stage in stages],
        )
        self.assertTrue(all(call.kwargs["cwd"] == Path("/fixture") for call in run.call_args_list))

    def test_a_failed_stage_refuses_and_stops_the_pipeline(self) -> None:
        stages = (
            ci_test_runner.Stage("install", ("npm", "install")),
            ci_test_runner.Stage("build", ("npx", "napi", "build")),
            ci_test_runner.Stage("test", ("npm", "test")),
        )
        results = (
            subprocess.CompletedProcess([], 0),
            subprocess.CompletedProcess([], 9),
        )

        with mock.patch.object(
            ci_test_runner.subprocess, "run", side_effect=results
        ) as run, contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(
            io.StringIO()
        ):
            result = ci_test_runner.run_stages(stages, Path("/fixture"))

        self.assertEqual(result, 1)
        self.assertEqual(run.call_count, 2, "nothing may run after the refusing stage")

    def test_an_unstartable_tool_is_an_operational_error(self) -> None:
        stages = (ci_test_runner.Stage("test", ("missing-tool", "test")),)
        with mock.patch.object(
            ci_test_runner.subprocess, "run", side_effect=FileNotFoundError("missing")
        ), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(
            io.StringIO()
        ):
            self.assertEqual(ci_test_runner.run_stages(stages, Path("/fixture")), 2)


class CommandContractTests(unittest.TestCase):
    def test_linux_node_gate_keeps_the_workflow_sequence(self) -> None:
        self.assertEqual(
            ci_test_runner.node_stages("npm-x", "npx-x"),
            (
                ci_test_runner.Stage(
                    "Install Node dependencies",
                    ("npm-x", "install", "--no-audit", "--no-fund"),
                ),
                ci_test_runner.Stage(
                    "Build the napi addon",
                    ("npx-x", "napi", "build", "--platform"),
                ),
                ci_test_runner.Stage("Run the Node suites", ("npm-x", "test")),
            ),
        )

    def test_windows_node_gate_keeps_the_single_portable_spec(self) -> None:
        self.assertEqual(
            ci_test_runner.windows_node_stages("npm-x", "npx-x", "node-x")[-1],
            ci_test_runner.Stage(
                "Run the Windows Node suite",
                ("node-x", "--test", "__test__/index.spec.mjs"),
            ),
        )

    def test_wasm_gate_keeps_the_node_runner(self) -> None:
        self.assertEqual(
            ci_test_runner.wasm_stages("wasm-pack-x"),
            (
                ci_test_runner.Stage(
                    "Run wasm-bindgen tests under Node",
                    ("wasm-pack-x", "test", "--node", "crates/velesdb-wasm"),
                ),
            ),
        )


REPO = Path(__file__).resolve().parents[2]
CI_WORKFLOW = REPO / ".github" / "workflows" / "ci.yml"


def ci_job(text: str, name: str) -> str:
    """The body of top-level job `name` in a workflow, up to the next job."""
    start = re.search(rf"^  {re.escape(name)}:$", text, re.MULTILINE)
    if start is None:
        raise AssertionError(f"no `{name}:` job in the workflow")
    end = re.compile(r"^  [a-z0-9][a-z0-9-]*:$", re.MULTILINE).search(text, start.end())
    return text[start.end() : end.start() if end else len(text)]


def commands(text: str, job: str) -> str:
    """The lines of a job without its comments, each command on one line."""
    lines = [line for line in ci_job(text, job).splitlines() if not line.lstrip().startswith("#")]
    return " ".join(" ".join(lines).replace("\\", " ").split())


def ci_success_needs(text: str) -> list[str]:
    """The jobs the merge gate waits for."""
    match = re.search(r"^  ci-success:$.*?^    needs:\s*\[([^\]]*)\]", text, re.MULTILINE | re.DOTALL)
    if match is None:
        raise AssertionError("no `ci-success:` job with an inline `needs:` list")
    return [job.strip() for job in match.group(1).split(",") if job.strip()]


class WithRulesEveryBuildTests(unittest.TestCase):
    """The `WITH` value rules are tested on the builds without `persistence`.

    They were compiled only with that feature, so the browser's build of core
    accepted `WITH (mode = 'warp')`, and no CI job ran a test of a build
    without it: the host suite `velesql_with_rules_every_build` and the
    wasm-bindgen suite `velesql_with_rules_web` existed and ran nowhere a
    failure could block a merge.
    """

    HOST_STEP = (
        "cargo test -p velesdb-core --no-default-features "
        "--test velesql_with_rules_every_build"
    )

    def test_the_lint_job_tests_core_without_its_default_features(self) -> None:
        text = CI_WORKFLOW.read_text(encoding="utf-8")
        self.assertIn(f"run: {self.HOST_STEP}\n", ci_job(text, "lint"))
        self.assertTrue(
            (REPO / "crates" / "velesdb-core" / "tests" / "velesql_with_rules_every_build.rs").is_file()
        )

    def test_the_lint_job_compiles_the_tests_quality_deep_runs(self) -> None:
        # Quality Deep runs them without `persistence`, after the merge only.
        text = CI_WORKFLOW.read_text(encoding="utf-8")
        step = "cargo check -p velesdb-core --no-default-features --lib --tests"
        self.assertIn(f"run: {step}\n", ci_job(text, "lint"))
        deep = CI_WORKFLOW.with_name("quality-deep.yml").read_text(encoding="utf-8")
        self.assertIn("--no-default-features -p velesdb-core --lib", commands(deep, "miri"))
        self.assertIn(
            "careful test -p velesdb-core --no-default-features --lib --tests",
            commands(deep, "careful"),
        )

    def test_the_wasm_gate_reaches_every_web_suite(self) -> None:
        # `wasm-pack test` runs every test target of the crate unless the
        # stage filters them or the manifest stops discovering them.
        (stage,) = ci_test_runner.wasm_stages("wasm-pack")
        self.assertNotIn("--test", stage.command)
        manifest = tomllib.loads(
            (REPO / "crates" / "velesdb-wasm" / "Cargo.toml").read_text(encoding="utf-8")
        )
        self.assertIsNot(manifest.get("package", {}).get("autotests"), False)
        self.assertTrue(
            (REPO / "crates" / "velesdb-wasm" / "tests" / "velesql_with_rules_web.rs").is_file()
        )
        text = CI_WORKFLOW.read_text(encoding="utf-8")
        self.assertIn(
            "run: python3 scripts/run-wasm-bindgen-tests.py --root .", ci_job(text, "wasm-check")
        )

    def test_both_jobs_block_the_merge(self) -> None:
        needs = ci_success_needs(CI_WORKFLOW.read_text(encoding="utf-8"))
        self.assertIn("lint", needs)
        self.assertIn("wasm-check", needs)

    def test_the_job_reader_stops_at_the_next_job(self) -> None:
        text = "jobs:\n  lint:\n    run: a\n  wasm-check:\n    run: b\n"
        self.assertEqual(ci_job(text, "lint"), "\n    run: a\n")
        self.assertEqual(ci_job(text, "wasm-check"), "\n    run: b\n")


if __name__ == "__main__":
    unittest.main()
