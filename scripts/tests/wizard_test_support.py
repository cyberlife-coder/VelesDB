"""What the install wizard's test modules (test_velesdb_install_wizard and
test_wizard_*) share: the wizard, loaded once as it runs as a script, and
their fixtures."""

from __future__ import annotations

import importlib.util
import json
import sys
import types
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "velesdb_install_wizard.py"
# the wizard imports its sibling `wizard_release`, as it does when run as a script;
# the repository root makes the shared test helpers importable when run directly
for _root in (SCRIPT_PATH.parent, SCRIPT_PATH.parents[1]):
    if str(_root) not in sys.path:
        sys.path.insert(0, str(_root))


def _load_script() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("velesdb_install_wizard", SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


mod = _load_script()


#: Each JSON layout and the top-level object that holds its servers.
JSON_SECTIONS = (("cursor-json", "mcpServers"), ("cline-json", "mcpServers"), ("claude-desktop-json", "mcpServers"),
                 ("windsurf-json", "mcpServers"), ("devin-envelope", "mcpServers"), ("claude-cli", "mcpServers"),
                 ("zed-context-servers", "context_servers"), ("opencode-mcp", "mcp"))


NEEDS_TOMLLIB = unittest.skipIf(sys.version_info < (3, 11), "only the stdlib TOML parser sees it")


def _make_store(root: Path, dim: int, model: "str | None", points: int = 3) -> Path:
    """A store laid out as velesdb-memory writes it."""
    for name in ("_semantic_memory", "_episodic_memory", "_procedural_memory"):
        (root / name).mkdir(parents=True)
        (root / name / "config.json").write_text(json.dumps({"name": name, "dimension": dim, "point_count": points}))
    if model is not None:
        (root / "embedding-provenance.json").write_text(json.dumps({"model": model, "dimension": dim}))
    return root
