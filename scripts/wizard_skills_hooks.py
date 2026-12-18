"""The skills and agent hooks the install wizard installs for the harnesses
that load them, through the bundled sync-skills.py and sync-agent-hooks.py.
"""

from __future__ import annotations

import contextlib
import io
import os
import shutil
import types
from pathlib import Path

import wizard_resources


def _installed_clients(plan: dict, mapping: "tuple[tuple[str, str], ...]") -> list[str]:
    """The clients of `mapping` whose harness the plan found installed."""
    installed = {h["name"] for h in plan["harnesses"] if h["installed"]}
    return [client for client, harness in mapping if harness in installed]


def _missing_tools(tools: "tuple[str, ...]") -> list[str]:
    return [tool for tool in tools if shutil.which(tool) is None]


#: sync-skills client -> the harness that loads its skills.
SKILL_CLIENTS: tuple[tuple[str, str], ...] = (("claude", "claude-code"), ("codex", "codex"))


def _deploy_skills(sync: types.ModuleType, client: str) -> str:
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            rc = sync.deploy(sync.installed_root(client), f"installed for {client}")
    except (OSError, SystemExit) as e:
        return f"skills {client}: FAILED: {e}"
    return f"skills {client}: {'ok' if rc == 0 else f'FAILED (exit {rc})'}"


def install_skills(plan: dict) -> list[str]:
    """Skills for the installed harnesses that load them (Claude Code, Codex)."""
    clients = _installed_clients(plan, SKILL_CLIENTS)
    if not clients:
        return []
    try:
        sync = wizard_resources.load_script("sync-skills.py")
    except (ImportError, OSError, SyntaxError) as e:
        return [f"skills: FAILED: {e}"]
    return [_deploy_skills(sync, client) for client in clients]


#: sync-agent-hooks client -> the harness that runs its hooks.
HOOK_CLIENTS: tuple[tuple[str, str], ...] = (
    ("claude", "claude-code"), ("codex", "codex"), ("windsurf", "windsurf"), ("devin", "devin"),
)
#: The hooks are bash scripts that parse every payload with jq.
HOOK_PREREQUISITES: tuple[str, ...] = ("bash", "jq")
_HOOK_PREREQUISITES_HINT = {"macos": "brew install jq", "windows": "winget install jqlang.jq (bash: Git for Windows)",
                    "linux": "your package manager, e.g. sudo apt install jq"}


#: Hook clients whose registry root sync-agent-hooks.py takes from the
#: environment: the wizard hands it the root of the config it detected and
#: wired, so the MCP entry and the hooks land in the same registry.
_HOOK_ROOT_ENV: dict[str, str] = {"devin": "DEVIN_CONFIG_HOME"}


@contextlib.contextmanager
def _hook_root_env(client: str, plan: dict):
    """Point sync-agent-hooks.py at the registry this plan wired, then
    restore the environment exactly as it was."""
    variable = _HOOK_ROOT_ENV.get(client)
    config = next((h.get("config") for h in plan["harnesses"] if h["name"] == client and h.get("config")), None)
    if variable is None or config is None:
        yield
        return
    previous = os.environ.get(variable)
    os.environ[variable] = str(Path(config).parent)
    try:
        yield
    finally:
        if previous is None:
            os.environ.pop(variable, None)
        else:
            os.environ[variable] = previous


def _deploy_hooks(sync: types.ModuleType, client: str, plan: dict) -> str:
    try:
        with _hook_root_env(client, plan), contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()):
            rc = sync.main(["--install", "--client", client])
    except (OSError, SystemExit, ValueError) as e:  # ValueError: a malformed registry (JSONDecodeError)
        return f"hooks {client}: FAILED: {e}"
    return f"hooks {client}: {'ok' if rc == 0 else f'FAILED (exit {rc})'}"


def install_hooks(plan: dict) -> list[str]:
    """The agent hooks — working-context load/save, recall-before-edit and the
    context compiler (oversized tool results, pre-compaction) — for every
    installed harness that has them. Without bash and jq the hooks cannot
    run, so nothing is installed and the status says what to add."""
    clients = _installed_clients(plan, HOOK_CLIENTS)
    if not clients:
        return []
    missing = _missing_tools(HOOK_PREREQUISITES)
    if missing:
        hint = _HOOK_PREREQUISITES_HINT.get(plan["platform"]["os"], "install them")
        return [f"hooks: SKIPPED — {' and '.join(missing)} not found ({hint}); re-run the wizard once installed"]
    try:
        sync = wizard_resources.load_script("sync-agent-hooks.py")
    except (ImportError, OSError, SyntaxError) as e:
        return [f"hooks: FAILED: {e}"]
    return [_deploy_hooks(sync, client, plan) for client in clients]
