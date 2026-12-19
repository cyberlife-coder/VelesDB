"""Each interpreter is read with its own option table.

bash, sh and dash, zsh, python and node each have a table of the options
verified against that interpreter (`agent_hooks_commands.SHELLS` and the
python and node tables): what a letter means in one shell it may not mean
in another. In zsh `-O`/`+O` is a flag (CORRECT_ALL), not bash's `shopt`
name, so `zsh -O ~/mine.zsh <tree>/x.sh` runs only `~/mine.zsh`, and `-b`
ends the options. A long option is bash's alone, and only before its short
ones. A valued option takes only a word the interpreter accepts (`-o
pipefail` in bash and zsh, not in dash; node refuses `--` as a value).
dash's `-l` is not known: a login shell reads the profile files first,
which can stop it before the script (`-lu`). Anything else is not ours.

The pinned rules hold without any interpreter. The differential runs every
generated form through the interpreters installed here — bash, sh, dash,
zsh, python3, node, each skipped with its reason when absent — and checks
that a command named ours runs the tree's file.
"""

from __future__ import annotations

import os
import shutil
import string
import subprocess
import sys
import unittest
from pathlib import Path

from scripts.tests.test_sync_agent_hooks_rollback import _Run

T = "~/.codex/hooks/velesdb-memory"

#: Each rule, ours or not; `{T}` is the tree, `{U}` the user's directory.
PINNED = {
    # zsh: -O/+O is a flag, -b ends the options, no long option, its own -o names.
    "zsh -O {T}/t.sh": True, "zsh +O {T}/t.sh": True, "zsh -eO {T}/t.sh": True,
    "zsh -O {U}/u.sh {T}/t.sh": False, "zsh +O {U}/u.sh {T}/t.sh": False, "zsh -eO {U}/u.sh {T}/t.sh": False,
    "zsh -b {T}/t.sh": False, "zsh -b -x {T}/t.sh": False, "zsh +b -x {T}/t.sh": False,
    "zsh --norc {T}/t.sh": False, "zsh --login {T}/t.sh": False, "zsh --rcfile {U}/u.sh {T}/t.sh": False,
    "zsh -o pipefail {T}/t.sh": True, "zsh -o noclobber {T}/t.sh": False, "zsh -o {U}/u.sh {T}/t.sh": False,
    "zsh -C {T}/t.sh": False, "zsh -e {T}/t.sh": True, "zsh -ec '{T}/t.sh'": True, "zsh -s {T}/t.sh": False,
    "zsh -- {T}/t.sh": True,
    # bash: -O takes a shopt name it knows; long options before the short ones.
    "bash -O extglob {T}/t.sh": True, "bash -O {U}/u.sh {T}/t.sh": False, "bash +O {U}/u.sh {T}/t.sh": False,
    "bash -o {U}/u.sh {T}/t.sh": False, "bash -o bogus {T}/t.sh": False, "bash -e --login {T}/t.sh": False,
    "bash --login -e {T}/t.sh": True, "bash --rcfile={U}/u.sh {T}/t.sh": False,
    # sh and dash: dash's letters, not -l (a login shell's profile can stop it: -lu), no long option, no pipefail.
    "sh -o pipefail {T}/t.sh": False, "sh -o errexit {T}/t.sh": True, "sh --login {T}/t.sh": False,
    "sh -h {T}/t.sh": False, "sh -O extglob {T}/t.sh": False, "sh -ec '{T}/t.sh'": True,
    "dash -e {T}/t.sh": True, "dash -c '{T}/t.sh'": True, "dash -k {T}/t.sh": False,
    "sh -lu {T}/t.sh": False, "dash -l {T}/t.sh": False, "dash -lo nounset {T}/t.sh": False,
    # an empty command string runs nothing, and the script after it is its $0.
    "bash -c '' {T}/t.sh": False, "sh -c '' {T}/t.sh": False, "zsh -c '' {T}/t.sh": False,
    # node: an option that takes a value refuses `--` as it, and runs nothing.
    "node -r -- {T}/t.js": False, "node --require -- {T}/t.js": False, "node --env-file -- {T}/t.js": False,
    "node -C -- {T}/t.js": False, "node --no-warnings -- {T}/t.js": True,
    # python: -x skips the script's first line; a long option takes a value it accepts.
    "python3 -x {T}/t.py": False, "python3 --check-hash-based-pycs {U}/u.py {T}/t.py": False,
    "python3 --check-hash-based-pycs always {T}/t.py": True,
}


