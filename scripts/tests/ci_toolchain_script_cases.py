"""The toolchain guard on the scripts a step runs, the `if:` it runs under,
and the arms of a `case`.

Collected by `test_ci_toolchain_pin.py`, which imports the classes: the
file name keeps discovery from running them twice.
"""

from __future__ import annotations

import ast
import json
import tempfile
import unittest

from pathlib import Path
from unittest import mock

from scripts.tests.ci_toolchain_workflow import AUTO_INSTALL_PAST_TOP_LEVEL, REPO_ROOT, SCRIPTS_THAT_ONLY_NAME_A_TOOL, SCRIPT_TOOL_RE, WORKFLOW_DIR, toolchain_file
from scripts.tests.ci_toolchain_shell import script_builds
from scripts.tests.ci_toolchain_walk import findings
from scripts.tests.ci_toolchain_fixture import CHECKOUT, INSTALL_STEP, ONE_JOB, _has


REACHES_THE_FILE = "reaches cargo before rust-toolchain.toml's toolchain is installed"
CANNOT_READ = "which the guard cannot read"
# Round 6: a synthetic repository whose scripts reach cargo directly, through another
# script, or not at all.
SCRIPTS = {
    "scripts/gates.sh": "#!/usr/bin/env bash\ncargo test -p velesdb-core\n",
    "scripts/outer.py": "import subprocess\nsubprocess.run(['bash', 'scripts/gates.sh'], check=True)\n",
    "scripts/lint.py": "print('no build here')\n",
}
SCRIPT_FORMS = ("bash scripts/gates.sh", "sh scripts/gates.sh", "./scripts/gates.sh", "python3 -B scripts/outer.py",
                "cd scripts && ./gates.sh", "FOO=1 bash scripts/gates.sh", "env FOO=1 bash scripts/gates.sh",
                "python3 -m scripts.outer")


def _in_repository(steps: str, files: dict[str, str] | None = None) -> list[str]:
    """Findings for one job over a repository holding `files`."""
    with tempfile.TemporaryDirectory() as tmp:
        for path, text in (SCRIPTS if files is None else files).items():
            (Path(tmp) / path).parent.mkdir(parents=True, exist_ok=True)
            (Path(tmp) / path).write_text(text, encoding="utf-8")
        return findings(ONE_JOB + CHECKOUT + steps, "1.90", Path(tmp))


def _real_variant(workflow: str, old: str, new: str) -> list[str]:
    text = (WORKFLOW_DIR / workflow).read_text(encoding="utf-8")
    if old not in text:
        raise ValueError(f"not in {workflow}: {old!r}")
    return findings(text.replace(old, new), toolchain_file()[0])


