"""No integration package ships what only its tests use.

The suites' shared helpers live in ``integrations/common/tests/support``,
which ``integrations/pytest.ini`` puts on every suite's path. A module that
imports a test framework, or is named as a test, belongs there: under
``src/`` it is in the wheel of every user.
"""

from __future__ import annotations

import ast
from pathlib import Path

INTEGRATIONS = Path(__file__).resolve().parents[2]
FRAMEWORKS = {"pytest", "unittest"}


def _imported(module: Path) -> set:
    """The top-level names ``module`` imports, wherever it does."""
    found = set()
    for node in ast.walk(ast.parse(module.read_text(encoding="utf-8"))):
        if isinstance(node, ast.Import):
            found |= {alias.name.partition(".")[0] for alias in node.names}
        elif isinstance(node, ast.ImportFrom) and not node.level:
            found.add(node.module.partition(".")[0])
    return found


def test_no_shipped_module_is_test_support():
    shipped = {path for path in INTEGRATIONS.glob("*/src/**/*.py") if ".egg-info" not in str(path)}
    assert len({path.relative_to(INTEGRATIONS).parts[0] for path in shipped}) == 5, "every package was read"
    support = sorted(str(path.relative_to(INTEGRATIONS)) for path in shipped
                     if path.stem.startswith("test") or path.stem == "conftest" or _imported(path) & FRAMEWORKS)
    assert support == []


def test_the_suites_helpers_are_on_the_declared_path():
    declared = (INTEGRATIONS / "pytest.ini").read_text(encoding="utf-8")
    assert "pythonpath = common/tests/support\n" in declared
    assert {path.name for path in (INTEGRATIONS / "common/tests/support").glob("*.py")} == {
        "velesdb_test_bindings.py", "velesdb_test_remedies.py", "velesdb_test_support.py"}
