"""Every script parses with the oldest Python the repository runs its tooling on.

The CI pins its interpreters in the workflows: the oldest `python-version`
of a job that runs a script of `scripts/` is the floor a script must parse
on (3.11 today: `propagation-guard.yml` runs `check-doc-contract.sh`, which
runs the docs freshness guard, on 3.11, and a release manager on Debian 12
runs the bumper on it). Each job of a workflow is read on its own: every
`python-version` it sets, as a scalar (quoted or not), a block scalar (`|`,
one version a line) or a flow list (`['3.10', '3.12']`, a matrix), counts
when the job names a path under the root's `scripts/`. A job that runs no
script sets no floor: `release.yml` builds its wheels for 3.10 with
maturin, and no script of `scripts/` runs there. Not read: a version
spelled through an expression (`${{ matrix.python }}`, the matrix itself is
read) or one a composite action sets up. Review r11 L3 found `check-doc-freshness.py` reusing the
f-string's own quotes inside a replacement field, which only Python 3.12
parses (PEP 701): the guard, and the bumper and the stamp guard that load
it, failed to start on 3.11 while every job on 3.12 stayed green.

`ast.parse(..., feature_version=...)` does not reject that form, so the
check runs a real interpreter of the floor: `VELES_TOOLING_PYTHON` when it is
set, else `python3.X` on the PATH, else the runner's tool cache, else one
`uv` already has (never downloaded). With none of them, the test is skipped,
and says which version it looked for.
"""

from __future__ import annotations

import glob
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
VERSION = r"""["']?(\d+)\.(\d+)["']?"""
KEY = r"(?m)^(?P<indent>[ \t]*)(?:-[ \t]+)?python-version:[ \t]*"
#: A `python-version` as a scalar, a block scalar (its more-indented lines),
#: or a flow list.
PYTHON_VERSION_RE = re.compile(
    KEY + r"(?:" + VERSION + r"[ \t]*(?:#[^\n]*)?$"
    r"|[|>][+-]?[ \t]*(?:#[^\n]*)?\n(?P<block>(?:(?P=indent)[ \t]+[^\n]*\n?)+)"
    r"|\[(?P<flow>[^\]\n]*)\])"
)
#: A path under the root's `scripts/` that a job runs.
RUNS_A_SCRIPT_RE = re.compile(r"(?<![\w./-])(?:\./)?scripts/[\w./-]+")
PARSE_ALL = (
    "import ast, sys\n"
    "bad = []\n"
    "for name in sys.argv[1:]:\n"
    "    try:\n"
    "        with open(name, encoding='utf-8') as handle:\n"
    "            ast.parse(handle.read(), name)\n"
    "    except SyntaxError as error:\n"
    "        bad.append(f'{name}:{error.lineno}: {error.msg}')\n"
    "print('\\n'.join(bad))\n"
)


def workflow_jobs(text: str) -> "list[str]":
    """The text of each job of a workflow: from its key under `jobs:` to the next."""
    jobs = re.search(r"(?m)^jobs:[ \t]*(?:#[^\n]*)?$", text)
    first = re.search(r"(?m)^([ \t]+)[\w-]+:[ \t]*(?:#[^\n]*)?$", text[jobs.end() :]) if jobs else None
    if not first:
        return []
    key_re = re.compile(r"(?m)^" + re.escape(first.group(1)) + r"[\w-]+:[ \t]*(?:#[^\n]*)?$")
    keys = list(key_re.finditer(text, jobs.end()))
    return [text[key.start() : (keys[i + 1].start() if i + 1 < len(keys) else len(text))] for i, key in enumerate(keys)]


def job_versions(job: str) -> "list[tuple[int, int]]":
    """Every `python-version` a job sets: scalar, block scalar or flow list."""
    found = []
    for m in PYTHON_VERSION_RE.finditer(job):
        pairs = [m.group(2, 3)] if m.group(2) else re.findall(VERSION, m.group("block") or m.group("flow") or "")
        found += [(int(major), int(minor)) for major, minor in pairs]
    return found


def declared_floor(root: Path = REPO) -> "tuple[int, int]":
    """The oldest `python-version` a job of a workflow of `root` that runs a script of `scripts/` sets up."""
    found = [
        version
        for workflow in sorted((root / ".github" / "workflows").glob("*.yml"))
        for job in workflow_jobs(workflow.read_text(encoding="utf-8"))
        if RUNS_A_SCRIPT_RE.search(job)
        for version in job_versions(job)
    ]
    if not found:
        raise AssertionError("no workflow job that runs a script declares a python-version")
    return min(found)


