"""A required dependency that is missing fails a suite; it never skips it (review r7 N2).

Every package's suite runs with its own dependencies installed
(``scripts/run-integration-suite.py``). A test module that skips when one
of them does not import (``pytest.importorskip("haystack.components")``,
or ``try: import langchain_velesdb ... except ImportError: pytest.skip``)
turns a broken install into a green run with nothing tested. Only an
extra's package may be missing, and ``velesdb_common.testing.require_extra``
decides that. This reads every package's tests and its ``pyproject.toml``.
"""

from __future__ import annotations

import ast
import re
import sys
from pathlib import Path
from typing import Iterator, List, Set, Tuple

import pytest

if sys.version_info >= (3, 11):
    import tomllib
else:  # pragma: no cover - the 3.10 floor reads it with the same parser
    tomllib = pytest.importorskip("tomli")

INTEGRATIONS = Path(__file__).resolve().parents[2]
PACKAGES = sorted(path.parent.name for path in INTEGRATIONS.glob("*/pyproject.toml"))
#: The module a distribution installs, where its name does not say it.
MODULES = {"haystack-ai": "haystack", "llama-index-core": "llama_index"}


def _required(package: str) -> Set[str]:
    """The top-level modules a package cannot run without: its own and its dependencies'."""
    project = tomllib.loads((INTEGRATIONS / package / "pyproject.toml").read_text(encoding="utf-8"))["project"]
    names = {re.split(r"[<>=!~;\[ ]", spec, maxsplit=1)[0].strip().lower() for spec in project["dependencies"]}
    modules = {MODULES.get(name, name.replace("-", "_")) for name in names}
    return modules | {path.name for path in (INTEGRATIONS / package / "src").iterdir() if (path / "__init__.py").exists()}


def _root(module: str) -> str:
    return module.split(".", 1)[0]


def _skips_on_import(node: ast.AST) -> Iterator[str]:
    """The modules ``node`` skips without: ``importorskip`` and ``except ImportError``."""
    skipped = _importorskip_of(node)
    if skipped is not None:
        yield skipped
    if isinstance(node, ast.Try) and any(_catches_import_error(handler) for handler in node.handlers):
        for statement in node.body:
            yield from _imported(statement)


def _importorskip_of(node: ast.AST) -> "str | None":
    """The module a ``pytest.importorskip("...")`` call names, if ``node`` is one."""
    if not (isinstance(node, ast.Call) and getattr(node.func, "attr", None) == "importorskip" and node.args):
        return None
    first = node.args[0]
    return first.value if isinstance(first, ast.Constant) and isinstance(first.value, str) else None


def _catches_import_error(handler: ast.ExceptHandler) -> bool:
    caught = handler.type.elts if isinstance(handler.type, ast.Tuple) else [handler.type]
    return any(getattr(name, "id", None) in ("ImportError", "ModuleNotFoundError") for name in caught)


def _imported(statement: ast.stmt) -> Iterator[str]:
    if isinstance(statement, ast.Import):
        yield from (alias.name for alias in statement.names)
    elif isinstance(statement, ast.ImportFrom) and statement.module and not statement.level:
        yield statement.module


def _offences(package: str) -> List[Tuple[str, int, str]]:
    required = _required(package)
    found = []
    for path in sorted((INTEGRATIONS / package / "tests").glob("*.py")):
        for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            for module in _skips_on_import(node):
                if _root(module) in required:
                    found.append((path.name, node.lineno, module))
    return found


@pytest.mark.parametrize("package", PACKAGES)
def test_no_test_skips_when_a_required_dependency_does_not_import(package):
    assert _offences(package) == []


def test_the_guard_reads_both_forms():
    source = (
        "import pytest\n"
        "pytest.importorskip('haystack.components')\n"
        "try:\n    from langchain_velesdb import X\nexcept ImportError:\n    pytest.skip('x')\n"
        "try:\n    import numpy\nexcept (ValueError, ModuleNotFoundError):\n    pass\n"
    )
    found = [module for node in ast.walk(ast.parse(source)) for module in _skips_on_import(node)]

    assert sorted(found) == ["haystack.components", "langchain_velesdb", "numpy"]
    assert {"haystack", "haystack_velesdb", "velesdb", "velesdb_common"} <= _required("haystack")
    assert {"llama_index", "llamaindex_velesdb"} <= _required("llamaindex")
