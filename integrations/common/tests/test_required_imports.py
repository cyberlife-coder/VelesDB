"""A lint: no test is written to skip for want of a required dependency.

The guarantee that a missing one fails the suite is the presence check
every package's conftest runs at session start
(``velesdb_test_support.require_installed``, ``test_required_presence``);
this reads the tests for the skip spellings it knows, so that a test reads
as what it needs.

Every package's suite runs with its own dependencies installed
(``scripts/run-integration-suite.py``). A test module that skips when one
of them does not import (``pytest.importorskip("haystack.components")``,
or ``try: import langchain_velesdb ... except ImportError: pytest.skip``)
turns a broken install into a green run with nothing tested. Only an
extra's package may be missing, and ``velesdb_test_support.require_extra``
decides that. This reads every package's tests, in every directory, and the
``pyproject.toml`` of the package and of every dependency built in this
repository: ``velesdb`` requires ``numpy``, so a test cannot skip without it.

The spellings read: ``importorskip`` however it is
reached (``from pytest import importorskip``, an alias, ``modname=``), an
import of any kind (``import``, ``from``, ``importlib.import_module``,
``__import__``, nested in the ``try``) under a handler that catches an
``ImportError`` (a broad ``except`` does), a ``find_spec`` (the
``skipif(find_spec(...) is None)`` form), and a ``pytest.skip`` at module
level. A form that names its module with anything but a literal, and a
module-level skip, are refused whatever they name: what they skip without
cannot be read.
"""

from __future__ import annotations

import ast
import re
import sys
from pathlib import Path
from typing import Dict, Iterator, List, Set, Tuple

import pytest

if sys.version_info >= (3, 11):
    import tomllib
else:  # pragma: no cover - the 3.10 floor reads it with the same parser
    tomllib = pytest.importorskip("tomli")

REPOSITORY = Path(__file__).resolve().parents[3]
INTEGRATIONS = REPOSITORY / "integrations"
DECIDES = INTEGRATIONS / "common/tests/support/velesdb_test_support.py"
PACKAGES = sorted(path.parent.name for path in INTEGRATIONS.glob("*/pyproject.toml"))
#: The module a distribution installs, where its name does not say it.
MODULES = {"haystack-ai": "haystack", "llama-index-core": "llama_index"}
#: Every distribution built in this repository, by name: its dependencies are required too.
PROJECTS = [*INTEGRATIONS.glob("*/pyproject.toml"), REPOSITORY / "crates" / "velesdb-python" / "pyproject.toml"]
#: A handler that catches an ``ImportError``: it, its subclass, and the broad ones.
CATCHES_IMPORT = {"ImportError", "ModuleNotFoundError", "Exception", "BaseException"}
#: What a skip names when its module cannot be read.
UNREAD = "<a module that is not a literal>"
MODULE_SKIP = "<a module-level pytest.skip>"


def _project(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))["project"]


def _distributions(specs: List[str]) -> Set[str]:
    return {re.split(r"[<>=!~;\[ ]", spec, maxsplit=1)[0].strip().lower() for spec in specs}


def _built_here() -> Dict[str, Path]:
    return {_project(path)["name"].lower(): path for path in PROJECTS}


def _closure(names: Set[str]) -> Set[str]:
    """``names`` and the dependencies of every one built in this repository, recursively."""
    built, seen, pending = _built_here(), set(), list(names)
    while pending:
        name = pending.pop()
        if name not in seen:
            seen.add(name)
            pending.extend(_distributions(_project(built[name]).get("dependencies", [])) if name in built else ())
    return seen


def _required(package: str) -> Set[str]:
    """The top-level modules a package cannot run without: its own and its dependencies', transitively."""
    names = _closure(_distributions(_project(INTEGRATIONS / package / "pyproject.toml")["dependencies"]))
    modules = {MODULES.get(name, name.replace("-", "_")) for name in names}
    return modules | {path.name for path in (INTEGRATIONS / package / "src").iterdir() if (path / "__init__.py").exists()}


