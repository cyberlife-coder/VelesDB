"""Contract of `scripts/run-integration-suite.py`, the owner of the install
recipe of `integrations/`.

The five packages were installed one after the other into one environment.
pip does not go back on what is already installed, so the last install
replaced `langchain-core` under the LangChain adapter and its suite failed
on an environment no user has, while `pip check` — never run — said so.
What is pinned here: one environment per package, its packages resolved in
one `pip install`, `pip check` and the binding assertion before the suite,
and a run that ends at the first step that fails.
"""

from __future__ import annotations

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
SCRIPT = REPO / "scripts" / "run-integration-suite.py"
ADAPTERS = ("langchain", "llamaindex", "haystack", "langgraph")


def load():
    spec = importlib.util.spec_from_file_location("run_integration_suite", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


SUITE = load()
FLOOR = SUITE.resolve_binding("floor")
ENVS = Path("/envs")


def names(steps) -> "list[str]":
    return [step.name for step in steps]


def step_named(steps, name: str):
    return next(step for step in steps if step.name == name)


class OneEnvironmentPerPackage(unittest.TestCase):
    def plan(self, package: str, **kwargs):
        options = {"lowest": False, "only": None, "pytest_args": ()}
        options.update(kwargs)
        return SUITE.package_plan(package, ENVS, FLOOR, **options)

    def test_each_package_gets_an_environment_of_its_own(self) -> None:
        created = set()
        for package in SUITE.PACKAGES:
            steps, _ = self.plan(package)
            created.add(step_named(steps, "create the environment").argv[-1])
        self.assertEqual(len(created), len(SUITE.PACKAGES))

    def test_an_adapter_is_resolved_with_common_in_one_install_and_with_no_other_adapter(self) -> None:
        for package in ADAPTERS:
            with self.subTest(package=package):
                steps, _ = self.plan(package)
                installs = [step for step in steps if "-e" in step.argv]
                self.assertEqual(len(installs), 1, "sequential installs do not resolve together")
                targets = [arg for arg in installs[0].argv if "integrations" in arg]
                self.assertEqual(len(targets), 2)
                self.assertIn(f"{SUITE.INTEGRATIONS / 'common'}[", targets[0])
                self.assertIn(f"{SUITE.INTEGRATIONS / package}[dev]", targets[1])

    def test_common_is_installed_with_the_extras_its_suite_needs(self) -> None:
        """`rest` is `requests` (the REST-traversal tests skip without it);
        `dev` is pytest, which no other package brings in this environment."""
        steps, _ = self.plan("common")
        self.assertIn(f"{SUITE.INTEGRATIONS / 'common'}[dev,rest]", step_named(steps, "install the packages together").argv)

    def test_the_steps_run_in_the_order_that_makes_the_suite_mean_something(self) -> None:
        steps, _ = self.plan("haystack")
        self.assertEqual(
            names(steps),
            [
                "create the environment",
                "upgrade pip",
                "install the binding",
                "install the packages together",
                "pip check",
                "the binding is the one asked for",
                "haystack suite",
            ],
        )

    def test_the_environment_is_new_every_time(self) -> None:
        steps, _ = self.plan("haystack")
        self.assertIn("--clear", step_named(steps, "create the environment").argv)

    def test_the_floor_is_installed_before_anything_that_would_resolve_velesdb_to_the_newest(self) -> None:
        steps, _ = self.plan("langchain")
        binding = step_named(steps, "install the binding")
        self.assertEqual(binding.argv[-1], f"velesdb=={SUITE.declared_floor()}")
        self.assertLess(names(steps).index("install the binding"), names(steps).index("install the packages together"))

    def test_the_whole_suite_runs_unless_files_are_named(self) -> None:
        steps, _ = self.plan("haystack", pytest_args=("-v",))
        suite = step_named(steps, "haystack suite")
        self.assertEqual(suite.argv[1:], ("-m", "pytest", f"{SUITE.INTEGRATIONS / 'haystack' / 'tests'}/", "-v"))

    def test_only_selects_files_and_refuses_a_glob_that_matches_none(self) -> None:
        steps, _ = self.plan("haystack", only="test_real_haystack_*.py")
        targets = [arg for arg in step_named(steps, "haystack suite").argv if arg.endswith(".py")]
        expected = sorted(str(p) for p in (SUITE.INTEGRATIONS / "haystack" / "tests").glob("test_real_haystack_*.py"))
        self.assertEqual(targets, expected)
        self.assertGreater(len(targets), 1)
        with self.assertRaises(SystemExit) as refused:
            self.plan("haystack", only="test_no_such_file_*.py")
        self.assertIn("matches no file", str(refused.exception))

    def test_llamaindex_gets_its_nltk_data_before_its_suite(self) -> None:
        steps, _ = self.plan("llamaindex")
        self.assertEqual(names(steps)[-2:], ["provision NLTK data", "llamaindex suite"])
        data_dir = steps[-2].argv[-1]
        self.assertEqual(steps[-1].env, {"NLTK_DATA": data_dir, "VELESDB_SUITE_EXTRAS": "dev"})

    def test_a_suite_is_told_which_extras_its_environment_holds(self) -> None:
        # Review r5 L2: the LangChain memory tests skip where classic
        # `langchain` is missing. The suite's environment installs the `dev`
        # extra that declares it, so the suite is told, and its conftest
        # refuses to run (never skips) when the extra's packages do not import.
        for package, extras in (("langchain", "dev"), ("common", "dev,rest"), ("haystack", "dev")):
            for lowest in (False, True):
                if lowest and package == "common":
                    continue
                with self.subTest(package=package, lowest=lowest):
                    steps, _ = self.plan(package, lowest=lowest)
                    self.assertEqual(step_named(steps, f"{package} suite").env, {"VELESDB_SUITE_EXTRAS": extras})


#: A stand-in for nltk with its two calls: `download` writes the resource the
#: way nltk does (`os.makedirs` under the process umask), `find` finds it.
FAKE_NLTK = """
import os
from pathlib import Path

class data:
    @staticmethod
    def find(resource, paths):
        if not (Path(paths[0]) / resource).exists():
            raise LookupError(resource)
        return str(Path(paths[0]) / resource)

def download(package, download_dir, quiet, raise_on_error):
    for name, resource in (("stopwords", "corpora/stopwords"), ("punkt_tab", "tokenizers/punkt_tab")):
        if name == package:
            os.makedirs(Path(download_dir) / resource, exist_ok=True)
    return True
"""


class TheNltkDataDirectoryIsPrivate(unittest.TestCase):
    """nltk refuses a data directory another account can write to, and the
    step this script replaced created it `install -d -m 0700`: provisioning
    leaves it 0700 whether it creates it or finds it, whatever the umask."""

    def provision(self, data_dir: Path, fake: Path) -> "subprocess.CompletedProcess[str]":
        program = f"import os, sys; os.umask(0o022); sys.path.insert(0, {str(fake)!r})\n{SUITE.PROVISION_NLTK}"
        return subprocess.run(
            [sys.executable, "-I", "-c", program, str(data_dir)],
            capture_output=True, text=True, check=False,
        )

    def fake_nltk(self, tmp: Path) -> Path:
        package = tmp / "fake" / "nltk"
        package.mkdir(parents=True)
        (package / "__init__.py").write_text(FAKE_NLTK, encoding="utf-8")
        return tmp / "fake"

    def test_a_new_directory_is_created_0700(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            data_dir = Path(tmp) / "env-nltk_data"
            result = self.provision(data_dir, self.fake_nltk(Path(tmp)))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(data_dir.stat().st_mode & 0o777, 0o700)

    def test_a_directory_others_can_open_is_made_0700(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            data_dir = Path(tmp) / "env-nltk_data"
            data_dir.mkdir(mode=0o755)
            data_dir.chmod(0o755)
            result = self.provision(data_dir, self.fake_nltk(Path(tmp)))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(data_dir.stat().st_mode & 0o777, 0o700)


class TheLowestDeclaredVersions(unittest.TestCase):
    """A declared lower bound that no suite ran on is a guess."""

    def test_every_framework_requirement_is_pinned_at_its_lower_bound(self) -> None:
        for package in ADAPTERS:
            with self.subTest(package=package):
                pins = SUITE.lowest_versions(package)
                declared = SUITE.framework_requirements(package)
                self.assertEqual(len(pins), len(declared))
                self.assertGreater(len(pins), 0)
                for pin, requirement in zip(pins, declared):
                    name, version = pin.split("==")
                    self.assertTrue(requirement.lower().startswith(name), requirement)
                    self.assertIn(f">={version}", requirement.replace(" ", ""))

    def test_the_binding_common_and_the_test_tools_are_not_pinned(self) -> None:
        for package in ADAPTERS:
            pinned = {pin.split("==")[0] for pin in SUITE.lowest_versions(package)}
            self.assertFalse(pinned & (SUITE.LOCAL | SUITE.TEST_TOOLS), pinned)

    def test_the_pins_reach_pip_as_constraints_of_the_one_install(self) -> None:
        steps, constraints = SUITE.package_plan("haystack", ENVS, FLOOR, True, None, ())
        self.assertIsNotNone(constraints)
        path, pins = constraints
        self.assertEqual(pins, SUITE.lowest_versions("haystack"))
        install = step_named(steps, "install the packages together").argv
        self.assertEqual(install[install.index("--constraint") + 1], str(path))
        self.assertNotEqual(
            step_named(steps, "create the environment").argv[-1],
            step_named(SUITE.package_plan("haystack", ENVS, FLOOR, False, None, ())[0], "create the environment").argv[-1],
            "the floor leg must not reuse the environment of the current leg",
        )

    def test_a_requirement_without_a_lower_bound_is_refused(self) -> None:
        original = SUITE.framework_requirements
        SUITE.framework_requirements = lambda package: ["some-framework<2.0"]
        try:
            with self.assertRaises(SystemExit) as refused:
                SUITE.lowest_versions("haystack")
        finally:
            SUITE.framework_requirements = original
        self.assertIn("declares no lower bound", str(refused.exception))

    def test_a_package_with_nothing_to_pin_is_refused(self) -> None:
        with self.assertRaises(SystemExit) as refused:
            SUITE.package_plan("common", ENVS, FLOOR, True, None, ())
        self.assertIn("no framework requirement", str(refused.exception))


class TheFivePackagesTogether(unittest.TestCase):
    """What a user who combines the adapters installs: no `dev` extra."""

    def test_one_install_names_the_five_without_extras(self) -> None:
        steps = SUITE.together_plan(ENVS, FLOOR)
        install = step_named(steps, "install the packages together").argv
        targets = [arg for arg in install if "integrations" in arg]
        self.assertEqual(targets, [str(SUITE.INTEGRATIONS / package) for package in SUITE.PACKAGES])
        self.assertNotIn("[", " ".join(targets))

    def test_it_is_checked_and_imported(self) -> None:
        steps = SUITE.together_plan(ENVS, FLOOR)
        self.assertEqual(names(steps)[-3:], ["pip check", "the binding is the one asked for", "import the five packages"])
        modules = ("haystack_velesdb", "langchain_velesdb", "langgraph_velesdb", "llamaindex_velesdb", "velesdb_common")
        self.assertEqual(steps[-1].argv[-1], "; ".join(f"import {module}" for module in modules))

    def test_what_an_editable_install_leaves_next_to_a_package_is_not_imported(self) -> None:
        """`pip install -e` writes `<name>.egg-info` beside the package."""
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "src"
            (source / "some_package").mkdir(parents=True)
            (source / "some_package" / "__init__.py").write_text("", encoding="utf-8")
            (source / "some_package.egg-info").mkdir()
            (source / "__pycache__").mkdir()
            self.assertEqual(SUITE.importable(source), ["some_package"])


class AFailedStepEndsTheRun(unittest.TestCase):
    def run_with(self, failing: str) -> "tuple[int, list[str]]":
        steps, _ = SUITE.package_plan("langchain", ENVS, FLOOR, False, None, ())
        ran: "list[str]" = []

        def runner(step) -> int:
            ran.append(step.name)
            return 7 if step.name == failing else 0

        return SUITE.run_steps("langchain", steps, runner), ran

    def test_a_conflict_pip_check_reports_fails_the_run_before_the_suite(self) -> None:
        code, ran = self.run_with("pip check")
        self.assertEqual(code, 7)
        self.assertNotIn("langchain suite", ran)

    def test_a_binding_that_is_not_the_one_asked_for_fails_the_run_before_the_suite(self) -> None:
        code, ran = self.run_with("the binding is the one asked for")
        self.assertEqual(code, 7)
        self.assertNotIn("langchain suite", ran)

    def test_the_exit_code_of_the_suite_is_the_exit_code_of_the_run(self) -> None:
        self.assertEqual(self.run_with("langchain suite")[0], 7)
        self.assertEqual(self.run_with("no such step")[0], 0)


class TheBindingAssertionIsFatal(unittest.TestCase):
    """The assertion is a program that exits non-zero, not a message: a
    `print` in its place would leave every suite "on the floor" in name only."""

    def check(self, installed: str, expected: str, origin: str, direct_url: "str | None" = None):
        with tempfile.TemporaryDirectory() as tmp:
            info = Path(tmp) / f"velesdb-{installed}.dist-info"
            info.mkdir()
            (info / "METADATA").write_text(f"Metadata-Version: 2.1\nName: velesdb\nVersion: {installed}\n", encoding="utf-8")
            if direct_url is not None:
                (info / "direct_url.json").write_text(f'{{"url": "{direct_url}"}}', encoding="utf-8")
            return subprocess.run(
                [sys.executable, "-I", "-c", f"import sys; sys.path.insert(0, {tmp!r})\n{SUITE.ASSERT_BINDING}", expected, origin],
                capture_output=True, text=True, check=False,
            )

    def test_the_version_asked_for_from_the_index_passes(self) -> None:
        result = self.check("8.2.0", "8.2.0", "index")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_another_version_exits_non_zero_and_names_both(self) -> None:
        result = self.check("9.9.9", "8.2.0", "index")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("9.9.9", result.stderr)
        self.assertIn("8.2.0", result.stderr)

    def test_the_same_version_from_another_origin_exits_non_zero(self) -> None:
        """The tree wheel and the published floor can carry one version."""
        from_wheel = self.check("8.2.0", "8.2.0", "index", direct_url="file:///dist/velesdb-8.2.0.whl")
        self.assertNotEqual(from_wheel.returncode, 0)
        from_index = self.check("8.2.0", "8.2.0", "/dist/velesdb-8.2.0.whl")
        self.assertNotEqual(from_index.returncode, 0)
        asked = self.check("8.2.0", "8.2.0", "/dist/velesdb-8.2.0.whl", direct_url="file:///dist/velesdb-8.2.0.whl")
        self.assertEqual(asked.returncode, 0, asked.stderr)


class TheBindingArgument(unittest.TestCase):
    def test_floor_is_the_declared_floor_from_the_index(self) -> None:
        self.assertEqual(FLOOR.requirement, f"velesdb=={SUITE.declared_floor()}")
        self.assertEqual(FLOOR.origin, "index")
        declared = (REPO / "integrations" / "common" / "pyproject.toml").read_text(encoding="utf-8")
        self.assertIn(f'"velesdb>={SUITE.declared_floor()}"', declared)

    def test_a_wheel_is_installed_from_its_path_and_recognised_by_it(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            wheel = Path(tmp) / "velesdb-8.2.0-cp39-abi3-linux_x86_64.whl"
            wheel.write_bytes(b"")
            binding = SUITE.resolve_binding(str(wheel))
        self.assertEqual(binding.version, "8.2.0")
        self.assertEqual(binding.requirement, str(wheel.resolve()))
        self.assertEqual(binding.origin, str(wheel.resolve()))

    def test_anything_else_is_refused(self) -> None:
        for spec in ("8.2.0", "velesdb>=8.2.0", "/no/such/velesdb-8.2.0-py3-none-any.whl", str(SCRIPT)):
            with self.subTest(spec=spec), self.assertRaises(SystemExit):
                SUITE.resolve_binding(spec)


class TheCommandLine(unittest.TestCase):
    def refused(self, *argv: str) -> str:
        result = subprocess.run([sys.executable, str(SCRIPT), *argv], capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 2, result.stdout)
        return result.stderr

    def test_a_package_or_together_exactly_one(self) -> None:
        self.assertIn("name one package", self.refused("--envs", "x", "--binding", "floor"))
        self.assertIn("name one package", self.refused("haystack", "--together", "--envs", "x", "--binding", "floor"))

    def test_together_takes_no_option_it_would_ignore(self) -> None:
        for extra in (("--lowest",), ("--only", "x"), ("--", "-v")):
            with self.subTest(extra=extra):
                self.assertIn("takes no", self.refused("--together", "--envs", "x", "--binding", "floor", *extra))

    def test_plan_prints_the_steps_and_creates_nothing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            envs = Path(tmp) / "envs"
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "haystack", "--envs", str(envs), "--binding", "floor", "--lowest", "--plan"],
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse(envs.exists())
        self.assertIn("== haystack (lowest declared versions): pip check (planned, not run)", result.stdout)
        self.assertNotIn("exit", result.stdout)
        self.assertIn("-m pip check", result.stdout)
        self.assertIn("constraints haystack-ai==", result.stdout)

    def test_root_reads_the_packages_of_another_checkout(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            for package, requirement in (("common", "velesdb>=1.2.3"), ("haystack", "haystack-ai<4")):
                folder = Path(tmp) / "integrations" / package
                (folder / "tests").mkdir(parents=True)
                (folder / "pyproject.toml").write_text(
                    f'[project]\nname = "x"\ndependencies = ["{requirement}"]\n', encoding="utf-8"
                )
            common = ["--root", tmp, "--envs", str(Path(tmp) / "envs"), "--binding", "floor", "--plan"]
            planned = subprocess.run([sys.executable, str(SCRIPT), "haystack", *common], capture_output=True, text=True, check=False)
            refused = subprocess.run([sys.executable, str(SCRIPT), "haystack", "--lowest", *common], capture_output=True, text=True, check=False)
        self.assertEqual(planned.returncode, 0, planned.stderr)
        self.assertIn("velesdb==1.2.3", planned.stdout)
        self.assertEqual(refused.returncode, 1)
        self.assertIn("declares no lower bound", refused.stderr)
        self.assertNotIn("Traceback", refused.stderr)

    def test_an_unknown_package_is_refused(self) -> None:
        self.assertIn("invalid choice", self.refused("pinecone", "--envs", "x", "--binding", "floor"))


if __name__ == "__main__":
    unittest.main()
