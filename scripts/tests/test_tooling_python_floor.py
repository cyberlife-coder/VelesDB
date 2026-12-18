"""Every script parses with the oldest Python the repository runs its tooling on.

The CI pins its interpreters in the workflows: the oldest `python-version`
there is the floor a script must parse on (3.11 today:
`propagation-guard.yml` runs `check-doc-contract.sh`, which runs the docs
freshness guard, on 3.11, and a release manager on Debian 12 runs the
bumper on it). Review r11 L3 found `check-doc-freshness.py` reusing the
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
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PYTHON_VERSION_RE = re.compile(r"""(?m)^\s*python-version:\s*["']?(\d+)\.(\d+)["']?\s*$""")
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


def declared_floor(root: Path = REPO) -> "tuple[int, int]":
    """The oldest `python-version` any workflow of `root` sets up."""
    found = [
        (int(major), int(minor))
        for workflow in sorted((root / ".github" / "workflows").glob("*.yml"))
        for major, minor in PYTHON_VERSION_RE.findall(workflow.read_text(encoding="utf-8"))
    ]
    if not found:
        raise AssertionError("no workflow declares a python-version")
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
