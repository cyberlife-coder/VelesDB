"""Contract for the two Python-integration jobs of the propagation guard.

`ci.yml` runs the integration suites on the binding built from the tree.
These two jobs are the only place they run on the published wheel the
packages declare as their floor (`velesdb>=X.Y.Z`), so what is pinned here
is that they really do: the floor is read from the declaration, not typed
into the workflow; it is installed before anything that would resolve
`velesdb>=` to the newest release; it is asserted before the first suite;
and every suite runs whole, the real-binding Haystack files included.
"""

from __future__ import annotations

import re
import subprocess
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
WORKFLOW = REPO / ".github" / "workflows" / "propagation-guard.yml"
COMMON_PYPROJECT = REPO / "integrations" / "common" / "pyproject.toml"
PACKAGES = ("common", "langchain", "llamaindex", "haystack", "langgraph")
JOB_KEY = re.compile(r"^  [A-Za-z0-9_-]+:\n", re.M)


def job_block(text: str, job: str) -> str:
    """The YAML block of one job, up to the next top-level job key."""
    start = text.index(f"\n  {job}:\n") + 1
    following = JOB_KEY.search(text, start + len(job) + 4)
    return text[start:] if following is None else text[start:following.start()]


def live(block: str) -> str:
    """BLOCK without its comment lines: a commented-out command runs nothing."""
    return "\n".join(line for line in block.splitlines() if not line.lstrip().startswith("#"))


def floor_command(block: str) -> str:
    """The shell line of BLOCK that assigns `floor`."""
    lines = [line.strip() for line in block.splitlines() if line.strip().startswith('floor="$(')]
    if len(lines) != 1:
        raise AssertionError(f"expected one `floor=\"$(...)\"` line, found {lines}")
    return lines[0]


def declared_floor() -> str:
    match = re.search(r'^\s*"velesdb>=(\d+\.\d+\.\d+)",?\s*$', COMMON_PYPROJECT.read_text(encoding="utf-8"), re.M)
    assert match is not None
    return match.group(1)


class ParserControls(unittest.TestCase):
    SAMPLE = "\njobs:\n  first:\n    steps:\n      # pytest tests/\n      - run: echo one\n  second:\n    steps:\n      - run: echo two\n"

    def test_a_job_block_stops_at_the_next_job(self) -> None:
        self.assertIn("echo one", job_block(self.SAMPLE, "first"))
        self.assertNotIn("echo two", job_block(self.SAMPLE, "first"))

    def test_a_commented_command_is_not_live(self) -> None:
        self.assertNotIn("pytest", live(job_block(self.SAMPLE, "first")))


class TheFloorIsReadFromItsDeclaration(unittest.TestCase):
    def setUp(self) -> None:
        self.text = WORKFLOW.read_text(encoding="utf-8")

    def run_floor(self, job: str, cwd: Path) -> "subprocess.CompletedProcess[str]":
        command = floor_command(live(job_block(self.text, job)))
        return subprocess.run(
            ["bash", "-euo", "pipefail", "-c", f'{command}; printf "%s" "$floor"'],
            cwd=cwd, capture_output=True, text=True, check=False,
        )

    def test_each_job_reads_exactly_the_declared_floor(self) -> None:
        cwd = {"integrations-python": REPO, "haystack-real-integration": REPO / "integrations" / "haystack"}
        for job, directory in cwd.items():
            with self.subTest(job=job):
                result = self.run_floor(job, directory)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, declared_floor())

    def test_no_job_types_a_version_of_velesdb(self) -> None:
        for job in ("integrations-python", "haystack-real-integration"):
            with self.subTest(job=job):
                block = live(job_block(self.text, job))
                self.assertIsNone(re.search(r"velesdb[>=]=\s*\d", block))
                self.assertIn('pip install "velesdb==$floor"', block)
                self.assertIn('test -n "$floor"', block)


class TheSuitesRunOnTheFloor(unittest.TestCase):
    def setUp(self) -> None:
        text = WORKFLOW.read_text(encoding="utf-8")
        self.job = live(job_block(text, "integrations-python"))
        self.haystack = live(job_block(text, "haystack-real-integration"))

    def test_the_floor_is_installed_before_any_package_that_depends_on_it(self) -> None:
        for block in (self.job, self.haystack):
            self.assertLess(
                block.index('pip install "velesdb==$floor"'),
                block.index("pip install -e"),
                "an editable install resolves `velesdb>=` to the newest release first",
            )

    def test_the_installed_version_is_asserted_before_the_first_suite(self) -> None:
        for block in (self.job, self.haystack):
            assertion = block.index('version("velesdb")')
            self.assertLess(block.rindex("pip install"), assertion, "an install after the check can replace the wheel")
            self.assertLess(assertion, block.index("pytest "))

    def test_common_is_installed_with_its_rest_extra(self) -> None:
        """`requests` is that extra; the REST-traversal tests skip without it."""
        self.assertIn('pip install -e "integrations/common[rest]"', self.job)

    def test_every_package_runs_its_whole_suite(self) -> None:
        for package in PACKAGES:
            with self.subTest(package=package):
                self.assertIn(f"python -m pytest integrations/{package}/tests/ ", self.job)

    def test_the_haystack_job_runs_every_real_binding_file(self) -> None:
        self.assertIn("pytest tests/test_real_haystack_*.py", self.haystack)
        self.assertNotIn("test_real_haystack_integration.py", self.haystack)


if __name__ == "__main__":
    unittest.main()