def _root(module: str) -> str:
    return module.split(".", 1)[0]


def _called(node: ast.AST) -> "str | None":
    """The name a call calls: ``f`` for ``f(...)``, ``attr`` for ``x.attr(...)``."""
    if not isinstance(node, ast.Call):
        return None
    return getattr(node.func, "id", None) or getattr(node.func, "attr", None)


def _named(call: ast.Call, keyword: str) -> str:
    """The module ``call`` names in its first argument or ``keyword``, or :data:`UNREAD`."""
    given = call.args[0] if call.args else next((k.value for k in call.keywords if k.arg == keyword), None)
    return given.value if isinstance(given, ast.Constant) and isinstance(given.value, str) else UNREAD


def _binds(node: ast.AST, name: str) -> Set[str]:
    """The names ``node`` binds to ``name``: ``from pytest import name as x``, ``x = pytest.name``."""
    if isinstance(node, ast.ImportFrom):
        return {alias.asname or alias.name for alias in node.names if alias.name == name}
    if isinstance(node, ast.Assign):
        return _assigned(node, name)
    return set()


def _assigned(node: ast.Assign, name: str) -> Set[str]:
    if (getattr(node.value, "attr", None) or getattr(node.value, "id", None)) != name:
        return set()
    return {target.id for target in node.targets if isinstance(target, ast.Name)}


def _aliases(tree: ast.AST, name: str) -> Set[str]:
    """``name`` and every name bound to it in ``tree``."""
    return {name}.union(*(_binds(node, name) for node in ast.walk(tree)))


def _catches_import_error(handler: ast.ExceptHandler) -> bool:
    if handler.type is None:
        return True
    caught = handler.type.elts if isinstance(handler.type, ast.Tuple) else [handler.type]
    return any((getattr(name, "id", None) or getattr(name, "attr", None)) in CATCHES_IMPORT for name in caught)


def _imported(node: ast.AST) -> Iterator[str]:
    """The modules ``node`` imports, in any form."""
    if isinstance(node, ast.Import):
        yield from (alias.name for alias in node.names)
    elif isinstance(node, ast.ImportFrom) and not node.level:
        yield node.module or UNREAD
    elif _called(node) in ("import_module", "__import__"):
        yield _named(node, "name")


def _guarded_imports(node: ast.AST) -> Iterator[str]:
    """What a ``try`` that catches an ``ImportError`` imports, however deep in its body."""
    if isinstance(node, ast.Try) and any(_catches_import_error(handler) for handler in node.handlers):
        for inner in node.body:
            for child in ast.walk(inner):
                yield from _imported(child)


def _module_level(node: ast.AST) -> Iterator[ast.AST]:
    """Every node that runs when the module is imported: not inside a function."""
    for child in ast.iter_child_nodes(node):
        if not isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
            yield child
            yield from _module_level(child)


def _skips(tree: ast.AST) -> Iterator[Tuple[int, str]]:
    """Each skip of a test module, with its line and the module it skips without."""
    importorskip = _aliases(tree, "importorskip")
    for node in ast.walk(tree):
        if _called(node) in importorskip:
            yield node.lineno, _named(node, "modname")
        elif _called(node) == "find_spec":
            yield node.lineno, _named(node, "name")
        yield from ((node.lineno, module) for module in _guarded_imports(node))
    skip = _aliases(tree, "skip")
    yield from ((node.lineno, MODULE_SKIP) for node in _module_level(tree) if _called(node) in skip)


def _test_modules(tests: Path) -> List[Path]:
    """Every Python file under ``tests``, in every directory below it, but
    the one that decides the skips (``require_extra``)."""
    return sorted(path for path in tests.rglob("*.py") if path != DECIDES)


