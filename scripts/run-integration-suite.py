#!/usr/bin/env python3
"""One environment per integration package: install it, check it, run its suite.

The owner of the install recipe of `integrations/`. The workflows call this
script and install no integration package themselves, because the recipe is
where the suites went wrong: the five packages were installed one after the
other into one environment, pip does not go back on what is already there,
and the last install replaced a dependency under an earlier package — whose
suite then failed on an environment no user has.

An environment here is what a user of ONE package gets: the binding, then
`velesdb-common` and the package resolved together in a single `pip install`
from their own `pyproject.toml`, then `pip check`, which fails the run on any
conflict. The suite runs in it and nowhere else.

    # the suite of one package, on the velesdb floor the packages declare
    python3 scripts/run-integration-suite.py haystack --envs DIR --binding floor
    # ... on a wheel built from the tree
    python3 scripts/run-integration-suite.py haystack --envs DIR --binding dist/velesdb-*.whl
    # ... with every framework at the lowest version the package declares
    python3 scripts/run-integration-suite.py haystack --envs DIR --binding floor --lowest
    # ... some files only (a glob under the package's tests/)
    python3 scripts/run-integration-suite.py haystack --envs DIR --binding floor --only 'test_real_*.py'
    # the five packages together, as a user combining them installs them
    python3 scripts/run-integration-suite.py --together --envs DIR --binding floor

Arguments after the options are passed to pytest (`-- -v --tb=short`).
Every step prints its exit code; the first one that fails ends the run with
that code. `--plan` prints the steps and runs none; `--root` names another
checkout than the one this script is in.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Mapping, Sequence

ROOT = Path(__file__).resolve().parent.parent
INTEGRATIONS = ROOT / "integrations"
PACKAGES = ("common", "langchain", "llamaindex", "haystack", "langgraph")
#: Installed from the `--binding` argument and from the tree, never pinned.
LOCAL = frozenset({"velesdb", "velesdb-common"})
#: What runs the suite. A package's floor is about its framework, not these.
TEST_TOOLS = frozenset({"pytest", "pytest-asyncio"})
REQUIREMENT = re.compile(r"^\s*([A-Za-z0-9][A-Za-z0-9._-]*)\s*(?:\[[^\]]*\])?\s*(.*)$")
LOWER_BOUND = re.compile(r">=\s*([0-9][0-9A-Za-z.]*)")
WHEEL_VERSION = re.compile(r"^velesdb-([^-]+)-")
NLTK_RESOURCES = (("stopwords", "corpora/stopwords"), ("punkt_tab", "tokenizers/punkt_tab"))

#: argv: expected version, then "index" or the path of the wheel asked for.
ASSERT_BINDING = """
import json, sys
from importlib.metadata import distribution
expected, origin = sys.argv[1], sys.argv[2]
installed = distribution("velesdb")
if installed.version != expected:
    raise SystemExit(f"velesdb {installed.version} is installed; this environment was asked for {expected}")
direct = installed.read_text("direct_url.json")
came_from = "index" if direct is None else json.loads(direct)["url"]
wanted = origin if origin == "index" else "file://" + origin
if came_from != wanted:
    raise SystemExit(f"velesdb {installed.version} was installed from {came_from}; this environment was asked for {wanted}")
print(f"velesdb {installed.version} from {came_from}, as asked")
"""

#: argv: the private data directory. llama-index-core's splitter reads these
#: two; nltk refuses the cache llama-index ships inside site-packages when
#: another account can write to it, so they are fetched into a 0700 directory:
#: created so, or made so when it is found (the CI step this replaced ran
#: `install -d -m 0700`, which does both).
PROVISION_NLTK = """
import os
import sys
import nltk
data_dir = sys.argv[1]
os.makedirs(data_dir, mode=0o700, exist_ok=True)
os.chmod(data_dir, 0o700)
for package, resource in %r:
    try:
        nltk.data.find(resource, paths=[data_dir])
        continue
    except LookupError:
        pass
    if not nltk.download(package, download_dir=data_dir, quiet=True, raise_on_error=True):
        raise SystemExit(f"nltk could not provision {package} into {data_dir}")
    nltk.data.find(resource, paths=[data_dir])
print(f"nltk data ready in {data_dir}")
""" % (NLTK_RESOURCES,)


@dataclass(frozen=True)
class Step:
    """One command of an environment's recipe."""

    name: str
    argv: tuple[str, ...]
    env: Mapping[str, str] = field(default_factory=dict)


@dataclass(frozen=True)
class Binding:
    """The `velesdb` an environment is built on, and how to recognise it."""

    requirement: str
    version: str
    origin: str


def project(package: str) -> dict:
    with (INTEGRATIONS / package / "pyproject.toml").open("rb") as handle:
        return tomllib.load(handle)["project"]


def split_requirement(requirement: str) -> tuple[str, str]:
    """`name` (lower case) and the version specifier of one requirement."""
    match = REQUIREMENT.match(requirement)
    if match is None:
        raise SystemExit(f"cannot read the requirement {requirement!r}")
    return match.group(1).lower(), match.group(2)


