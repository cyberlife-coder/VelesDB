"""The README's export tables name what the adapters import.

``velesdb-common`` is the contract layer of the four adapter packages. A
helper an adapter imports and the README does not describe is a part of
that contract nobody can find without reading the callers.
"""

from __future__ import annotations

import ast
import re
from pathlib import Path
from typing import Set

import pytest

INTEGRATIONS = Path(__file__).resolve().parents[2]
README = (INTEGRATIONS / "common" / "README.md").read_text(encoding="utf-8")
# langgraph-velesdb imports nothing from this package: it calls the binding only.
ADAPTERS = ("langchain", "llamaindex", "haystack")


def imported_from_common(package: str) -> Set[str]:
    """Every name ``package`` imports from ``velesdb_common`` or a module of it."""
    names: Set[str] = set()
    for path in (INTEGRATIONS / package / "src").rglob("*.py"):
        for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            if isinstance(node, ast.ImportFrom) and (node.module or "").split(".")[0] == "velesdb_common":
                names.update(alias.name for alias in node.names if _is_an_export(alias.name))
    return names


def _is_an_export(name: str) -> bool:
    """A star import and a module dunder (``__all__``) name no helper."""
    return name != "*" and not name.startswith("__")


def described(name: str) -> bool:
    """Whether a table row of the README names ``name`` in its first cell."""
    return re.search(rf"^\|[^|\n]*`{re.escape(name)}`[^|\n]*\|", README, re.M) is not None


@pytest.mark.parametrize("package", ADAPTERS)
def test_every_name_an_adapter_imports_has_a_row(package):
    imported = imported_from_common(package)
    assert imported, f"{package} imports nothing from velesdb_common: the scan is broken"

    modules = {path.stem for path in (INTEGRATIONS / "common" / "src" / "velesdb_common").glob("*.py")}
    missing = sorted(name for name in imported - modules if not described(name))

    assert missing == []