class ScriptAndConditionTests(unittest.TestCase):
    """Round 6: a script that reaches cargo is a build; a conditional install covers only its condition."""

    def test_a_step_running_a_script_that_reaches_cargo_is_a_build(self) -> None:
        for form in SCRIPT_FORMS:
            with self.subTest(form=form):
                self.assertTrue(_has(_in_repository(f"      - run: {form}\n"), f"j: step 1 {REACHES_THE_FILE}"))
                self.assertEqual([], _in_repository(INSTALL_STEP + f"      - run: {form}\n"))

    def test_building_a_wheel_from_a_crate_is_a_build_like_installing_it(self) -> None:
        """`pip wheel ./crates/...` runs the same PEP 517 build as
        `pip install ./crates/...`: Python Integrations builds one wheel and
        hands it to every environment."""
        for verb in ("install", "wheel"):
            with self.subTest(verb=verb):
                step = f"      - run: pip {verb} ./crates/velesdb-python --no-deps\n"
                self.assertTrue(_has(_in_repository(step), f"j: step 1 {REACHES_THE_FILE}"))
                self.assertEqual([], _in_repository(INSTALL_STEP + step))

    def test_a_script_that_reaches_no_tool_is_not_a_build(self) -> None:
        self.assertEqual([], _in_repository("      - run: python3 scripts/lint.py\n"))

    def test_a_script_named_outside_the_repository_is_not_followed(self) -> None:
        """A name that climbs out of the repository is no file of it, even where such a file exists."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repository"
            (root / "scripts").mkdir(parents=True)
            (root / "scripts" / "outer.sh").write_text("bash ../../gates.sh\n", encoding="utf-8")
            (Path(tmp) / "gates.sh").write_text("cargo build\n", encoding="utf-8")
            self.assertFalse(script_builds(root, "scripts/outer.sh"))

    def test_a_directory_change_runs_nothing_itself(self) -> None:
        """`cd` is read for where it goes, never as a command: a directory named `cargo` builds nothing."""
        self.assertEqual([], _in_repository("      - run: cd cargo && ls\n", {"cargo/README": "x\n"}))

    def test_a_script_that_cannot_be_read_is_a_finding(self) -> None:
        for form in ("bash scripts/missing.sh", "bash \"$DIR/gates.sh\"", "./scripts/missing.py",
                     "bash /tmp/gates.sh", "bash ../gates.sh"):
            with self.subTest(form=form):
                self.assertTrue(_has(_in_repository(INSTALL_STEP + f"      - run: {form}\n"), CANNOT_READ))
        foreign = "      - uses: actions/checkout@v7\n        with:\n          repository: o/r\n          path: other\n"
        self.assertTrue(_has(_in_repository(foreign + INSTALL_STEP + "      - run: bash other/gates.sh\n"), "a file of o/r"))

    def test_a_fetched_binary_an_installed_module_or_inline_code_is_no_script(self) -> None:
        for form in ("./mcp-publisher publish", "python -m pip install pyyaml", "node -p \"require('./package.json')\"",
                     "python3 -c 'print(1)'", "/tmp/venv/bin/pip install x"):
            with self.subTest(form=form):
                self.assertEqual([], _in_repository(f"      - run: {form}\n"))

    def test_a_python_script_s_sibling_import_is_followed(self) -> None:
        """A module a Python script imports from its own directory is part of it: the
        wizard's `cargo install` fallback lives in wizard_binary.py, which the entry imports."""
        for line in ("import helper", "import json, helper as h", "from helper import install",
                     "    from helper import (install,\n        other)"):
            with self.subTest(line=line), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                (root / "scripts").mkdir()
                (root / "scripts" / "entry.py").write_text(f"{line}\n", encoding="utf-8")
                (root / "scripts" / "helper.py").write_text("subprocess.run(['cargo', 'install'])\n", encoding="utf-8")
                self.assertTrue(script_builds(root, "scripts/entry.py"))
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "scripts").mkdir()
            (root / "scripts" / "entry.py").write_text("import json\nimport helper\n", encoding="utf-8")
            (root / "scripts" / "helper.sh").write_text("cargo build\n", encoding="utf-8")
            self.assertFalse(script_builds(root, "scripts/entry.py"), "only a sibling .py module is imported")
        self.assertTrue(script_builds(REPO_ROOT, "scripts/velesdb_install_wizard.py"))

    def test_an_exempt_script_is_not_followed(self) -> None:
        with mock.patch.dict(SCRIPTS_THAT_ONLY_NAME_A_TOOL, {"scripts/gates.sh": "test"}):
            self.assertEqual([], _in_repository("      - run: bash scripts/gates.sh\n"))

    def test_a_conditional_install_covers_only_a_build_under_the_same_condition(self) -> None:
        install = "      - if: ${{ matrix.rust }}\n        run: rustup toolchain install --no-self-update --profile minimal\n"
        cases = {
            "": True,
            "        if: ${{ github.event_name == 'push' }}\n": True,
            "        if: matrix.rust\n": False,
            "        if: ${{  matrix.rust }}\n": False,
        }
        for condition, refused in cases.items():
            with self.subTest(condition=condition):
                found = _in_repository(install + "      - run: cargo build\n" + condition)
                self.assertEqual(refused, _has(found, "installed only under `if: matrix.rust`"), found)

    def test_an_install_under_always_covers_every_build_and_success_is_no_condition(self) -> None:
        for condition, build in (("always()", "failure()"), ("${{ always() }}", "cancelled()"), ("success()", "success()")):
            with self.subTest(condition=condition):
                install = f"      - if: {condition}\n        run: rustup toolchain install --no-self-update --profile minimal\n"
                self.assertEqual([], _in_repository(install + f"      - if: {build}\n        run: cargo build\n"))
        # `success()` on the build is the default: an install with no `if:` covers it...
        self.assertEqual([], _in_repository(INSTALL_STEP + "      - if: success()\n        run: cargo build\n"))
        # ...and an install under `success()` covers a build with no `if:`.
        success = "      - if: success()\n        run: rustup toolchain install --no-self-update --profile minimal\n"
        self.assertEqual([], _in_repository(success + "      - run: cargo build\n"))

    # The review's reproduction (a): production-gates.yml reaches cargo only inside its script.
    def test_production_gates_without_its_install_step_is_refused(self) -> None:
        found = _real_variant("production-gates.yml",
                              "      - name: Install the toolchain rust-toolchain.toml pins\n"
                              "        run: rustup toolchain install --no-self-update --profile minimal\n", "")
        self.assertTrue(_has(found, f"gates: step 1 {REACHES_THE_FILE}"), found)

    # The review's reproduction (b): binary-size.yml's install step made conditional.
    def test_binary_size_with_a_disabled_install_step_is_refused(self) -> None:
        found = _real_variant("binary-size.yml", "      - name: Install the toolchain rust-toolchain.toml pins\n",
                              "      - name: Install the toolchain rust-toolchain.toml pins\n        if: false\n")
        self.assertTrue(_has(found, "installed only under `if: false`"), found)

    def test_every_exempt_script_still_names_a_tool(self) -> None:
        for path in SCRIPTS_THAT_ONLY_NAME_A_TOOL:
            others = {other: why for other, why in SCRIPTS_THAT_ONLY_NAME_A_TOOL.items() if other != path}
            with self.subTest(script=path):
                self.assertTrue(script_builds(REPO_ROOT, path, others), "the exemption outlived its reason")

    # The reasons two exemptions give, held.
    def test_the_extraction_bench_names_no_rust_tool_as_a_program(self) -> None:
        """A command's program is a string that is the tool's name alone (`["rustc", "--version"]`):
        read by Python's parser, the bench holds none, so what it names it only prints."""
        tree = ast.parse((REPO_ROOT / "scripts" / "bench-memory-extraction.py").read_text(encoding="utf-8"))
        programs = [node.value for node in ast.walk(tree)
                    if isinstance(node, ast.Constant) and isinstance(node.value, str)
                    and SCRIPT_TOOL_RE.fullmatch(node.value)]
        self.assertEqual([], programs)

    def test_no_executable_promise_claim_names_a_tool(self) -> None:
        registry = json.loads((REPO_ROOT / "docs" / "reference" / "promise-contract.json").read_text(encoding="utf-8"))
        commands = [claim.get("validation_command") or "" for claim in registry["claims"] if claim.get("executable")]
        self.assertTrue(commands)
        self.assertEqual([], [command for command in commands if SCRIPT_TOOL_RE.search(command)])


