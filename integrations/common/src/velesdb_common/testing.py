"""What the integration test suites share: the import of an extra's package.

Each package's suite runs in an environment that holds the extras the
package declares (``scripts/run-integration-suite.py`` installs them and
says so in ``VELESDB_SUITE_EXTRAS``, comma-separated). A test that needs an
extra's package must not skip there: a skip would hide it from CI while the
run passes. Elsewhere (an environment built without the extra) it skips.
Nothing here is imported by the adapters at run time.
"""

from __future__ import annotations

import importlib
import os
from types import ModuleType

__all__ = ["require_extra"]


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