def _shell_forms(shell: str) -> "list[str]":
    forms = []
    for letter in string.ascii_letters + string.digits:
        for sign in "-+":
            forms += [f"{shell} {sign}{letter} {{U}}/u.sh {{T}}/t.sh", f"{shell} {sign}{letter} {{T}}/t.sh",
                      f"{shell} {sign}e{letter} {{U}}/u.sh {{T}}/t.sh", f"{shell} {sign}{letter}e {{U}}/u.sh {{T}}/t.sh",
                      f"{shell} {sign}{letter} -x {{T}}/t.sh"]
    for name in ("--login", "--noprofile", "--norc", "--posix", "--noediting", "--verbose", "--rcfile",
                 "--init-file", "--help", "--version", "--debugger", "--restricted"):
        forms += [f"{shell} {name} {{U}}/u.sh {{T}}/t.sh", f"{shell} {name} {{T}}/t.sh",
                  f"{shell} {name}={{U}}/u.sh {{T}}/t.sh", f"{shell} -e {name} {{T}}/t.sh"]
    for name in ("pipefail", "errexit", "noclobber", "posix", "noexec", "extglob", "bogus", "{U}/u.sh"):
        forms += [f"{shell} {sign}{letter} {name} {{T}}/t.sh" for sign in "-+" for letter in "oO"]
    forms += [f"{shell} -{pair} {{T}}/t.sh" for pair in ("lu", "ul", "lx", "xl", "ux", "xu")]
    return forms + [f"{shell} -- {{T}}/t.sh", f"{shell} - {{T}}/t.sh", f"{shell} -c {{T}}/t.sh",
                    f"{shell} -ec {{T}}/t.sh", f"{shell} -c -e {{T}}/t.sh", f"{shell} -- -e {{T}}/t.sh",
                    f"{shell} -c '' {{T}}/t.sh", f"{shell} -lo nounset {{T}}/t.sh"]


def _python_forms() -> "list[str]":
    forms = []
    for letter in string.ascii_letters + string.digits:
        forms += [f"python3 -{letter} {{U}}/u.py {{T}}/t.py", f"python3 -{letter} {{T}}/t.py",
                  f"python3 -E{letter} {{U}}/u.py {{T}}/t.py", f"python3 -{letter}E {{U}}/u.py {{T}}/t.py"]
    for name in ("--check-hash-based-pycs", "--help", "--version"):
        forms += [f"python3 {name} {{U}}/u.py {{T}}/t.py", f"python3 {name} always {{T}}/t.py"]
    return forms + ["python3 -- {T}/t.py", "python3 - {T}/t.py", "python3 -W ignore -- {T}/t.py",
                    "python3 -X dev {T}/t.py", "python3 -X{U}/u.py {T}/t.py", "python3 -W -E {T}/t.py"]


def _node_forms() -> "list[str]":
    forms = []
    for name in ("-r", "--require", "--import", "--loader", "--title", "--env-file", "--redirect-warnings", "-C",
                 "--no-warnings", "--enable-source-maps", "--inspect", "-e", "-p", "-c", "-i", "-v", "-h"):
        forms += [f"node {name} {{U}}/u.js {{T}}/t.js", f"node {name} {{T}}/t.js", f"node {name}={{U}}/u.js {{T}}/t.js",
                  f"node {name} -- {{T}}/t.js"]
    return forms + ["node -- {T}/t.js", "node - {T}/t.js", "node --no-warnings -- {T}/t.js"]


