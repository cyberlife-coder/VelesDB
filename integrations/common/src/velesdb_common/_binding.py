"""The compiled ``velesdb`` binding, as these packages meet it.

One floor (``FLOOR``, the ``velesdb>=`` every ``pyproject.toml`` here
declares) and one place that decides whether the binding is there. Nothing
in these packages answers in the binding's stead: a name the floor exports
is imported, and a binding that lacks it fails the import with the floor
it misses, instead of a literal copy of what core would have said.
"""

from __future__ import annotations

from types import ModuleType
from typing import Any, Tuple

FLOOR = "8.2.0"


def load_binding() -> ModuleType:
    """Import ``velesdb``.

    Raises:
        ImportError: naming the package to install, when ``velesdb`` is not
            installed. A binding that is installed and fails to load — a
            missing shared library, a dependency of its own — raises its
            own error, untouched: telling the user to install what is
            already there would hide the cause.
    """
    try:
        import velesdb
    except ModuleNotFoundError as exc:
        if exc.name != "velesdb":
            raise
        raise ImportError(
            "The 'velesdb' package is not installed. "
            f"Install it with: pip install 'velesdb>={FLOOR}'"
        ) from exc
    return velesdb


def binding_names(*names: str) -> Tuple[Any, ...]:
    """The binding's attributes ``names``, every one of which the floor exports.

    Raises:
        ImportError: when the installed binding lacks one — it is older than
            the floor — naming its version and the floor.
    """
    binding = load_binding()
    missing = [name for name in names if not hasattr(binding, name)]
    if missing:
        version = getattr(binding, "__version__", "of unknown version")
        raise ImportError(
            f"The installed velesdb ({version}) does not provide "
            f"{', '.join(missing)}: these packages need velesdb>={FLOOR}. "
            f"Upgrade it with: pip install -U 'velesdb>={FLOOR}'"
        )
    return tuple(getattr(binding, name) for name in names)
