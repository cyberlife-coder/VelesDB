"""Contract for the jobs that run the Python integration suites.

`ci.yml` (`python-integrations`) runs them on the binding built from the
tree; the propagation guard (`integrations-python`,
`haystack-real-integration`) is the only place they run on the published
wheel the packages declare as their floor. All three install through one
owner, `scripts/run-integration-suite.py`, whose own contract — one
environment per package, one `pip install`, `pip check`, the binding
asserted before the suite — is in `test_run_integration_suite.py`.

What is pinned here is that the workflows really go through it: no job
installs an integration package itself (the five used to be installed one
after the other into one environment, where the last install replaced a
dependency under an earlier package), every package's suite runs, the five
are installed together once, and no job types a version of `velesdb`.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
WORKFLOWS = REPO / ".github" / "workflows"
GUARD = WORKFLOWS / "propagation-guard.yml"
CI = WORKFLOWS / "ci.yml"
PACKAGES = ("common", "langchain", "llamaindex", "haystack", "langgraph")
#: The packages that declare a framework, and so a floor of their own to test.
ADAPTERS = PACKAGES[1:]
RUNNER = "python scripts/run-integration-suite.py"
JOB_KEY = re.compile(r"^  [A-Za-z0-9_-]+:\n", re.M)
#: job -> (workflow, the binding its suites run on)
JOBS = {
    "integrations-python": (GUARD, "--binding floor"),
    "haystack-real-integration": (GUARD, "--binding floor"),
    "python-integrations": (CI, '--binding "$VELESDB_WHEEL"'),
}


def job_block(text: str, job: str) -> str:
    """The YAML block of one job, up to the next top-level job key."""
    start = text.index(f"\n  {job}:\n") + 1
    following = JOB_KEY.search(text, start + len(job) + 4)
    return text[start:] if following is None else text[start:following.start()]


def live(block: str) -> str:
    """BLOCK without its comment lines: a commented-out command runs nothing."""
    return "\n".join(line for line in block.splitlines() if not line.lstrip().startswith("#"))


class ParserControls(unittest.TestCase):
    SAMPLE = "\njobs:\n  first:\n    steps:\n      # pytest tests/\n      - run: echo one\n  second:\n    steps:\n      - run: echo two\n"

    def test_a_job_block_stops_at_the_next_job(self) -> None:
        self.assertIn("echo one", job_block(self.SAMPLE, "first"))
        self.assertNotIn("echo two", job_block(self.SAMPLE, "first"))

    def test_a_commented_command_is_not_live(self) -> None:
        self.assertNotIn("pytest", live(job_block(self.SAMPLE, "first")))


def job(name: str) -> str:
    return live(job_block(JOBS[name][0].read_text(encoding="utf-8"), name))


def runner_lines(block: str) -> "list[str]":
    return [line.strip().removeprefix("run: ") for line in block.splitlines() if RUNNER in line]


class NoJobInstallsAnIntegrationPackageItself(unittest.TestCase):
    def test_no_editable_install_of_an_integration_is_left_in_a_job(self) -> None:
        for name in JOBS:
            with self.subTest(job=name):
                self.assertIsNone(re.search(r"pip install[^\n]*-e", job(name)))
                self.assertNotIn("pip install -e", job(name))

    def test_no_job_runs_pytest_on_an_integration_outside_the_runner(self) -> None:
        for name in JOBS:
            with self.subTest(job=name):
                self.assertIsNone(re.search(r"pytest[^\n]*(integrations/|tests/)", job(name)))

    def test_no_job_types_a_version_of_velesdb(self) -> None:
        for name in JOBS:
            with self.subTest(job=name):
                self.assertIsNone(re.search(r"velesdb[>=]=\s*\d", job(name)))

    def test_every_runner_line_names_its_binding_and_its_environments(self) -> None:
        for name, (_, binding) in JOBS.items():
            with self.subTest(job=name):
                lines = runner_lines(job(name))
                self.assertTrue(lines)
                for line in lines:
                    self.assertIn(binding, line)
                    self.assertIn('--envs "$RUNNER_TEMP/integration-envs"', line)


class EverySuiteRunsInItsOwnEnvironment(unittest.TestCase):
    def test_each_package_runs_its_whole_suite_in_both_workflows(self) -> None:
        for name in ("integrations-python", "python-integrations"):
            lines = runner_lines(job(name))
            for package in PACKAGES:
                with self.subTest(job=name, package=package):
                    whole = [
                        line for line in lines
                        if line.startswith(f"{RUNNER} {package} ") and "--only" not in line and "--lowest" not in line
                    ]
                    self.assertEqual(len(whole), 1, lines)

    def test_the_five_packages_are_installed_together_once_per_workflow(self) -> None:
        for name in ("integrations-python", "python-integrations"):
            with self.subTest(job=name):
                together = [line for line in runner_lines(job(name)) if "--together" in line]
                self.assertEqual(len(together), 1)

    def test_the_haystack_job_runs_every_real_binding_file(self) -> None:
        lines = runner_lines(job("haystack-real-integration"))
        self.assertEqual(len(lines), 1)
        self.assertTrue(lines[0].startswith(f"{RUNNER} haystack "))
        self.assertIn("--only 'test_real_haystack_*.py'", lines[0])

    def test_every_adapter_runs_its_suite_at_its_lowest_declared_versions(self) -> None:
        """The floor leg: a declared lower bound is one the suite passed on.

        `langchain-core>=0.1.0` was declared while the adapter needed
        `Document.id`, and no job installed the lower bounds; the leg runs
        the whole suite with every framework pinned at its floor, on the
        floor wheel, through the owner script's `--lowest`."""
        lines = runner_lines(job("integrations-python"))
        for package in ADAPTERS:
            with self.subTest(package=package):
                legs = [line for line in lines if line.startswith(f"{RUNNER} {package} ") and "--lowest" in line]
                self.assertEqual(len(legs), 1, lines)
                self.assertNotIn("--only", legs[0])

    def test_the_tree_wheel_is_built_once_and_handed_to_every_environment(self) -> None:
        block = job("python-integrations")
        build = block.index("pip wheel ./crates/velesdb-python")
        self.assertIn("VELESDB_WHEEL=", block)
        self.assertLess(build, block.index(RUNNER))


if __name__ == "__main__":
    unittest.main()
