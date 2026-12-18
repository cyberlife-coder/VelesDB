"""Claude Code, wired through its own CLI.

Claude Code keeps the user-scope entry `claude mcp add --scope user` writes in
`.claude.json` (json_path). The wizard reads that entry from the file and
writes it through the CLI only: `claude mcp remove`, then `claude mcp add`,
launched by the path PATH resolves (`claude.cmd` on Windows). A failed `add`
puts the previous entry back with `add-json`, and a CLI that times out or
vanished fails Claude Code, never the apply. A `.cmd`/`.bat` shim runs
through cmd.exe, whose quoting keeps none of % & ^ | < > " ! literal: a
value holding one is refused by name, never passed mangled.
"""

from __future__ import annotations

import json
import shlex
import shutil
import subprocess
from pathlib import Path
from typing import Iterator

import wizard_entries
import wizard_mcp_config
import wizard_paths

#: Why Claude Code is not wired: the plan's words and apply's.
NO_CLAUDE_CLI = "the claude CLI is not on PATH, and Claude Code is wired through it — install it, then re-run"
#: What cmd.exe reads in a command line, quoted or not.
_CMD_METACHARS = '%&^|<>"!'


#: Where Claude Code reads `.claude.json` when CLAUDE_CONFIG_DIR is set.
CLAUDE_JSON = "${CLAUDE_CONFIG_DIR}/.claude.json"


def json_path(home: Path) -> Path:
    """Claude Code's `.claude.json` for HOME. Claude Code reads it from inside
    CLAUDE_CONFIG_DIR when that is set (its own documentation), which only
    describes the account running the wizard: an explicit other HOME keeps
    `<home>/.claude.json`."""
    configured = wizard_paths.resolve(CLAUDE_JSON, home)
    return configured.expanduser() if configured else home / ".claude.json"


def user_entry(harness: dict) -> "dict | None":
    """The user-scope entry `claude mcp add` wrote, from the `.claude.json`
    detection read (json_path), or None. Raises wizard_mcp_config.Unreadable."""
    claude_json = Path(harness.get("claude_json") or json_path(Path.home()))
    servers = wizard_mcp_config.json_config(claude_json, "mcpServers").get("mcpServers", {})
    entry = servers.get(wizard_mcp_config.SERVER)
    return entry if isinstance(entry, dict) else None


def stdio_entry(harness: dict) -> dict:
    """The user-scope entry when it is a stdio one: its variables and
    arguments are kept by a stdio rewire."""
    entry = user_entry(harness) or {}
    return entry if "url" not in entry else {}


def wire(harness: dict, target: "wizard_entries.Target", dry: bool) -> str:
    """Wire Claude Code to TARGET in the user scope; the status. Raises
    wizard_mcp_config.Unrewritable when there is no CLI to wire it with,
    Unreadable for a `.claude.json` the reader refuses."""
    name, cli = harness["name"], shutil.which("claude")
    if cli is None:
        raise wizard_mcp_config.Unrewritable(NO_CLAUDE_CLI)
    refused = refusal(harness, target)
    if refused:
        return f"{name}: REFUSED — {refused}"
    parts = _add_parts(harness, target)
    add = [cli, "mcp", "add", "--scope", "user", wizard_mcp_config.SERVER, *(a for _, f in parts for a in f)]
    if dry:
        return f"{name}: would run `{shlex.join(add)}`"
    previous = user_entry(harness)
    _cli_result([cli, "mcp", "remove", wizard_mcp_config.SERVER, "-s", "user"])
    ok, detail = _cli_result(add)
    if ok:
        return f"{name}: wired {target.transport}"
    return f"{name}: FAILED: {detail} — {_restore(cli, previous)}"