def declared_floor() -> str:
    """The `velesdb>=X.Y.Z` every package here declares, read from common."""
    for requirement in project("common")["dependencies"]:
        name, specifier = split_requirement(requirement)
        lower = LOWER_BOUND.search(specifier)
        if name == "velesdb" and lower is not None:
            return lower.group(1)
    raise SystemExit("integrations/common/pyproject.toml declares no `velesdb>=` floor")


def framework_requirements(package: str) -> list[str]:
    """What PACKAGE asks of the frameworks: its dependencies and `dev` extra,
    without the binding, velesdb-common and the test tools."""
    declared = project(package)
    listed = [*declared.get("dependencies", ()), *declared.get("optional-dependencies", {}).get("dev", ())]
    return [req for req in listed if split_requirement(req)[0] not in LOCAL | TEST_TOOLS]


def lowest_versions(package: str) -> list[str]:
    """`name==<lower bound>` for every framework requirement of PACKAGE.

    A requirement without a lower bound declares no floor to test: refused,
    so that a floor leg cannot pass by resolving it to the newest release.
    """
    pins = []
    for requirement in framework_requirements(package):
        name, specifier = split_requirement(requirement)
        lower = LOWER_BOUND.search(specifier)
        if lower is None:
            raise SystemExit(f"{package}: {requirement!r} declares no lower bound")
        pins.append(f"{name}=={lower.group(1)}")
    return pins


def declared_extras(package: str) -> list[str]:
    """Every extra PACKAGE declares, sorted."""
    return sorted(project(package).get("optional-dependencies", {}))


def editable(package: str, with_extras: bool) -> str:
    """The `pip install -e` target of PACKAGE, with every extra it declares
    when the suite is to run (`dev` brings pytest, `rest` brings requests)."""
    path = str(INTEGRATIONS / package)
    extras = declared_extras(package) if with_extras else []
    return f"{path}[{','.join(extras)}]" if extras else path


def resolve_binding(spec: str) -> Binding:
    """`floor`, or the path of a wheel."""
    if spec == "floor":
        floor = declared_floor()
        return Binding(f"velesdb=={floor}", floor, "index")
    wheel = Path(spec).resolve()
    version = WHEEL_VERSION.match(wheel.name)
    if not wheel.is_file() or wheel.suffix != ".whl" or version is None:
        raise SystemExit(f"--binding takes `floor` or the path of a velesdb wheel, not {spec!r}")
    return Binding(str(wheel), version.group(1), str(wheel))


def env_python(env: Path) -> str:
    return str(env / ("Scripts" if os.name == "nt" else "bin") / "python")


def install_steps(env: Path, binding: Binding, editables: Sequence[str], constraints: "Path | None") -> list[Step]:
    """A new environment holding the binding and EDITABLES, checked.

    The editables go in ONE `pip install`: the resolver sees their
    requirements together, which sequential installs do not.
    """
    python = env_python(env)
    pip = (python, "-m", "pip")
    constrained = () if constraints is None else ("--constraint", str(constraints))
    targets = tuple(part for target in editables for part in ("-e", target))
    return [
        Step("create the environment", (sys.executable, "-m", "venv", "--clear", str(env))),
        Step("upgrade pip", (*pip, "install", "--upgrade", "pip")),
        Step("install the binding", (*pip, "install", binding.requirement)),
        Step("install the packages together", (*pip, "install", *constrained, *targets)),
        Step("pip check", (*pip, "check")),
        Step("the binding is the one asked for", (python, "-c", ASSERT_BINDING, binding.version, binding.origin)),
    ]


def test_targets(package: str, only: "str | None") -> tuple[str, ...]:
    tests = INTEGRATIONS / package / "tests"
    if only is None:
        return (f"{tests}{os.sep}",)
    found = sorted(str(path) for path in tests.glob(only))
    if not found:
        raise SystemExit(f"--only {only!r} matches no file under {tests}")
    return tuple(found)


def suite_steps(package: str, env: Path, only: "str | None", pytest_args: Sequence[str]) -> list[Step]:
    """The suite of PACKAGE, told which extras its environment holds
    (`VELESDB_SUITE_EXTRAS`): a test that needs an extra's package refuses
    to run there when it does not import, instead of skipping."""
    python = env_python(env)
    run = (python, "-m", "pytest", *test_targets(package, only), *pytest_args)
    extras = {"VELESDB_SUITE_EXTRAS": ",".join(declared_extras(package))}
    if package != "llamaindex":
        return [Step(f"{package} suite", run, extras)]
    data_dir = str(env.with_name(env.name + "-nltk_data"))
    return [
        Step("provision NLTK data", (python, "-c", PROVISION_NLTK, data_dir)),
        Step(f"{package} suite", run, {"NLTK_DATA": data_dir, **extras}),
    ]


