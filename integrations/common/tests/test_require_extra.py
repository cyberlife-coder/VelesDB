"""A test that needs an extra's package fails where the extra is installed.

Review r6 L3: the suite runner tells each suite which extras its
environment holds (``VELESDB_SUITE_EXTRAS``), but only the LangChain
conftest read it, for its memory tests. ``test_graph_rest_answer.py`` kept
``pytest.importorskip("requests")``: with the ``rest`` extra installed and
``requests`` failing to import, the REST answer tests were skipped in CI
and the run passed. Every such import now goes through
``velesdb_common.testing.require_extra``: a failure where the extra is
declared, a skip elsewhere (a bare environment without the extra).
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

import pytest

from velesdb_common.testing import require_extra

TESTS = Path(__file__).resolve().parent


def test_where_the_extra_is_installed_a_failed_import_is_a_usage_error(monkeypatch):
    monkeypatch.setenv("VELESDB_SUITE_EXTRAS", "dev,rest")
    monkeypatch.setitem(sys.modules, "requests", None)

    # BaseException: a skip raised here must fail this test, not skip it.
    with pytest.raises(BaseException) as refused:
        require_extra("requests", "rest")

    assert isinstance(refused.value, pytest.UsageError), repr(refused.value)
    assert "the rest extra is installed" in str(refused.value)
    assert "VELESDB_SUITE_EXTRAS" in str(refused.value)


def test_elsewhere_a_failed_import_skips(monkeypatch):
    monkeypatch.setenv("VELESDB_SUITE_EXTRAS", "dev")
    monkeypatch.setitem(sys.modules, "requests", None)

    with pytest.raises(pytest.skip.Exception, match="needs the rest extra"):
        require_extra("requests", "rest")


def test_a_module_that_imports_is_returned(monkeypatch):
    monkeypatch.setenv("VELESDB_SUITE_EXTRAS", "rest")

    assert require_extra("json", "rest") is __import__("json")


def _run_the_rest_suite(tmp_path: Path, extras: str) -> "subprocess.CompletedProcess[str]":
    """Run test_graph_rest_answer.py with ``requests`` failing to import."""
    blocker = tmp_path / "blocked" / "requests"
    blocker.mkdir(parents=True)
    (blocker / "__init__.py").write_text('raise ImportError("requests is blocked")\n', encoding="utf-8")
    # No plugin is autoloaded: one that imports requests (langsmith's, where
    # LangChain shares the environment) would fail before the test file.
    environment = dict(os.environ, VELESDB_SUITE_EXTRAS=extras, PYTEST_DISABLE_PLUGIN_AUTOLOAD="1")
    environment["PYTHONPATH"] = os.pathsep.join(filter(None, [str(blocker.parent), environment.get("PYTHONPATH")]))
    return subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", str(TESTS / "test_graph_rest_answer.py")],
        capture_output=True,
        text=True,
        cwd=tmp_path,
        env=environment,
        timeout=300,
        check=False,
    )


def test_the_rest_answer_tests_fail_without_requests_where_rest_is_installed(tmp_path):
    result = _run_the_rest_suite(tmp_path, "dev,rest")

    assert result.returncode != 0, result.stdout + result.stderr
    assert "the rest extra is installed" in result.stdout + result.stderr


def test_the_rest_answer_tests_skip_without_requests_elsewhere(tmp_path):
    result = _run_the_rest_suite(tmp_path, "")

    # Every test of the file skipped: pytest says "no tests ran" (exit 5).
    assert result.returncode == 5, result.stdout + result.stderr
    assert "1 skipped" in result.stdout