def refusal(harness: dict, target: "wizard_entries.Target") -> "str | None":
    """Why Claude Code cannot be wired to TARGET through the CLI PATH
    resolves: a cmd.exe shim and a value of the `add` command it would
    mangle. The plan's verdict and apply's; None without a CLI (skipped).
    Raises wizard_mcp_config.Unreadable for a `.claude.json` the reader refuses."""
    cli = shutil.which("claude")
    if cli is None:
        return None
    unsafe = _cmd_unsafe(cli, [(label, fragment[-1]) for label, fragment in _add_parts(harness, target)])
    return unsafe and f"{unsafe} — remove it, or put Claude Code's native claude.exe first on PATH, then re-run"


def _run_cli(cmd: "list[str]") -> "subprocess.CompletedProcess":
    """Run the CLI without ever hanging on an interactive prompt."""
    return subprocess.run(cmd, capture_output=True, text=True, timeout=30, stdin=subprocess.DEVNULL)


def _cli_result(cmd: "list[str]") -> "tuple[bool, str]":
    """Whether a CLI command succeeded, and what it said; a CLI that cannot
    be run or does not answer in time is a failure like any other."""
    try:
        r = _run_cli(cmd)
    except (OSError, subprocess.SubprocessError) as e:
        return False, f"`claude mcp {cmd[2]}` did not complete ({e})"
    return r.returncode == 0, (r.stderr or r.stdout or "").strip()


def _restore(cli: str, previous: "dict | None") -> str:
    """Put PREVIOUS, the user-scope entry before the rewire, back — or show
    it, when the CLI is a cmd.exe shim that would mangle it."""
    if previous is None:
        return "there was no previous entry to restore"
    document = json.dumps(previous)
    unsafe = _cmd_unsafe(cli, list(_string_leaves(previous)))
    if unsafe:
        return f"the previous entry could NOT be restored: its {unsafe} — re-add it by hand: {document}"
    ok, detail = _cli_result([cli, "mcp", "add-json", wizard_mcp_config.SERVER, document, "--scope", "user"])
    return "previous entry restored" if ok else f"the previous entry could NOT be restored ({detail})"


def _add_parts(harness: dict, target: "wizard_entries.Target") -> "list[tuple[str, list[str]]]":
    """The `claude mcp add` arguments after the server name, as (what it
    is, its arguments) pairs: the value is each fragment's last argument.
    A stdio rewire keeps the user's variables and args."""
    if target.transport == "http":
        return [("the daemon URL", ["--transport", "http", str(target.url)])]
    old = stdio_entry(harness)
    merged = wizard_entries.merge_env(old.get("env"), target.env or {})
    args = old.get("args") if isinstance(old.get("args"), list) else []
    return [*((f"variable {key}", ["--env", f"{key}={value}"]) for key, value in merged.items()),
            ("the binary path", ["--", target.bin_path]),
            *((f"argument {i}", [str(arg)]) for i, arg in enumerate(args, 1))]


def _cmd_unsafe(cli: str, values: "list[tuple[str, str]]") -> "str | None":
    """When CLI is a .cmd/.bat shim, cmd.exe re-reads its command line and
    no quoting keeps % & ^ | < > " ! literal: name the (label, value) pairs
    holding one. None when none does, or when CLI is not a shim."""
    if not cli.lower().endswith((".cmd", ".bat")):
        return None
    labels = list(dict.fromkeys(label for label, value in values if any(c in value for c in _CMD_METACHARS)))
    if not labels:
        return None
    verb = "holds" if len(labels) == 1 else "hold"
    return (f"{', '.join(labels)} {verb} a cmd.exe metacharacter (% & ^ | < > \" !), and {Path(cli).name} "
            "runs through cmd.exe, whose quoting is not safe")


def _string_leaves(value: object, label: str = "") -> "Iterator[tuple[str, str]]":
    """Every key and string in a JSON value, with its path (env.KEY, args[0])."""
    if isinstance(value, dict):
        for key, item in value.items():
            path = f"{label}.{key}" if label else str(key)
            yield path, str(key)
            yield from _string_leaves(item, path)
    elif isinstance(value, list):
        for i, item in enumerate(value):
            yield from _string_leaves(item, f"{label}[{i}]")
    elif isinstance(value, str):
        yield label, value
