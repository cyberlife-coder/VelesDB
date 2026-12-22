"""The contract between these packages and the compiled ``velesdb`` binding.

One floor, declared by every package; one place that decides whether the
binding is there; no code path for a binding older than the floor.
"""

from __future__ import annotations

import ast
import os
import re
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

from velesdb_common import _binding

INTEGRATIONS = Path(__file__).resolve().parents[2]
PACKAGES = ("common", "langchain", "llamaindex", "haystack", "langgraph")
COMMON_SRC = INTEGRATIONS / "common" / "src"


def _declared_floor(package: str) -> str:
    text = (INTEGRATIONS / package / "pyproject.toml").read_text(encoding="utf-8")
    floors = re.findall(r'^\s*"velesdb>=([0-9.]+)",\s*$', text, flags=re.MULTILINE)
    assert len(floors) == 1, f"{package} must declare velesdb once, as a floor"
    return floors[0]


@pytest.mark.parametrize("package", PACKAGES)
def test_every_package_declares_the_one_floor(package):
    assert _declared_floor(package) == _binding.FLOOR


def test_the_binding_is_loaded_in_one_place():
    import velesdb

    assert _binding.load_binding() is velesdb


def _catches_import_error(handler: ast.ExceptHandler) -> bool:
    caught = handler.type
    names = caught.elts if isinstance(caught, ast.Tuple) else [caught]
    wanted = {"ImportError", "ModuleNotFoundError", "Exception", "BaseException"}
    return caught is None or any(isinstance(n, ast.Name) and n.id in wanted for n in names)


def _imports_the_binding(node: ast.stmt) -> bool:
    if isinstance(node, ast.Import):
        return any(alias.name.split(".")[0] == "velesdb" for alias in node.names)
    return isinstance(node, ast.ImportFrom) and (node.module or "").split(".")[0] == "velesdb"


def _guarded_binding_imports(path: Path) -> list[int]:
    tree = ast.parse(path.read_text(encoding="utf-8"))
    return [
        node.lineno
        for node in ast.walk(tree)
        if isinstance(node, ast.Try)
        and any(_catches_import_error(h) for h in node.handlers)
        and any(_imports_the_binding(stmt) for stmt in node.body)
    ]


def test_one_place_catches_a_failed_binding_import():
    """A second ``try: import velesdb / except ImportError`` is how an
    adapter came to answer without the binding, or to tell the user to
    install a binding that was installed and broken."""
    allowed = COMMON_SRC / "velesdb_common" / "_binding.py"
    offenders = {
        str(path.relative_to(INTEGRATIONS)): lines
        for package in PACKAGES
        for path in sorted((INTEGRATIONS / package / "src").rglob("*.py"))
        if path != allowed and (lines := _guarded_binding_imports(path))
    }
    assert offenders == {}
    assert _guarded_binding_imports(allowed), "the guard must still see the one place"


def _run_with_fake_binding(tmp_path: Path, binding_source: str, statement: str):
    """Run ``statement`` in a fresh interpreter whose ``velesdb`` is a fake."""
    fake = tmp_path / "fake"
    (fake / "velesdb").mkdir(parents=True)
    (fake / "velesdb" / "__init__.py").write_text(textwrap.dedent(binding_source), "utf-8")
    env = dict(os.environ, PYTHONPATH=os.pathsep.join([str(fake), str(COMMON_SRC)]))
    return subprocess.run(
        [sys.executable, "-c", statement], env=env, capture_output=True, text=True, check=False
    )


def test_a_binding_older_than_the_floor_fails_the_import_and_says_so(tmp_path):
    """No degraded mode: a binding that lacks a name the floor exports is
    not answered around with a literal copy of what core would have said."""
    done = _run_with_fake_binding(
        tmp_path,
        """
        __version__ = "7.9.0"
        DISTANCE_METRICS = ["cosine"]
        STORAGE_MODES = ["full"]
        CONDITION_TYPES = ["eq"]
        """,
        "import velesdb_common",
    )
    assert done.returncode != 0
    assert "ImportError" in done.stderr
    assert f"velesdb>={_binding.FLOOR}" in done.stderr
    assert "7.9.0" in done.stderr


def test_a_broken_binding_is_reported_as_what_it_is(tmp_path):
    """The binding is installed and fails to load: the cause reaches the
    user, not an invitation to install what is already there."""
    done = _run_with_fake_binding(
        tmp_path,
        "raise ImportError('libveles.so: undefined symbol: PyInit')",
        "import velesdb_common",
    )
    assert done.returncode != 0
    assert "undefined symbol" in done.stderr
    assert "pip install" not in done.stderr


def test_a_missing_dependency_of_the_binding_is_not_a_missing_binding(tmp_path):
    done = _run_with_fake_binding(
        tmp_path, "import a_module_the_binding_needs", "import velesdb_common"
    )
    assert done.returncode != 0
    assert "a_module_the_binding_needs" in done.stderr
    assert "pip install" not in done.stderr


def test_no_binding_names_the_package_to_install(tmp_path):
    env = dict(os.environ, PYTHONPATH=str(COMMON_SRC))
    done = subprocess.run(
        [sys.executable, "-S", "-c", "import velesdb_common"],
        env=env, capture_output=True, text=True, check=False,
    )
    assert done.returncode != 0
    assert f"pip install 'velesdb>={_binding.FLOOR}'" in done.stderr


def test_a_binding_without_cores_fusion_grammar_fails_the_import(tmp_path):
    """``fusion`` once dispatched strategy names itself for such a wheel."""
    done = _run_with_fake_binding(
        tmp_path,
        """
        __version__ = "7.9.0"
        DISTANCE_METRICS = STORAGE_MODES = CONDITION_TYPES = []
        validate_search_quality = metric_normalize = hash_id = metric_higher_is_better = len
        """,
        "import velesdb_common.fusion",
    )
    assert done.returncode != 0
    assert "FusionStrategy" in done.stderr
    assert f"velesdb>={_binding.FLOOR}" in done.stderr


_OLDER_WHEEL_SHAPES = (
    re.compile(r"\b(?:getattr|hasattr)\(\s*_?velesdb\b"),
    re.compile(r"_FALLBACK_|_literal_fusion_strategy|_unsupported\(|_shape_drift\("),
    re.compile(r"requires velesdb\s*[>=]"),
)


def test_no_source_probes_the_binding_for_what_the_floor_guarantees():
    """The shapes the degraded modes were written in: a ``getattr`` /
    ``hasattr`` on the binding, a literal fallback table, a tool that
    answers "requires velesdb > x" at call time."""
    allowed = COMMON_SRC / "velesdb_common" / "_binding.py"
    offenders = [
        f"{path.relative_to(INTEGRATIONS)}:{number}: {line.strip()}"
        for package in PACKAGES
        for path in sorted((INTEGRATIONS / package / "src").rglob("*.py"))
        if path != allowed
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1)
        if any(shape.search(line) for shape in _OLDER_WHEEL_SHAPES)
    ]
    assert offenders == []
