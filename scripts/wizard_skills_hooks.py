"""The skills and agent hooks the install wizard installs for the harnesses
that load them, through the bundled sync-skills.py and sync-agent-hooks.py.
"""

from __future__ import annotations

import contextlib
import io
import os
import shutil
import sys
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
    """Install CLIENT's hooks in process; a refusal's own words are its status
    (a malformed registry is named by the installer's one reader), and an
    install that succeeded shows every line the installer said under it (a
    file it left behind, a run it was not locked against), stdout and
    stderr in the order it said them. A run that waits for another says so
    on the wizard's own stderr, on every wait; a given `not locked:` line is
    shown once per wizard run (the installer module is loaded once per run).
    Ctrl-C is the user's stop: no later client is started (`_stop_hooks`)."""
    shown = vars(sync).setdefault("_wizard_lock_lines", set())
    done = vars(sync).setdefault("_wizard_hooks_done", [])
    terminal = sys.stderr

    def once(line: str) -> bool:
        fresh = not line.startswith("not locked:") or line not in shown
        shown.add(line)
        return fresh

    def on_wait(line: str) -> None:
        if once(line):
            print(line, file=terminal, flush=True)

    emitted: list[str] = []
    told, said = _Emitted(emitted), _Emitted(emitted)
    try:
        with _hook_root_env(client, plan), contextlib.redirect_stdout(told), \
                contextlib.redirect_stderr(said):
            rc = sync.main(["--install", "--client", client], on_wait=on_wait)
    except KeyboardInterrupt as interrupt:
        _stop_hooks(client, plan, done, interrupt, terminal)
    except (OSError, SystemExit, ValueError) as e:
        return _done(done, client, f"hooks {client}: FAILED: {e}")
    if rc == 0:
        lines = [line.strip() for line in "".join(emitted).splitlines()]
        return _done(done, client, "\n".join([f"hooks {client}: ok", *(f"    {line}" for line in lines if line and once(line))]))
    return _done(done, client, _failed(client, rc, said.getvalue()))


def _failed(client: str, rc: int, said: str) -> str:
    """CLIENT's status for an install that exited RC, saying SAID on stderr."""
    detail = " ".join(said.split())
    return f"hooks {client}: FAILED (exit {rc})" + (f": {detail}" if detail else "")


def _done(done: list[str], client: str, status: str) -> str:
    """STATUS, recorded as CLIENT's for a Ctrl-C on a later client (`_stop_hooks`)."""
    outcome = status.splitlines()[0].split(": ", 1)[1]
    done.append(f"{client} ({outcome})")
    return status


def _stop_hooks(client: str, plan: dict, done: list[str], interrupt: BaseException, terminal) -> None:
    """Ctrl-C while CLIENT's hooks were installed: say where CLIENT stands
    (the installer's own line), the clients done and those not started,
    and exit 130 — the wizard goes on with nothing after the user's stop."""
    line = getattr(interrupt, "line", None) or "interrupted; nothing changed"
    clients = _installed_clients(plan, HOOK_CLIENTS)
    later = clients[clients.index(client) + 1:] if client in clients else []
    standing = [f"done: {', '.join(done)}"] * bool(done) + [f"not started: {', '.join(later)}"] * bool(later)
    print(f"hooks {client}: {line}", file=terminal, flush=True)
    print("; ".join(["hooks: stopped at Ctrl-C", *standing]), file=terminal, flush=True)
    raise SystemExit(130)


class _Emitted(io.StringIO):
    """A captured stream that also records what it is written, in one list
    shared with the other stream: stdout and stderr as they were emitted."""

    def __init__(self, record: list[str]) -> None:
        super().__init__()
        self._record = record

    def write(self, text: str) -> int:
        self._record.append(text)
        return super().write(text)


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
