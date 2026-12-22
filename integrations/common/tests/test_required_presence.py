"""A suite whose package is missing a required distribution fails at session start.

``test_required_imports`` reads the tests for the spellings of a skip; it
cannot see a spelling it does not know. The guarantee is presence: every
package's ``conftest.py`` calls ``velesdb_test_support.require_installed``
in ``pytest_sessionstart``, which imports every distribution the package
requires, transitively from the installed metadata (the extras a
requirement asks for followed, the others left out, markers evaluated), and stops the session naming each one that is missing
or does not import, before any test is collected.
"""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

import velesdb_test_support
from velesdb_test_support import require_installed


def _dist(site: Path, name: str, requires=(), modules=None, body: str = "") -> None:
    info = site / f"{name.replace('-', '_')}-1.0.dist-info"
    info.mkdir(parents=True)
    lines = [f"Metadata-Version: 2.1\nName: {name}\nVersion: 1.0\n"]
    lines += [f"Requires-Dist: {spec}\n" for spec in requires]
    (info / "METADATA").write_text("".join(lines), encoding="utf-8")
    record = []
    for module in modules if modules is not None else [name.replace("-", "_")]:
        package = site / module
        package.mkdir()
        (package / "__init__.py").write_text(body, encoding="utf-8")
        record.append(f"{module}/__init__.py,,\n")
    (info / "RECORD").write_text("".join(record), encoding="utf-8")


def _project(tmp_path: Path, *requires: str) -> Path:
    project = tmp_path / "project"
    project.mkdir()
    listed = ", ".join(f'"{spec}"' for spec in requires)
    (project / "pyproject.toml").write_text(
        f'[project]\nname = "under-test"\nversion = "1.0"\ndependencies = [{listed}]\n'
        '[project.optional-dependencies]\ndev = ["devonly-dist"]\n',
        encoding="utf-8",
    )
    return project / "pyproject.toml"


@pytest.fixture
def site(tmp_path, monkeypatch):
    found = tmp_path / "site"
    found.mkdir()
    monkeypatch.syspath_prepend(str(found))
    yield found
    for name in [module for module in sys.modules if module.startswith(("rq_", "rq-"))]:
        del sys.modules[name]


def _stops(pyproject: Path) -> str:
    with pytest.raises(pytest.UsageError) as stopped:
        require_installed(pyproject)
    return str(stopped.value)


def test_every_required_distribution_imports_and_the_session_goes_on(tmp_path, site):
    _dist(site, "rq-top", ["rq-under", 'rq-never ; extra == "x"', 'rq-old ; python_version < "3"'])
    _dist(site, "rq-under")

    assert require_installed(_project(tmp_path, "rq-top>=1.0")) == ["rq-top", "rq-under"]


def test_a_missing_transitive_distribution_stops_the_session_by_name(tmp_path, site):
    _dist(site, "rq-top", ["rq-gone>=2"])

    message = _stops(_project(tmp_path, "rq-top"))

    assert "rq-gone (required by rq-top) is not installed" in message, message
    assert "under-test" in message, message


def test_a_distribution_that_does_not_import_stops_the_session_by_name(tmp_path, site):
    _dist(site, "rq-top", ["rq-broken"])
    _dist(site, "rq-broken", body="raise ImportError('blocked')\n")

    message = _stops(_project(tmp_path, "rq-top"))

    assert "rq-broken (required by rq-top) does not import: rq_broken: blocked" in message, message


def test_a_blocked_import_is_read_as_missing(tmp_path, site, monkeypatch):
    _dist(site, "rq-top", ["rq-blocked"])
    _dist(site, "rq-blocked")

    class _Block:
        def find_spec(self, name, path=None, target=None):
            if name == "rq_blocked":
                raise ModuleNotFoundError(f"No module named {name!r} (blocked)")
            return None

    monkeypatch.setattr(sys, "meta_path", [_Block(), *sys.meta_path])

    message = _stops(_project(tmp_path, "rq-top"))

    assert "rq-blocked (required by rq-top) does not import" in message, message


def test_every_failure_is_named_in_one_stop(tmp_path, site):
    _dist(site, "rq-top", ["rq-gone", "rq-broken"])
    _dist(site, "rq-broken", body="raise RuntimeError('half installed')\n")

    message = _stops(_project(tmp_path, "rq-top", "rq-also-gone"))

    for name in ("rq-gone", "rq-broken", "rq-also-gone"):
        assert name in message, message


def test_an_extra_is_never_required(tmp_path, site):
    _dist(site, "rq-top")

    assert "devonly-dist" not in require_installed(_project(tmp_path, "rq-top"))


def test_an_extra_a_requirement_asks_for_is_walked(tmp_path, site):
    # sqlalchemy[asyncio] brings greenlet: a requirement's extras are required.
    _dist(site, "rq-top", ["rq-base[speed]>=1"])
    _dist(site, "rq-base", ['rq-fast ; extra == "speed"', 'rq-slow ; extra == "other"'])

    message = _stops(_project(tmp_path, "rq-top"))

    assert "rq-fast (required by rq-base[speed]) is not installed" in message, message
    assert "rq-slow" not in message, message


def test_a_distribution_asked_for_with_and_without_an_extra_is_walked_for_both(tmp_path, site):
    _dist(site, "rq-top", ["rq-base", "rq-mid"])
    _dist(site, "rq-mid", ["rq-base[speed]"])
    _dist(site, "rq-base", ['rq-fast ; extra == "speed"'])
    _dist(site, "rq-fast")

    assert require_installed(_project(tmp_path, "rq-top")) == ["rq-base", "rq-fast", "rq-mid", "rq-top"]


def test_a_namespace_package_imports_its_portion(tmp_path, site):
    _dist(site, "rq-ns-core", modules=[])
    (site / "rq_ns" / "core").mkdir(parents=True)
    (site / "rq_ns" / "core" / "__init__.py").write_text("raise ImportError('core missing')\n", encoding="utf-8")
    info = site / "rq_ns_core-1.0.dist-info"
    (info / "RECORD").write_text("rq_ns/core/__init__.py,,\n", encoding="utf-8")

    message = _stops(_project(tmp_path, "rq-ns-core"))

    assert "rq_ns.core: core missing" in message, message


def test_a_project_of_this_repository_run_from_source_is_read_from_its_pyproject():
    common = Path(velesdb_test_support.__file__).resolve().parents[2] / "pyproject.toml"

    assert {"velesdb", "numpy"} <= set(require_installed(common))


@pytest.mark.parametrize("package", ["common", "langchain", "llamaindex", "haystack", "langgraph"])
def test_every_package_checks_at_session_start(package):
    conftest = Path(__file__).resolve().parents[2] / package / "tests" / "conftest.py"

    text = conftest.read_text(encoding="utf-8")
    assert "def pytest_sessionstart" in text and "require_installed(" in text, conftest
