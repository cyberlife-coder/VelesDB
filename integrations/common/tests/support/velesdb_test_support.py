"""What the integration test suites share: their required distributions, and an extra's package.

Every package's ``tests/conftest.py`` calls :func:`require_installed` in
``pytest_sessionstart``: a required distribution that is missing or does
not import stops the session by name before any test is collected, so a
test cannot skip for want of one, however the skip is spelled.

Each package's suite runs in an environment that holds the extras the
package declares (``scripts/run-integration-suite.py`` installs them and
says so in ``VELESDB_SUITE_EXTRAS``, comma-separated). A test that needs an
extra's package must not skip there: a skip would hide it from CI while the
run passes. Elsewhere (an environment built without the extra) it skips.
"""

from __future__ import annotations

import importlib
import importlib.metadata
import os
import sys
import warnings
from pathlib import Path
from types import ModuleType
from typing import TYPE_CHECKING, Callable, Dict, Iterable, List, Optional, Sized, Tuple

if TYPE_CHECKING:  # pragma: no cover
    from packaging.requirements import Requirement

__all__ = ["assert_the_engine_decides", "require_extra", "require_installed"]

#: Top-level names a distribution may ship that are not its code.
_NOT_CODE = frozenset({"tests", "test", "docs", "examples", "benchmarks"})


def assert_the_engine_decides(read: Callable[[], Sized]) -> None:
    """``read``, asked for more rows than are stored, reaches the engine.

    The engine answers with what it holds (velesdb 8.2.0 and older), or
    refuses with its result-ceiling error (later ones). An error of the
    integration's own is a failure.
    """
    import velesdb

    try:
        found = read()
    except velesdb.VelesDBError as refusal:
        assert "VELES-027" in str(refusal), refusal
    else:
        assert len(found) >= 1


def require_extra(module: str, extra: str) -> ModuleType:
    """Import ``module``, which the package's ``extra`` brings, for a test.

    Returns:
        The module.

    Raises:
        pytest.UsageError: ``extra`` is in ``VELESDB_SUITE_EXTRAS`` and
            ``module`` does not import: the suite stops instead of skipping.
        pytest.skip.Exception: ``extra`` is not declared there and
            ``module`` does not import (as ``pytest.importorskip``).
    """
    import pytest

    if extra not in os.environ.get("VELESDB_SUITE_EXTRAS", "").split(","):
        return pytest.importorskip(module, reason=f"needs the {extra} extra ({module} does not import)")
    try:
        return importlib.import_module(module)
    except ImportError as exc:
        raise pytest.UsageError(
            f"the {extra} extra is installed (VELESDB_SUITE_EXTRAS) and brings {module}, "
            f"which does not import ({exc}): the tests that need it would be skipped, so "
            "the suite does not run"
        ) from exc


def require_installed(pyproject: Path) -> List[str]:
    """Import every distribution the project at ``pyproject`` requires, transitively.

    The project's ``dependencies`` are read from ``pyproject``; each
    distribution they name, and each one those require, from its installed
    metadata (``importlib.metadata.requires``): the extras a requirement asks
    for are followed (``sqlalchemy[asyncio]`` brings greenlet), the others
    left out, and environment markers evaluated. A project of this repository run from
    its source tree, with no installed metadata, is read from its own
    ``pyproject.toml``. Every distribution found is imported: each
    top-level package or module it installs (the portion of a namespace
    package, such as ``llama_index.core``).

    Returns:
        The names of the distributions imported, sorted.

    Raises:
        pytest.UsageError: naming every required distribution that is not
            installed or does not import, with what requires it.
    """
    import pytest

    found, failures = _walk(pyproject)
    if failures:
        raise pytest.UsageError(
            f"{_project(pyproject)['name']} cannot be tested: "
            + "; ".join(failures)
            + ". Install the package's dependencies (scripts/run-integration-suite.py does)"
        )
    return sorted(found)


def _walk(pyproject: Path) -> Tuple[Dict[str, str], List[str]]:
    """Every required distribution, by what requires it, and every failure.

    A requirement's extras are followed (``sqlalchemy[asyncio]`` requires
    what ``sqlalchemy`` requires with ``extra == "asyncio"``: greenlet);
    each distribution is walked once per extra asked of it.
    """
    from packaging.requirements import Requirement

    root = _project(pyproject)
    local = _local_projects(pyproject.resolve().parents[1])
    pending = [(Requirement(spec), root["name"], "") for spec in root.get("dependencies", [])]
    found: Dict[str, str] = {}
    walked: set = set()
    failures: List[str] = []
    while pending:
        requirement, owner, extra = pending.pop(0)
        name = _required_name(requirement, extra)
        asked = _newly_asked(name, requirement, walked)
        if not asked:
            continue
        if name not in found:
            found[name] = owner
            failures += _failures(name, owner, local)
        requires = _distribution(name, local)[0]
        pending += [(Requirement(spec), _asked_as(name, wanted), wanted) for wanted in asked for spec in requires]
    return found, failures