def package_plan(
    package: str, envs: Path, binding: Binding, lowest: bool, only: "str | None", pytest_args: Sequence[str]
) -> tuple[list[Step], "tuple[Path, list[str]] | None"]:
    """The steps of PACKAGE's environment, and the constraints file to write
    before them (path, lines) when the frameworks are pinned at their floor."""
    env = envs / (f"{package}-lowest" if lowest else package)
    pins = lowest_versions(package) if lowest else []
    if lowest and not pins:
        raise SystemExit(f"--lowest: {package} declares no framework requirement to pin")
    constraints = (env.with_name(env.name + ".constraints.txt"), pins) if lowest else None
    editables = [editable("common", True)]
    if package != "common":
        editables.append(editable(package, True))
    steps = install_steps(env, binding, editables, constraints and constraints[0])
    return steps + suite_steps(package, env, only, pytest_args), constraints


def importable(source: Path) -> list[str]:
    """The packages under SOURCE: a directory with an `__init__.py`, which
    the `<name>.egg-info` an editable install writes beside it is not."""
    return sorted(path.name for path in source.iterdir() if (path / "__init__.py").is_file())


def together_plan(envs: Path, binding: Binding) -> list[Step]:
    """The five packages in one environment, without extras: what a user who
    combines them installs. A conflict here is in the declared ranges."""
    env = envs / "together"
    modules = sorted(module for package in PACKAGES for module in importable(INTEGRATIONS / package / "src"))
    steps = install_steps(env, binding, [editable(package, False) for package in PACKAGES], None)
    imports = "; ".join(f"import {module}" for module in modules)
    return steps + [Step("import the five packages", (env_python(env), "-c", imports))]


def execute(step: Step) -> int:
    return subprocess.run(step.argv, cwd=ROOT, env={**os.environ, **step.env}, check=False).returncode


def show_plan(label: str, steps: Sequence[Step]) -> int:
    """`--plan`: the command of every step, and none of them run."""
    for step in steps:
        shown = " ".join(arg for arg in step.argv if "\n" not in arg)
        print(f"== {label}: {step.name} (planned, not run)\n   {shown}", flush=True)
    return 0


def use_checkout(root: Path) -> None:
    """Read the packages of ROOT instead of this script's own checkout."""
    global ROOT, INTEGRATIONS  # noqa: PLW0603 - the one place the checkout is chosen
    ROOT = root.resolve()
    INTEGRATIONS = ROOT / "integrations"


def run_steps(label: str, steps: Sequence[Step], runner: Callable[[Step], int] = execute) -> int:
    """Run STEPS in order, each exit code printed; stop at the first failure."""
    for step in steps:
        print(f"== {label}: {step.name}", flush=True)
        code = runner(step)
        print(f"== {label}: {step.name}: exit {code}", flush=True)
        if code != 0:
            return code
    return 0


def parse(argv: "Sequence[str] | None") -> argparse.Namespace:
    argv = list(sys.argv[1:] if argv is None else argv)
    cut = argv.index("--") if "--" in argv else len(argv)
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("package", nargs="?", choices=PACKAGES, help="the package whose suite runs")
    parser.add_argument("--together", action="store_true", help="install the five packages in one environment")
    parser.add_argument("--envs", required=True, type=Path, help="directory the environments are created in")
    parser.add_argument("--binding", required=True, help="`floor`, or the path of a velesdb wheel")
    parser.add_argument("--lowest", action="store_true", help="pin every framework at its declared lower bound")
    parser.add_argument("--only", metavar="GLOB", help="run these files of the package's tests/ only")
    parser.add_argument("--plan", action="store_true", help="print the steps, run none")
    parser.add_argument("--root", type=Path, default=ROOT, help="the checkout to read (default: this one)")
    args = parser.parse_args(argv[:cut])
    args.pytest_args = argv[cut + 1:]
    if args.together == (args.package is not None):
        parser.error("name one package, or pass --together")
    if args.together and (args.lowest or args.only or args.pytest_args):
        parser.error("--together installs and imports; it takes no --lowest, --only or pytest argument")
    return args


def main(argv: "Sequence[str] | None" = None) -> int:
    args = parse(argv)
    use_checkout(args.root)
    binding = resolve_binding(args.binding)
    envs = args.envs.resolve()
    carry_out = show_plan if args.plan else run_steps
    if not args.plan:
        envs.mkdir(parents=True, exist_ok=True)
    if args.together:
        return carry_out("together", together_plan(envs, binding))
    steps, constraints = package_plan(args.package, envs, binding, args.lowest, args.only, args.pytest_args)
    label = f"{args.package} (lowest declared versions)" if args.lowest else args.package
    if constraints is not None:
        print(f"== {label}: constraints {' '.join(constraints[1])}", flush=True)
        if not args.plan:
            constraints[0].write_text("\n".join(constraints[1]) + "\n", encoding="utf-8")
    return carry_out(label, steps)


if __name__ == "__main__":
    sys.exit(main())
