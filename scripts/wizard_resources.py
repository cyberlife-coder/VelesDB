"""Where the install wizard's runtime resources are, and which they are.

The wizard reads a few repository files at run time (the daemon installers,
sync-skills.py, sync-agent-hooks.py and the hook sources). A checkout has
them at their repo-relative paths; a PyInstaller build (package_wizard.py)
bundles exactly BUNDLED_RESOURCES and BUNDLED_TREES at those same paths
under its extraction directory, RESOURCE_ROOT.
"""

from __future__ import annotations

import importlib.util
import sys
import types
from pathlib import Path


SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
#: True inside a PyInstaller build (scripts/package_wizard.py).
FROZEN = bool(getattr(sys, "frozen", False))
#: Where the wizard's runtime resources live, at their repo-relative paths:
#: PyInstaller's extraction directory in a packaged build (package_wizard.py
#: bundles them via BUNDLED_RESOURCES), the checkout otherwise.
RESOURCE_ROOT = Path(getattr(sys, "_MEIPASS", REPO_ROOT))


#: Resources the wizard reads at runtime, repo-relative. package_wizard.py
#: bundles exactly these files and trees (plus the skill sources
#: sync-skills.py declares), so a packaged build finds them under
#: RESOURCE_ROOT as a checkout does.
BUNDLED_RESOURCES: tuple[str, ...] = (
    "scripts/install-memory-daemon.sh",
    "scripts/install-memory-daemon.ps1",
    "scripts/sync-skills.py",
    "scripts/sync-agent-hooks.py",
    # The client, path and command halves sync-agent-hooks.py imports from
    # beside itself, and the rename primitive they share.
    "scripts/agent_hooks_registry.py",
    "scripts/agent_hooks_staging.py",
    "scripts/agent_hooks_commands.py",
    "scripts/agent_hooks_renames.py",
)
#: The hook sources sync-agent-hooks.py installs from (its test suite stays out).
BUNDLED_TREES: tuple[str, ...] = (
    "integrations/agent-hooks/claude-code",
    "integrations/agent-hooks/codex",
    "integrations/agent-hooks/windsurf",
    "integrations/agent-hooks/devin",
    "integrations/agent-hooks/shared",
)


def load_script(filename: str) -> types.ModuleType:
    """A bundled script, imported (its name has a dash) rather than run: in a
    packaged build `sys.executable` is the wizard itself, not a Python."""
    path = RESOURCE_ROOT / "scripts" / filename
    spec = importlib.util.spec_from_file_location("velesdb_" + path.stem.replace("-", "_"), path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module