FORMS = {
    **{shell: _shell_forms(shell) for shell in ("bash", "sh", "dash", "zsh")},
    "python3": _python_forms(),
    "node": _node_forms(),
}


class _Interpreters(_Run):
    def ours(self, command: str) -> bool:
        return sys.modules["agent_hooks_registry"].is_ours({"command": command}, "codex")

    def fill(self, form: str) -> str:
        return form.format(T=T, U=self.home / "user")

    def files(self) -> None:
        self.log = self.home / "log"
        for directory, name in ((self.tree, "t"), (self.home / "user", "u")):
            directory.mkdir(parents=True, exist_ok=True)
            (directory / f"{name}.sh").write_text(f"echo {name} >> {self.log}\n", encoding="utf-8")
            (directory / f"{name}.py").write_text(f"open({str(self.log)!r}, 'a').write('{name}\\n')\n", encoding="utf-8")
            (directory / f"{name}.js").write_text(
                f"require('fs').appendFileSync({str(self.log)!r}, '{name}\\n')\n", encoding="utf-8"
            )
            os.chmod(directory / f"{name}.sh", 0o755)

    def ran(self, command: str) -> "set[str]":
        """What COMMAND runs for real: `t` (the tree's file), `u` (the user's)."""
        self.log.unlink(missing_ok=True)
        try:
            subprocess.run(["bash", "-c", command], stdin=subprocess.DEVNULL, capture_output=True, cwd=self.home,
                           env=dict(os.environ, HOME=str(self.home)), timeout=10, check=False)
        except subprocess.TimeoutExpired:
            return {"timeout"}
        return set(self.log.read_text(encoding="utf-8").split()) if self.log.exists() else set()


def _installed(test: unittest.TestCase, interpreter: str) -> None:
    if shutil.which(interpreter) is None:
        test.skipTest(f"{interpreter} is not installed here: its forms are pinned by the table test only")


class EachInterpreterHasItsOwnTable(_Interpreters):
    def test_every_pinned_rule(self) -> None:
        for form, ours in PINNED.items():
            with self.subTest(form=form):
                self.assertEqual(self.ours(self.fill(form)), ours)

    def test_a_pinned_rule_said_ours_runs_the_tree_s_file_where_the_interpreter_is_installed(self) -> None:
        self.files()
        for form, ours in PINNED.items():
            with self.subTest(form=form):
                _installed(self, form.split()[0])
                if ours:
                    self.assertIn("t", self.ran(self.fill(form)))


class ADifferentialAgainstTheRealInterpreters(_Interpreters):
    def test_a_form_named_ours_runs_the_tree_s_file(self) -> None:
        self.files()
        for interpreter, forms in FORMS.items():
            with self.subTest(interpreter=interpreter):
                _installed(self, interpreter)
                ours = [self.fill(form) for form in dict.fromkeys(forms) if self.ours(self.fill(form))]
                wrong = [(command, sorted(ran)) for command in ours if "t" not in (ran := self.ran(command))]
                self.assertEqual(wrong, [], "named ours, and the tree's file did not run")
                self.assertGreater(len(ours), 3, "some forms are ours: the check is not vacuous")


class CIRunsTheDifferentialUnderEveryShell(unittest.TestCase):
    """The guard job installs zsh before it runs the suites, so the zsh
    differential runs in CI instead of being skipped there."""

    def test_the_script_gates_job_installs_zsh_before_the_suites(self) -> None:
        import yaml

        workflow = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "gate-contracts.yml"
        steps = yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]["script-gates"]["steps"]
        runs = [step.get("run", "") for step in steps]
        installs = [index for index, run in enumerate(runs) if "apt-get install" in run and " zsh" in run]
        suites = [index for index, run in enumerate(runs) if "unittest discover -s scripts/tests" in run]
        self.assertTrue(installs, "no step installs zsh")
        self.assertTrue(suites and installs[0] < suites[0], "zsh is installed after the suites run")


if __name__ == "__main__":
    unittest.main()