def _newly_asked(name: Optional[str], requirement: "Requirement", walked: set) -> List[str]:
    """The extras of ``name`` (``""`` for none) this requirement asks for
    that are not walked yet, now marked walked; none for ``name`` ``None``."""
    if name is None:
        return []
    asked = [wanted for wanted in ("", *sorted(requirement.extras)) if (name, wanted) not in walked]
    walked.update((name, wanted) for wanted in asked)
    return asked


def _asked_as(name: str, extra: str) -> str:
    """How a requirement's owner is named: ``sqlalchemy[asyncio]`` for an extra's."""
    return f"{name}[{extra}]" if extra else name


def _failures(name: str, owner: str, local: Dict[str, Path]) -> List[str]:
    """Why ``name`` is missing or does not import, naming ``owner``; empty if it imports."""
    _requires, modules, failure = _distribution(name, local)
    failure = failure or _import_failure(modules)
    return [] if failure is None else [f"{name} (required by {owner}) {failure}"]


def _required_name(requirement: "Requirement", extra: str) -> Optional[str]:
    """The distribution ``requirement`` names, unless this environment does not
    need it: its marker is not met with ``extra`` (``""`` outside an extra's
    requirements, so an extra nobody asked for is left out)."""
    from packaging.utils import canonicalize_name

    if requirement.marker is not None and not requirement.marker.evaluate({"extra": extra}):
        return None
    return canonicalize_name(requirement.name)


def _distribution(name: str, local: Dict[str, Path]) -> Tuple[List[str], List[str], Optional[str]]:
    """``(requires, modules, failure)`` of one distribution."""
    try:
        dist = importlib.metadata.distribution(name)
    except importlib.metadata.PackageNotFoundError:
        if name not in local:
            return [], [], "is not installed"
        source = local[name]
        packages = sorted(path.parent.name for path in (source.parent / "src").glob("*/__init__.py"))
        return list(_project(source).get("dependencies", [])), packages, None
    return list(dist.requires or []), _modules(dist, name), None


def _modules(dist: "importlib.metadata.Distribution", name: str) -> List[str]:
    """The top-level code a distribution installs, read from its file list:
    its outermost packages (a namespace package's portion, ``llama_index.core``)
    and its top-level modules, the private ones (``_yaml``) left out."""
    packages: set = set()
    singles: set = set()
    for parts in (file.parts for file in dist.files or ()):
        package, single = _entry(parts)
        packages |= package
        singles |= single
    public = sorted(module for module in _outermost(packages) | singles if _public(module))
    return public or [name.replace("-", "_")]


def _outermost(packages: set) -> set:
    """The packages no other one of ``packages`` holds."""
    return {package for package in packages if not _prefixes(package) & packages}


def _entry(parts: Tuple[str, ...]) -> Tuple[set, set]:
    """``({package}, set())`` for a package's ``__init__.py``,
    ``(set(), {module})`` for a top-level module, else two empty sets."""
    if not _is_code(parts):
        return set(), set()
    if parts[-1] == "__init__.py":
        return {".".join(parts[:-1])}, set()
    if len(parts) == 1 and parts[0].endswith(".py"):
        return set(), {parts[0][: -len(".py")]}
    return set(), set()


def _public(module: str) -> bool:
    return all(part.isidentifier() for part in module.split(".")) and not module.startswith("_")


def _is_code(parts: Tuple[str, ...]) -> bool:
    """Whether a file installed at ``parts`` may be code: inside site-packages,
    under directories that are names, and not a test or documentation tree."""
    return ".." not in parts and all(part.isidentifier() for part in parts[:-1]) and parts[0] not in _NOT_CODE


def _prefixes(package: str) -> set:
    """The packages ``package`` sits in: ``a`` and ``a.b`` for ``a.b.c``."""
    parts = package.split(".")
    return {".".join(parts[:end]) for end in range(1, len(parts))}


def _import_failure(modules: Iterable[str]) -> Optional[str]:
    """Why one of ``modules`` does not import, or ``None``."""
    for module in modules:
        try:
            with warnings.catch_warnings():
                # A dependency's import-time warning is not this suite's to raise.
                warnings.simplefilter("ignore")
                importlib.import_module(module)
        except Exception as exc:  # noqa: BLE001 - any failure to import is named
            return f"does not import: {module}: {exc}"
    return None


def _local_projects(integrations: Path) -> Dict[str, Path]:
    """This repository's projects by distribution name, for a run from source."""
    from packaging.utils import canonicalize_name

    projects = [*integrations.glob("*/pyproject.toml"), integrations.parent / "crates" / "velesdb-python" / "pyproject.toml"]
    return {canonicalize_name(_project(path)["name"]): path for path in projects if path.is_file()}


def _project(pyproject: Path) -> dict:
    if sys.version_info >= (3, 11):
        import tomllib
    else:  # pragma: no cover - pytest brings tomli below 3.11
        import tomli as tomllib
    return tomllib.loads(pyproject.read_text(encoding="utf-8"))["project"]