def _version_of(program: str) -> "tuple[int, int] | None":
    try:
        done = subprocess.run([program, "-c", "import sys; print(*sys.version_info[:2])"], capture_output=True, text=True, timeout=60)
    except OSError:
        return None
    parts = done.stdout.split()
    return (int(parts[0]), int(parts[1])) if done.returncode == 0 and len(parts) == 2 else None


def _uv_python(floor: "tuple[int, int]") -> "str | None":
    uv = shutil.which("uv")
    if uv is None:
        return None
    env = {**os.environ, "UV_PYTHON_DOWNLOADS": "never"}
    done = subprocess.run([uv, "python", "find", "%d.%d" % floor], capture_output=True, text=True, env=env, timeout=60)
    return done.stdout.strip() or None if done.returncode == 0 else None


def floor_interpreter(floor: "tuple[int, int]") -> "str | None":
    """A Python of exactly the floor's minor version, from the first place that has one."""
    cache = os.environ.get("RUNNER_TOOL_CACHE", "")
    candidates = [
        os.environ.get("VELES_TOOLING_PYTHON"),
        shutil.which("python%d.%d" % floor),
        *sorted(glob.glob(os.path.join(cache, "Python", "%d.%d.*" % floor, "x64", "bin", "python3")) if cache else []),
    ]
    for program in candidates:
        if program and _version_of(program) == floor:
            return program
    program = _uv_python(floor)
    return program if program and _version_of(program) == floor else None


def tracked_scripts(root: Path = REPO) -> "list[str]":
    done = subprocess.run(["git", "-C", str(root), "ls-files", "-z", "scripts/*.py", "scripts/**/*.py"], capture_output=True, check=True)
    return sorted({name for name in os.fsdecode(done.stdout).split("\0") if name})


class ToolingPythonFloorTests(unittest.TestCase):
    def test_the_floor_is_read_from_the_workflows(self):
        self.assertLessEqual(declared_floor(), (3, 11))

    def test_the_floor_is_the_oldest_python_that_runs_a_script(self):
        # release.yml's wheel job sets up 3.10 in a block scalar for maturin;
        # it runs no script of scripts/, so it is no floor (review r12 N3).
        self.assertEqual(declared_floor(), (3, 11))

    def test_every_form_of_python_version_is_read_in_a_job_that_runs_a_script(self):
        workflow = (
            "name: x\non: push\njobs:\n"
            "  wheels:\n    runs-on: ubuntu-latest\n    steps:\n"
            "      - uses: actions/setup-python@v5\n        with:\n          python-version: |\n            3.8\n            3.12\n"
            "      - run: maturin build\n"
            "  guards:\n    runs-on: ubuntu-latest\n    strategy:\n      matrix:\n        python-version: ['3.10', \"3.12\"]\n"
            "    steps:\n      - uses: actions/setup-python@v5\n        with:\n          python-version: |\n            3.9\n            3.13\n"
            "      - run: python scripts/check-doc-freshness.py\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".github" / "workflows").mkdir(parents=True)
            (root / ".github" / "workflows" / "ci.yml").write_text(workflow, encoding="utf-8")
            self.assertEqual(declared_floor(root), (3, 9))
            (root / ".github" / "workflows" / "ci.yml").write_text(workflow.replace("3.9\n", ""), encoding="utf-8")
            self.assertEqual(declared_floor(root), (3, 10))

    def test_the_docstring_says_what_it_reads(self):
        doc = " ".join(__doc__.split())
        self.assertIn("a block scalar", doc)
        self.assertIn("runs no script", doc)

    def test_every_script_parses_on_the_floor(self):
        floor = declared_floor()
        program = floor_interpreter(floor)
        if program is None:
            self.skipTest("no Python %d.%d found (VELES_TOOLING_PYTHON, PATH, RUNNER_TOOL_CACHE, uv)" % floor)
        scripts = tracked_scripts()
        self.assertTrue(scripts)
        done = subprocess.run([program, "-c", PARSE_ALL, *scripts], capture_output=True, text=True, cwd=REPO, timeout=300)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout.strip(), "", "scripts that Python %d.%d cannot parse:\n%s" % (*floor, done.stdout))


if __name__ == "__main__":
    unittest.main()
