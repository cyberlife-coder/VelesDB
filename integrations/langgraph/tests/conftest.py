"""Every suite stops before collection when a required distribution is missing."""

from __future__ import annotations

from pathlib import Path

from velesdb_common.testing import require_installed


def pytest_sessionstart(session):
    """Stop before any test is collected when a distribution the package
    requires, directly or not, is missing or does not import."""
    require_installed(Path(__file__).resolve().parents[1] / "pyproject.toml")