AUTO_INSTALL_ENV = 'env:\n  RUSTUP_AUTO_INSTALL: "0"\n'
AUTO_INSTALL_JOB = AUTO_INSTALL_ENV + ONE_JOB + CHECKOUT
OUTSIDE_TOP_LEVEL = AUTO_INSTALL_PAST_TOP_LEVEL


# A page whose text names cargo, as the pattern of a `case` arm: the path filter of
# ci.yml tells one page from the other docs this way.
PAGE = {"docs/page.md": "Build it with `cargo build`.\n", **SCRIPTS}


def _case(*lines: str) -> list[str]:
    """Findings for a step whose `run` is `lines`, over a repository holding PAGE."""
    return _in_repository("      - run: |\n" + "".join(f"          {line}\n" for line in lines), PAGE)


class CaseArmTests(unittest.TestCase):
    """The patterns of a `case` arm run nothing; everything else of the statement is still read."""

    def test_a_pattern_that_names_a_file_of_the_repository_is_no_command(self) -> None:
        for arm in ("docs/page.md) relevant=true ;;", "README.md|docs/page.md) relevant=true ;;",
                    "(docs/page.md) relevant=true ;;", "docs/page.md) ;&", "scripts/gates.sh) ;;"):
            with self.subTest(arm=arm):
                self.assertEqual([], _case('case "$f" in', f"  {arm}", "  docs/*) ;;", "esac"))
        self.assertEqual([], _case('case "$f" in docs/page.md) relevant=true ;; scripts/gates.sh) ;; esac'))
        self.assertEqual([], _case('case "$f" in', "  docs/*) ;&", "  docs/page.md) ;;&", "  scripts/gates.sh) ;;", "esac"))
        self.assertEqual([], _case('if true; then case "$f" in', "  docs/page.md) ;;", "esac; fi"))

    def test_the_body_of_an_arm_is_still_read(self) -> None:
        for body in ("./scripts/gates.sh", "cargo build", "relevant=true; ./scripts/gates.sh"):
            with self.subTest(body=body):
                found = _case('case "$f" in', f"  docs/page.md) {body} ;;", "esac")
                self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)
                found = _case(f'case "$f" in docs/page.md) {body} ;; esac')
                self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)
        found = _case('case "$f" in', "  docs/page.md)", "    ./scripts/gates.sh", "    ;;", "esac")
        self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)

    def test_the_word_a_case_tests_is_still_read(self) -> None:
        found = _case('case "$(cargo metadata)" in', "  docs/page.md) ;;", "esac")
        self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)

    def test_what_follows_the_statement_is_still_read(self) -> None:
        for after in (("esac", "./scripts/gates.sh"), ("esac; ./scripts/gates.sh",), ("esac && ./scripts/gates.sh",)):
            with self.subTest(after=after):
                found = _case('case "$f" in', "  docs/page.md) ;;", *after)
                self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)

    def test_an_arm_of_a_nested_case_and_the_arm_after_it_are_read(self) -> None:
        nested = ('case "$f" in', "  docs/*)", '    case "$g" in', "      docs/page.md) ;;", "    esac")
        self.assertEqual([], _case(*nested, "    ;;", "  docs/page.md) ;;", "esac"))
        found = _case(*nested, "    ./scripts/gates.sh ;;", "esac")
        self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)
        found = _case(*nested, "    ;;", "  docs/page.md) ./scripts/gates.sh ;;", "esac")
        self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)

    def test_a_closing_parenthesis_outside_a_case_ends_no_pattern(self) -> None:
        for lines in (("( cd scripts &&", "  ./gates.sh )"), ("echo case in", "./scripts/gates.sh )"),
                      ("for f in docs/page.md; do", "  ./scripts/gates.sh )", "done"),
                      ('case "$f" in', "  docs/*) ;;", "esac", "docs/page.md )"), (";;", "docs/page.md )"),
                      ('case "$f" in', "  docs/*) ;;", "esac", ";;", "docs/page.md )"),
                      ('case "$f" in', "  docs/*) true", "esac", ";;", "docs/page.md )")):
            with self.subTest(lines=lines):
                found = _case(*lines)
                self.assertTrue(_has(found, f"j: step 1 {REACHES_THE_FILE}"), found)
