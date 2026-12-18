"""What the install wizard's test modules (test_velesdb_install_wizard and
test_wizard_*) share: the wizard, loaded once as it runs as a script, and
their fixtures.

SCRATCH is their one shared module fixture: each module sets
`setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave`. The harness
CLIs are already behind the package's logging shims (scripts/tests/__init__),
and the wizard also reads the configs under the home it scans, Path.home() by
default (build_plan, main): SCRATCH points HOME there at a scratch directory,
so no test reads the developer's own configs."""

from __future__ import annotations

import atexit
import importlib.util
import json
import os
import shutil
import sys
import tempfile
import types
import unittest
import unittest.mock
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


class ScratchHome:
    """HOME (USERPROFILE on Windows) pointed at a scratch directory, and every
    variable that moves a client's config unset (account_variables), while
    entered; leave() gives them back."""

    def __init__(self) -> None:
        self.home = Path(tempfile.mkdtemp(prefix="wizard-scratch-home-"))
        atexit.register(shutil.rmtree, self.home, True)
        self._saved: "dict[str, str | None]" = {}

    def enter(self) -> None:
        names = ("HOME", "USERPROFILE", *account_variables())
        self._saved = {name: os.environ.pop(name, None) for name in names}
        os.environ["HOME"] = os.environ["USERPROFILE"] = str(self.home)

    def leave(self) -> None:
        for name, value in self._saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value

    @property
    def outside_home(self) -> "str | None":
        """The HOME enter() found: the one no test may read."""
        return self._saved.get("HOME")


def account_variables() -> "frozenset[str]":
    """Every variable the wizard reads to find a config of the account: those
    its config templates name, CLAUDE_CONFIG_DIR (Claude Code's .claude.json)
    and LOCALAPPDATA (where it installs the binary on Windows)."""
    templates = [template for h in wizard_harnesses.HARNESSES for key in ("configs", "legacy")
                 for listed in h.get(key, {}).values() for template in listed]
    found = set().union(*(wizard_paths.names(t) for t in [*templates, wizard_claude.CLAUDE_JSON]))
    return frozenset(found | {"LOCALAPPDATA"})


SCRATCH = ScratchHome()
with unittest.mock.patch.dict(os.environ, {"HOME": str(SCRATCH.home), "USERPROFILE": str(SCRATCH.home)}):
    mod = _load_script()  # its DEFAULT_STORE is under the scratch home

# The wizard's modules, as the entry imported them: each test calls and
# patches a name in the module that owns it, where the wizard looks it up.
import wizard_apply as wizard_apply  # noqa: E402
import wizard_binary as wizard_binary  # noqa: E402
import wizard_bridge as wizard_bridge  # noqa: E402
import wizard_claude as wizard_claude  # noqa: E402
import wizard_embedder as wizard_embedder  # noqa: E402
import wizard_entries as wizard_entries  # noqa: E402
import wizard_harnesses as wizard_harnesses  # noqa: E402
import wizard_mcp_config as wizard_mcp_config  # noqa: E402
import wizard_menu as wizard_menu  # noqa: E402
import wizard_paths as wizard_paths  # noqa: E402
import wizard_plan as wizard_plan  # noqa: E402
import wizard_release as wizard_release  # noqa: E402
import wizard_render as wizard_render  # noqa: E402
import wizard_resources as wizard_resources  # noqa: E402
import wizard_skills_hooks as wizard_skills_hooks  # noqa: E402
import wizard_store_lock as wizard_store_lock  # noqa: E402
import wizard_write as wizard_write  # noqa: E402


class WireCase(unittest.TestCase):
    """A test that wires one harness's config, in its own temporary directory."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.bin = self.root / "velesdb-memory"
        self.bin.write_bytes(b"")

    def wire(self, kind: str, data: "bytes | str", mode: str = "daemon", name: str = "cfg") -> bytes:
        cfg = self.root / name
        cfg.write_bytes(data.encode("utf-8") if isinstance(data, str) else data)
        harness = {"name": kind, "kind": kind, "config": str(cfg), "installed": True}
        status = wizard_write.wire_harness(harness, mode, str(self.bin), 18090, {"VELESDB_MEMORY_PATH": "/s"}, dry=False)
        self.assertIn(f"{kind}: wired", status)
        return cfg.read_bytes()


#: Claude Desktop's bridge, as the tests resolve it.
BRIDGE = wizard_bridge.Bridge("/opt/node/bin/npx", {"NODE_EXTRA_CA_CERTS": "/h/ca.pem", "PATH": "/opt/node/bin:/usr/bin:/bin"})


#: Each JSON layout and the top-level object that holds its servers.
JSON_SECTIONS = (("cursor-json", "mcpServers"), ("cline-json", "mcpServers"), ("claude-desktop-json", "mcpServers"),
                 ("windsurf-json", "mcpServers"), ("devin-json", "mcpServers"), ("claude-cli", "mcpServers"),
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