def _offences(package: str) -> List[Tuple[str, int, str]]:
    required = _required(package) | {UNREAD, MODULE_SKIP}
    found = []
    for path in _test_modules(INTEGRATIONS / package / "tests"):
        for line, module in _skips(ast.parse(path.read_text(encoding="utf-8"))):
            if _root(module) in required:
                found.append((str(path.relative_to(INTEGRATIONS)), line, module))
    return found


@pytest.mark.parametrize("package", PACKAGES)
def test_no_test_skips_when_a_required_dependency_does_not_import(package):
    assert _offences(package) == []


#: Each form a skip takes, and what the guard reads it skips without.
FORMS = [
    ("import pytest\npytest.importorskip('haystack.components')\n", "haystack.components"),
    ("from pytest import importorskip\nimportorskip('haystack')\n", "haystack"),
    ("from pytest import importorskip as need\nneed('haystack')\n", "haystack"),
    ("import pytest as pt\npt.importorskip('haystack')\n", "haystack"),
    ("import pytest\nneed = pytest.importorskip\nneed('haystack')\n", "haystack"),
    ("import pytest\npytest.importorskip(modname='haystack')\n", "haystack"),
    ("import pytest\nNAME = 'haystack'\npytest.importorskip(NAME)\n", UNREAD),
    ("try:\n    from langchain_velesdb import X\nexcept ImportError:\n    pass\n", "langchain_velesdb"),
    ("try:\n    import numpy\nexcept (ValueError, ModuleNotFoundError):\n    pass\n", "numpy"),
    ("import importlib\ntry:\n    importlib.import_module('numpy')\nexcept ImportError:\n    pass\n", "numpy"),
    ("try:\n    __import__('numpy')\nexcept ImportError:\n    pass\n", "numpy"),
    ("try:\n    import numpy\nexcept Exception:\n    pass\n", "numpy"),
    ("try:\n    import numpy\nexcept:\n    pass\n", "numpy"),
    ("try:\n    if True:\n        import numpy\nexcept ImportError:\n    pass\n", "numpy"),
    (
        "import importlib.util, pytest\n"
        "pytestmark = pytest.mark.skipif(importlib.util.find_spec('numpy') is None, reason='x')\n",
        "numpy",
    ),
    ("from importlib.util import find_spec\nif find_spec('numpy') is None:\n    pass\n", "numpy"),
    ("import pytest\nif True:\n    pytest.skip('no', allow_module_level=True)\n", MODULE_SKIP),
    ("from pytest import skip\nskip('no', allow_module_level=True)\n", MODULE_SKIP),
]


@pytest.mark.parametrize("source, module", FORMS, ids=range(len(FORMS)))
def test_the_guard_reads_every_form_of_a_skip(source, module):
    assert [found for _line, found in _skips(ast.parse(source))] == [module]


def test_a_skip_inside_a_test_and_a_failing_import_are_not_skips_on_import():
    source = (
        "import pytest, importlib\n"
        "import numpy\n"
        "importlib.import_module('numpy')\n"
        "try:\n    import numpy\nexcept ValueError:\n    pass\n"
        "def test_x():\n    pytest.skip('inside a test')\n"
    )

    assert list(_skips(ast.parse(source))) == []


def test_the_required_set_holds_every_dependency_transitively():
    assert {"haystack", "haystack_velesdb", "velesdb", "velesdb_common", "numpy"} <= _required("haystack")
    assert {"llama_index", "llamaindex_velesdb", "numpy"} <= _required("llamaindex")
    assert all("numpy" in _required(package) for package in PACKAGES)


def test_every_test_directory_is_read(tmp_path):
    for relative in ("conftest.py", "test_a.py", "unit/test_b.py", "unit/deep/conftest.py"):
        (tmp_path / relative).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / relative).write_text("", encoding="utf-8")

    assert [path.relative_to(tmp_path).as_posix() for path in _test_modules(tmp_path)] == [
        "conftest.py",
        "test_a.py",
        "unit/deep/conftest.py",
        "unit/test_b.py",
    ]
