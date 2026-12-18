#!/usr/bin/env python3
"""End-user install wizard for velesdb-memory (#2759, PR-A: detection + plan).

PR-A scope: detect and PLAN, never mutate. The wizard answers three
questions before touching anything:

  1. which agent harnesses are installed on this machine (Claude Code,
     Codex, Cursor, Cline, Zed, opencode, Claude Desktop, Windsurf, Devin,
     Vibe) and whether velesdb-memory is already wired into them (stdio
     direct, or already pointing at a shared daemon);
  2. whether the store is currently LOCKED — `velesdb.lock` is a
     single-writer flock (VELES-031 DatabaseLocked in
     velesdb-core Database::open_impl): a harness running velesdb-memory
     in direct stdio holds it, and a second direct process would fail;
  3. which mode to propose: `stdio` (one harness, no lock) or `daemon`
     (several harnesses, or a lock already held — the shared HTTPS
     daemon is the workaround: it holds the lock once, every client
     connects over HTTP).

PR-B adds the apply step (binary install + client wiring + skills/hooks),
PR-C the stdio→daemon switch when the lock is held by a live harness.

Usage:
    python3 scripts/velesdb_install_wizard.py                # interactive plan
    python3 scripts/velesdb_install_wizard.py --dry-run      # print plan, change nothing
    python3 scripts/velesdb_install_wizard.py --json         # machine-readable plan
"""

from __future__ import annotations

import argparse
import contextlib
import glob
import importlib.util
import io
import json
import os
import platform
import shutil
import tempfile
import subprocess
import sys
import textwrap
import types
from pathlib import Path
from typing import Callable

if sys.platform == "win32":
    import msvcrt  # noqa: F401  (Windows byte-range locking)
else:
    import fcntl

import wizard_bridge
import wizard_claude
import wizard_embedder
import wizard_entries
import wizard_mcp_config
import wizard_paths
import wizard_release
import wizard_settings_lock

DEFAULT_STORE = Path.home() / ".velesdb-memory"
LOCK_FILENAME = "velesdb.lock"
SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
#: True inside a PyInstaller build (scripts/package_wizard.py).
FROZEN = bool(getattr(sys, "frozen", False))
#: Where the wizard's runtime resources live, at their repo-relative paths:
#: PyInstaller's extraction directory in a packaged build (package_wizard.py
#: bundles them via BUNDLED_RESOURCES), the checkout otherwise.
RESOURCE_ROOT = Path(getattr(sys, "_MEIPASS", REPO_ROOT))
#: Discreet publisher marker, embedded in packaged builds and printed by
#: --version. Real code signing happens in the release pipeline (signtool /
#: codesign with CI secrets) — never in this repo.
PUBLISHER = "WiScale"
try:
    # injected at packaging time by scripts/package_wizard.py (compiled into
    # the packaged binary) — proves the artifact is an official build
    from _wizard_build_meta import BUILD_SIGNATURE, BUILD_VERSION  # type: ignore
except ImportError:
    BUILD_SIGNATURE = None
    BUILD_VERSION = None
#: The velesdb-memory release a packaged wizard was built with; a checkout
#: has no release version of its own.
__version__ = BUILD_VERSION or "source"

#: One entry per supported harness. `configs` are its config templates per OS
#: (wizard_paths; first existing wins, the first that names a path is where
#: a missing one is created), from each client's documentation; `legacy`, the
#: file it read its servers from before, still read (an entry of ours left
#: there is removed when the config is written). `kind` says
#: how the MCP entry is read and written. `skills` is the harness skills root
#: (sync-skills.py compatible for claude/codex; others are informational).
#: Cline >= v4.0.0 reads its servers only from its shared settings file, in
#: its own order (getSharedMcpSettingsPath, values trimmed): the file
#: CLINE_MCP_SETTINGS_PATH names, else CLINE_DATA_DIR/settings, else
#: ${CLINE_DIR:-~/.cline}/data/settings. Its legacy files, migrated there
#: once, are those of getLegacyMcpSettingsSources (github.com/cline/cline,
#: apps/vscode/src/hosts/vscode/mcp-settings-legacy-migration.ts): the
#: extension's globalStorage file in the editor's user data (VS Code or
#: Cursor), then Documents/Cline/MCP (getDocumentsPath: ~/Documents unless
#: Windows or xdg-user-dir moved it).
_CLINE = "${CLINE_MCP_SETTINGS_PATH:-${CLINE_DATA_DIR:-${CLINE_DIR:-~/.cline}/data}/settings/cline_mcp_settings.json}"
_CLINE_EXTENSION = "User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json"


def _cline_legacy(user_data: str) -> "list[str]":
    """Cline's legacy files, the editors' user data under USER_DATA."""
    return [f"{user_data}/{editor}/{_CLINE_EXTENSION}" for editor in ("Code", "Cursor")] + \
        ["~/Documents/Cline/MCP/cline_mcp_settings.json"]


_DESKTOP = "Claude/claude_desktop_config.json"
_OPENCODE_DIR = f"${{OPENCODE_CONFIG_DIR:-{wizard_paths.XDG_CONFIG}/opencode}}"
HARNESSES: list[dict] = [
    # wired through the `claude` CLI; its entry is read from .claude.json
    # (claude_json_path), which is no config the wizard writes itself
    {"name": "claude-code", "cli": "claude", "configs": {}, "kind": "claude-cli", "skills": "~/.claude/skills"},
    {"name": "codex", "cli": "codex", "configs": wizard_paths.everywhere("${CODEX_HOME:-~/.codex}/config.toml"),
     "kind": "codex-toml", "skills": "~/.codex/skills"},
    {"name": "cursor", "cli": "cursor", "configs": wizard_paths.everywhere("~/.cursor/mcp.json"),
     "kind": "cursor-json", "skills": None},
    {"name": "cline", "cli": None, "kind": "cline-json", "skills": None, "configs": wizard_paths.everywhere(_CLINE),
     "legacy": wizard_paths.per_os(_cline_legacy("~/Library/Application Support"),
                                   _cline_legacy(wizard_paths.XDG_CONFIG), _cline_legacy(wizard_paths.APPDATA))},
    {"name": "zed", "cli": "zed", "kind": "zed-context-servers", "skills": None,
     "configs": wizard_paths.per_os(["~/.config/zed/settings.json"], [f"{wizard_paths.XDG_CONFIG}/zed/settings.json"],
                                    [f"{wizard_paths.APPDATA}/Zed/settings.json"])},
    # OpenCode reads ~/.config/opencode on every OS; OPENCODE_CONFIG_DIR replaces it
    {"name": "opencode", "cli": "opencode", "kind": "opencode-mcp", "skills": None,
     "configs": wizard_paths.everywhere(f"{_OPENCODE_DIR}/opencode.json", f"{_OPENCODE_DIR}/opencode.jsonc")},
    {"name": "claude-desktop", "cli": None, "kind": "claude-desktop-json", "skills": None,
     "configs": wizard_paths.per_os([f"~/Library/Application Support/{_DESKTOP}"], [f"~/.config/{_DESKTOP}"],
                                    [f"{wizard_paths.APPDATA}/{_DESKTOP}"])},
    {"name": "windsurf", "cli": None, "configs": wizard_paths.everywhere("~/.codeium/windsurf/mcp_config.json"),
     "kind": "windsurf-json", "skills": None},
    # Devin reads mcp_config.json since v3000.3 and moves config.json's servers there at startup
    # (docs.devin.ai/cli/extensibility/mcp/configuration): config.json is its legacy file
    {"name": "devin", "cli": "devin", "kind": "devin-json", "skills": None,
     "configs": wizard_paths.per_os(["~/.config/devin/mcp_config.json"], ["~/.config/devin/mcp_config.json"],
                                    [f"{wizard_paths.APPDATA}/devin/mcp_config.json"]),
     "legacy": wizard_paths.per_os(["~/.config/devin/config.json"], ["~/.config/devin/config.json"],
                                   [f"{wizard_paths.APPDATA}/devin/config.json"])},
    {"name": "vibe", "cli": "vibe", "configs": wizard_paths.everywhere("~/.vibe/config.toml"),
     "kind": "vibe-toml", "skills": "~/.vibe/skills"},
]


def detect_platform() -> dict:
    system = platform.system().lower()
    os_name = {"darwin": "macos", "linux": "linux", "windows": "windows"}.get(system, system)
    machine = platform.machine().lower()
    arch = {"x86_64": "x86_64", "amd64": "x86_64", "aarch64": "aarch64", "arm64": "aarch64"}.get(
        machine, machine
    )
    return {"os": os_name, "arch": arch, "system": system}


#: A candidate template resolved under a home (wizard_paths).
_expand = wizard_paths.expand


def detect_harnesses(home: Path, os_name: str, scan_cli: bool = True) -> list[dict]:
    """One entry per harness: installed (cli or config dir), config path if
    any, and whether velesdb-memory is already present in its MCP config,
    from the harness's config paths for `os_name` (and where a missing
    config is created, default_config). Detection runs no program:
    `scan_cli` only looks the harness CLIs up on PATH."""
    found = (_detected_harness(h, home, os_name, scan_cli) for h in HARNESSES)
    return [entry for entry in found if entry is not None]


def _harness_config(harness: dict, home: Path, os_name: str, which: str = "configs") -> "Path | None":
    """The first of the harness's config files for OS_NAME that exists: an
    existing opencode.jsonc is the config, never a second file beside it.
    WHICH is `legacy` for the file the harness read before."""
    return next(iter(_existing_configs(harness, home, os_name, which)), None)


def _existing_configs(harness: dict, home: Path, os_name: str, which: str) -> "list[Path]":
    """Every one of the harness's WHICH files for OS_NAME that exists, in
    candidate order."""
    found = (_expand(candidate, home) for candidate in wizard_paths.candidates(harness.get(which, {}), os_name))
    return [path for path in found if path.exists()]


def _same_file(path: Path, config: "Path | None", os_name: str) -> bool:
    """Whether PATH, a legacy candidate, is CONFIG itself (Cline's shared
    file moved onto the extension's): never a legacy file, as Cline's
    migration skips it. Windows paths match whatever their case."""
    if config is None:
        return False
    if config.exists() and path.samefile(config):
        return True
    fold = str.casefold if os_name == "windows" else str
    return fold(os.path.abspath(path)) == fold(os.path.abspath(config))


def default_config(harness: dict, home: Path, os_name: str) -> "Path | None":
    """Where the config of a harness that has none is created: its first
    candidate for OS_NAME that names a path. The one owner of default
    config paths."""
    found = (wizard_paths.resolve(c, home) for c in wizard_paths.candidates(harness["configs"], os_name))
    return next((path for path in found if path is not None), None)


def _detected_harness(harness: dict, home: Path, os_name: str, scan_cli: bool) -> "dict | None":
    """HARNESS as detected under HOME, or None when it has no CLI and no config
    file: nothing to wire. An installed harness without a config file gets
    the path apply creates it at."""
    existing = _harness_config(harness, home, os_name)
    config_path = existing or default_config(harness, home, os_name)
    found = _existing_configs(harness, home, os_name, "legacy")
    claude_json = _claude_json(harness, home)
    read_path = claude_json or existing
    installed = _is_installed(harness, [read_path, *found], scan_cli)
    if not installed and harness["cli"] is None:
        return None
    config_path = config_path if installed else None
    return {
        "name": harness["name"],
        "kind": harness["kind"],
        "skills": harness["skills"],
        "installed": installed,
        "config": str(config_path) if config_path else None,
        **_read_fields(harness["kind"], read_path, _legacy_files(found, config_path, os_name)),
        **_claude_fields(claude_json),
    }


def _is_installed(harness: dict, files: "list[Path | None]", scan_cli: bool) -> bool:
    """Whether one of FILES, the harness's config or legacy files, exists, or
    its CLI is on PATH when SCAN_CLI."""
    return any(path is not None and path.exists() for path in files) or (scan_cli and _cli_on_path(harness))


def _legacy_files(found: "list[Path]", config: "Path | None", os_name: str) -> "list[Path]":
    """FOUND, the harness's existing legacy files, without CONFIG itself."""
    return [path for path in found if not _same_file(path, config, os_name)]


def _claude_fields(claude_json: "Path | None") -> dict:
    """Claude Code's own fields: the file its entry is read from, the projects
    that override that entry, and whether the CLI that wires it is missing
    (looked up whatever the CLI scan: apply needs it all the same)."""
    if claude_json is None:
        return {}
    return {"claude_json": str(claude_json), "local_scope_projects": _local_scope_projects(claude_json),
            "cli_missing": claude_cli_missing()}


def _local_scope_projects(claude_json: Path) -> "list[str]":
    """Claude Code projects with their own velesdb-memory entry; none when the
    file is unreadable, which `config_error` already reports."""
    try:
        return wizard_mcp_config.claude_local_projects(claude_json)
    except wizard_mcp_config.Unreadable:
        return []


def _read_fields(kind: str, read_path: "Path | None", legacies: "list[Path]") -> dict:
    """_entry_fields of the config, and of LEGACIES, the files the harness
    read before: those holding an entry of ours are `legacy_configs`, each
    removed by apply, and the first one's entry is rewired when the config
    has none. One that cannot be read cannot be shown to hold ours:
    `legacy_unread`, its reason by path, is a warning of the plan
    (_plan_warnings), never a refusal."""
    fields = _entry_fields(kind, read_path)
    olds = {path: _entry_fields(kind, path) for path in legacies}
    unread = _unread_reasons(olds)
    fields = {**fields, "legacy_unread": unread} if unread else fields
    ours = {path: old for path, old in olds.items() if old["velesdb_memory_entry"] is not None}
    if not ours:
        return fields
    mode = {} if fields["velesdb_memory_entry"] else _mode_of(next(iter(ours.values())))
    return {**fields, **mode, "legacy_configs": [str(path) for path in ours]}


def _unread_reasons(olds: "dict[Path, dict]") -> "dict[str, str]":
    """Why each of OLDS, _entry_fields by path, could not be read, for those
    that could not."""
    reasons = {str(path): old["config_error"] or old["config_skipped"] for path, old in olds.items()}
    return {path: reason for path, reason in reasons.items() if reason}


def _mode_of(fields: dict) -> dict:
    return {key: fields[key] for key in ("velesdb_memory_entry", "velesdb_memory_url")}


def _entry_fields(kind: str, config_path: "Path | None") -> dict:
    """The existing velesdb-memory entry ('stdio' | 'http' | 'sse' |
    'http+oauth' | None), or the reason the config is unreadable: such a
    harness is refused, never planned as absent; or the reason it is skipped,
    a TOML config this Python cannot parse or two entries in Vibe's. The plan adds the writers' own
    refusals of the configs it rewrites (_writer_verdict)."""
    try:
        entry = wizard_mcp_config.read_entry(kind, config_path)
    except wizard_mcp_config.Unreadable as e:
        return {**_UNREAD, "config_error": str(e)}
    except wizard_mcp_config.Unrewritable as e:
        return {**_UNREAD, "config_skipped": str(e)}
    return {**_UNREAD, "velesdb_memory_entry": entry.mode, "velesdb_memory_url": entry.url}


#: A harness's entry fields before its config is read.
_UNREAD = {"velesdb_memory_entry": None, "velesdb_memory_url": None, "config_error": None, "config_skipped": None}


def _cli_on_path(harness: dict) -> bool:
    return harness["cli"] is not None and shutil.which(harness["cli"]) is not None


#: Why Claude Code is not wired: the plan's words and apply's.
NO_CLAUDE_CLI = wizard_claude.NO_CLAUDE_CLI
#: Claude Code's `.claude.json` for a home.
claude_json_path = wizard_claude.json_path
#: Why a harness found by its CLI is not wired: no config path for this OS.
NO_CONFIG_PATH = "no config file, and none of its config paths applies to this OS"


def skip_reason(harness: dict) -> "str | None":
    """Why apply leaves an installed HARNESS as it is, or None: a config the
    writer cannot rewrite (a TOML one this Python cannot parse, among
    others), a missing claude CLI, or no config path on this OS."""
    if harness.get("kind") not in (None, "claude-cli") and not harness.get("config"):
        return NO_CONFIG_PATH
    return harness.get("config_skipped") or (NO_CLAUDE_CLI if harness.get("cli_missing") else None)


def skipped(name: str, reason: str) -> str:
    """The status of a harness apply leaves as it is."""
    return f"{name}: skipped — {reason}"


def claude_cli_missing() -> bool:
    return shutil.which("claude") is None


def _claude_json(harness: dict, home: Path) -> "Path | None":
    """Where Claude Code keeps the entry `claude mcp add --scope user` wrote.
    Claude Code is wired through its CLI, but that entry is read from HOME's
    file: asking the CLI would answer for the account running it, whatever HOME
    was given, and run a program."""
    return claude_json_path(home) if harness["kind"] == "claude-cli" else None


def detect_lock(store: Path) -> dict:
    """Non-blocking probe of the store's single-writer flock (VELES-031).

    Returns {locked, holder_pid, holder_cmd, lock_path}. A held lock means a
    live process (harness in direct stdio, the shared daemon, velesdb-server,
    the CLI) owns the store; the wizard never kills it.
    """
    lock_path = store / LOCK_FILENAME
    result = {
        "lock_path": str(lock_path),
        "locked": False,
        "holder_pid": None,
        "holder_cmd": None,
    }
    if not lock_path.exists():
        return result
    try:
        fd = os.open(lock_path, os.O_RDWR)
    except OSError:
        return result
    try:
        try:
            if sys.platform == "win32":
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)  # byte 0, non-blocking
                msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
            else:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                fcntl.flock(fd, fcntl.LOCK_UN)
        except OSError:
            # BlockingIOError on POSIX, PermissionError/OSError on Windows:
            # the single-writer lock is held by a live process.
            result["locked"] = True
            result["holder_pid"], result["holder_cmd"] = _lock_holder(lock_path)
        return result
    finally:
        os.close(fd)


def _lock_holder(lock_path: Path) -> tuple[int | None, str | None]:
    """Best-effort identification of the lock holder, per platform:
    lsof/fuser + ps on POSIX, else any live velesdb-memory (pgrep);
    PowerShell or tasklist on Windows (no admin needed)."""
    if sys.platform == "win32":
        return _lock_holder_windows()
    for argv in (["lsof", "-t", str(lock_path)], ["fuser", str(lock_path)]):
        found = _opened_by(argv)
        if found:
            return found
    return _memory_process()


def _opened_by(argv: "list[str]") -> "tuple[int, str | None] | None":
    """The first pid ARGV, a tool listing who has the lock file open, prints,
    and its command; None when the tool is missing, fails or names none."""
    if not shutil.which(argv[0]):
        return None
    try:
        pids = [int(word) for word in _output(argv, 5).split() if word.isdigit()]
        return (pids[0], _output(["ps", "-o", "args=", "-p", str(pids[0])], 5).strip() or None) if pids else None
    except (subprocess.SubprocessError, ValueError):
        return None


def _memory_process() -> tuple[int | None, str | None]:
    """Any live velesdb-memory process, as pgrep lists it: its pid and line."""
    if not shutil.which("pgrep"):
        return None, None
    try:
        lines = _output(["pgrep", "-af", "velesdb-memory"], 5).strip().splitlines()
        return (int(lines[0].split()[0]), lines[0]) if lines else (None, None)
    except (subprocess.SubprocessError, ValueError):
        return None, None


def _output(argv: "list[str]", timeout: int) -> str:
    """What ARGV prints. Raises subprocess.SubprocessError."""
    return subprocess.run(argv, capture_output=True, text=True, timeout=timeout).stdout


def _lock_holder_windows() -> tuple[int | None, str | None]:
    """The first velesdb-memory process PowerShell's process list names,
    with its command line, else the one tasklist names, with its image."""
    return _cim_process() or _tasklist_process() or (None, None)


#: The first velesdb-memory process with its command line, as JSON.
_CIM_QUERY = ("Get-CimInstance Win32_Process -Filter \"Name like 'velesdb-memory%.exe'\" "
              "| Select-Object -First 1 ProcessId,CommandLine | ConvertTo-Json -Compress")


def _cim_process() -> "tuple[int, str] | None":
    """The process _CIM_QUERY finds, through PowerShell 7 else Windows
    PowerShell; None when neither is installed, the query fails or it names
    no pid or no command line."""
    ps = shutil.which("pwsh") or shutil.which("powershell")
    if ps is None:
        return None
    try:
        out = subprocess.run([ps, "-NoProfile", "-Command", _CIM_QUERY],
                             capture_output=True, text=True, timeout=15, stdin=subprocess.DEVNULL)
        return _cim_answer(out.stdout) if out.returncode == 0 else None
    except (subprocess.SubprocessError, ValueError):
        return None


def _cim_answer(stdout: str) -> "tuple[int, str] | None":
    """(pid, command line) of the process _CIM_QUERY printed, or None when it
    printed nothing or names no pid or no command line. Raises ValueError
    (json.JSONDecodeError among them)."""
    if not stdout.strip():
        return None
    info = json.loads(stdout)
    pid, cmd = info.get("ProcessId"), info.get("CommandLine")
    return (int(pid), str(cmd)) if pid and cmd else None


def _tasklist_process() -> "tuple[int, str] | None":
    """The first velesdb-memory row of tasklist's CSV with a pid, and its
    image name; None when tasklist is missing, fails or lists none."""
    if not shutil.which("tasklist"):
        return None
    try:
        rows = _output(["tasklist", "/FI", "IMAGENAME eq velesdb-memory*.exe", "/FO", "CSV", "/NH"], 10)
        return next(filter(None, map(_tasklist_row, rows.splitlines())), None)
    except (subprocess.SubprocessError, ValueError):
        return None


def _tasklist_row(line: str) -> "tuple[int, str] | None":
    """(pid, image) of a velesdb-memory row of tasklist's CSV, else None."""
    if "velesdb-memory" not in line.lower():
        return None
    parts = [cell.strip('"') for cell in line.split('","')]
    return (int(parts[1]), parts[0]) if len(parts) >= 2 and parts[1].isdigit() else None


def lock_holder_is_memory(lock: dict) -> bool:
    """True when the process holding the store lock is a direct velesdb-memory
    (stdio spawned by a harness), not the shared daemon or velesdb-server."""
    cmd = (lock.get("holder_cmd") or "").lower()
    if "velesdb-memory" not in cmd:
        return False
    # the shared daemon / velesdb-server hold the lock too — only a DIRECT
    # stdio spawn (no http/serve/daemon flag) triggers the lock-switch.
    return not any(flag in cmd for flag in ("daemon", "serve", "http", "--port"))


def propose_mode(harnesses: list[dict], lock: dict) -> str:
    """daemon when the store lock is held by ANY live process (a second direct
    writer would fail with VELES-031) or several harnesses are installed;
    stdio for the single-harness, lock-free case."""
    if lock["locked"]:
        return "daemon"
    installed = [h for h in harnesses if h["installed"]]
    return "daemon" if len(installed) > 1 else "stdio"


def build_plan(home: Path, store: Path, mode: str | None, port: int, scan_cli: bool = True,
               embedder: "tuple[str | None, str | None]" = (None, None), ollama_url: "str | None" = None) -> dict:
    """`embedder` is (--embedder, --embedder-model); unset, the store's
    recorded model is kept (see wizard_embedder.default_embedder).
    `ollama_url` is a non-default Ollama endpoint (wizard_embedder.resolve_url)."""
    plat = detect_platform()
    harnesses = detect_harnesses(home, plat["os"], scan_cli=scan_cli)
    lock = detect_lock(store)
    proposed = mode or propose_mode(harnesses, lock)
    actions = []
    if lock["locked"] and lock_holder_is_memory(lock):
        actions.append(
            {"step": "lock-switch",
             "detail": f"store lock held by direct velesdb-memory pid {lock['holder_pid']} "
                       f"({lock['holder_cmd']}) — switch that harness from stdio to the shared daemon"}
        )
    if proposed == "daemon":
        actions.append(
            {"step": "daemon", "detail": f"one shared HTTPS daemon on 127.0.0.1:{port} holds the lock once (install-memory-daemon)"}
        )
    profile = wizard_embedder.read_store(store)
    chosen = wizard_embedder.describe(wizard_embedder.select_embedder(*embedder, profile, url=ollama_url), profile)
    actions += _embedder_actions(chosen)
    actions += _harness_actions(harnesses, proposed, port, server_env(store, wizard_embedder.from_plan(chosen)))
    return {
        "platform": plat,
        "store": str(store),
        "port": port,
        "lock": lock,
        "harnesses": harnesses,
        "proposed_mode": proposed,
        "embedder": chosen,
        "actions": actions,
        "checks": _plan_checks(harnesses),
        "warnings": _plan_warnings(harnesses),
    }


def _plan_warnings(harnesses: "list[dict]") -> "list[str]":
    """What the plan leaves as it is and the user should know about: a Claude
    Code local-scope entry takes precedence over the user scope in its
    project, and the wizard edits only the user scope; a file the harness
    read before that cannot be read, or that its client is writing, may still
    hold our entry; a client's lock left by a crash."""
    installed = [h for h in harnesses if h["installed"]]
    return [*(f"{h['name']}: a local-scope velesdb-memory entry in {', '.join(h['local_scope_projects'])} "
              f"takes precedence there over the one the wizard writes (user scope), and the wizard does not "
              f"edit project scopes — check with `claude mcp list` in that project"
              for h in installed if h.get("local_scope_projects")),
            *(warning for h in installed for warning in _legacy_warnings(h))]


def _legacy_warnings(h: dict) -> "list[str]":
    """What may be left in the files harness H read before, and its locks."""
    return [*(f"{h['name']}: a stale velesdb-memory entry may remain in {path} — {reason}; "
              f"remove it by hand if it is there" for path, reason in h.get("legacy_unread", {}).items()),
            *(f"{h['name']}: its stale velesdb-memory entry is left in {path} — {reason}"
              for path, reason in h.get("legacy_locked", {}).items()), *wizard_settings_lock.stale_warnings(h)]


def _harness_actions(harnesses: "list[dict]", mode: str, port: int,
                     env: "dict[str, str] | None" = None) -> "list[dict]":
    """A wire action per installed harness not yet wired to this target, a
    skip for each the writer would not rewrite, and a refusal for each whose
    config is refused: apply then changes nothing at all. ENV is a stdio
    entry's environment (server_env)."""
    installed = [h for h in harnesses if h["installed"]]
    target = wire_target(mode, port, installed, env=env)
    for h in installed:
        h["legacy_locked"] = _legacy_locks(h)
        h.update(_writer_verdict(h, target), **_planned_bridge(h, target))
    found = (_harness_action(h, target.transport, target.url) for h in installed)
    return [action for action in found if action is not None]


def _legacy_locks(h: dict) -> "dict[str, str]":
    """The files H read before, holding our entry, that their client is
    writing: why each is left."""
    refusals = {file: wizard_settings_lock.refusal(Path(file), h["kind"]) for file in h.get("legacy_configs", [])}
    return {file: refusal for file, refusal in refusals.items() if refusal}


def _cleaned(h: dict) -> "list[str]":
    """The files H read before whose entry of ours apply removes."""
    return [file for file in h.get("legacy_configs", []) if file not in h.get("legacy_locked", {})]


def _writer_verdict(h: dict, target: "wizard_entries.Target") -> dict:
    """The writer's own refusal or skip of a config the plan rewrites, and of
    no other: the file it would not replace (config_write_refusal), or the
    rewrite apply would write, built dry and in memory. The plan shows it,
    and apply skips or refuses as planned. The binary and the environment
    do not change whether a config can be rewritten."""
    if h["kind"] == "claude-cli":
        return _claude_verdict(h, target)
    if not _rewritten(h, target.url):
        return {}
    for path, build in _writes(h, target):
        refusal = config_write_refusal(path, h["kind"])
        if refusal:
            return {"config_error": refusal}
        try:
            build()
        except wizard_mcp_config.Unreadable as e:
            return {"config_error": str(e)}
        except wizard_mcp_config.Unrewritable as e:
            return {"config_skipped": str(e)}
    return {}


def _claude_verdict(h: dict, target: "wizard_entries.Target") -> dict:
    """Claude Code refused when its CLI would mangle a value of the entry
    apply passes it (wizard_claude.refusal), for each binary apply may wire."""
    if h.get("config_error") or is_wired_to(h, target.url):
        return {}
    targets = [target] if target.transport == "http" else \
        [target._replace(bin_path=str(path)) for path in planned_binaries()]
    refusal = next(filter(None, (wizard_claude.refusal(h, each) for each in targets)), None)
    return {"config_error": refusal} if refusal else {}


def _writes(h: dict, target: "wizard_entries.Target") -> "list[tuple[Path, Callable[[], bytes]]]":
    """The files apply writes for harness H, each with how its bytes are
    built: its config, and each file it read before where an entry of ours
    is left (removed: the harness would read it back); the first of those
    is the entry rewired. One whose client is writing it (legacy_locked) is
    left, a warning of the plan."""
    path, stale = Path(h["config"]), [Path(file) for file in _cleaned(h)]
    legacy = next(iter(h.get("legacy_configs", [])), None)
    legacy = Path(legacy) if legacy else None
    writes = [(path, lambda: wizard_entries.rewrite(h["kind"], path, target, legacy))]
    return writes + [(file, lambda file=file: wizard_entries.unwired(h["kind"], file)) for file in stale]


def _rewritten(h: dict, url: "str | None") -> bool:
    """Whether apply rewrites the harness's config file."""
    unread = h.get("config_error") or h.get("config_skipped")
    return bool(h.get("config")) and h["kind"] != "claude-cli" and not unread and not is_wired_to(h, url)


def _harness_action(h: dict, target: str, url: "str | None") -> "dict | None":
    if h.get("config_error"):
        return {"step": "refuse", "harness": h["name"],
                "detail": f"{h['config_error']} — nothing is applied until it is fixed"}
    if is_wired_to(h, url):
        return None
    reason = skip_reason(h)
    if reason:
        return {"step": "skip", "harness": h["name"], "detail": reason}
    action = {"step": "wire", "harness": h["name"], "from": h["velesdb_memory_entry"] or "absent", "to": target,
              "from_url": h.get("velesdb_memory_url"), "to_url": url, "stale": _cleaned(h)}
    if h.get("config") and not Path(h["config"]).exists():
        return {**action, "step": "create", "path": h["config"]}
    return action


def wire_target(mode: str, port: int, harnesses: "list[dict]", bin_path: str = wizard_mcp_config.SERVER,
                env: "dict[str, str] | None" = None) -> "wizard_entries.Target":
    """What MODE wires HARNESSES to: the daemon on PORT, with Claude Desktop's
    bridge when one of them is Desktop, or the binary with its environment."""
    if mode != "daemon":
        return wizard_entries.Target("stdio", None, bin_path, env)
    desktop = next((h for h in harnesses if h["kind"] == "claude-desktop-json"), None)
    return wizard_entries.Target("http", daemon_url(port), bridge=_desktop_bridge(desktop) if desktop else None)


def desktop_bridge() -> "wizard_bridge.Bridge | str":
    """Claude Desktop's bridge on this machine, or why there is none: runs
    `node --version` (wizard_bridge.resolve)."""
    return wizard_bridge.resolve(detect_platform()["os"])


def _desktop_bridge(desktop: dict) -> "wizard_bridge.Bridge | str":
    """The bridge the plan resolved for DESKTOP (_planned_bridge), else
    resolved now: Node.js is checked once per plan."""
    planned = desktop.get("bridge")
    if planned is None:
        return desktop_bridge()
    return wizard_bridge.Bridge(**planned) if isinstance(planned, dict) else planned


def _planned_bridge(h: dict, target: "wizard_entries.Target") -> dict:
    """Claude Desktop's bridge as the plan resolved it, kept on its harness
    for apply, and the Node.js check that resolved it, for the plan."""
    bridge = target.bridge
    if h["kind"] != "claude-desktop-json" or bridge is None:
        return {}
    if isinstance(bridge, wizard_bridge.Bridge):
        return {"bridge": bridge._asdict(), "check": bridge.checked or "Node.js found"}
    return {"bridge": bridge, "check": bridge}


def _plan_checks(harnesses: "list[dict]") -> "list[str]":
    """The checks the plan ran besides reading configs (_planned_bridge)."""
    return [f"{h['name']}: {h['check']}" for h in harnesses if h.get("check")]


def daemon_url(port: int) -> str:
    """The MCP endpoint of the shared daemon on PORT: what every http entry
    the wizard writes points at."""
    return f"https://127.0.0.1:{port}/mcp"


def is_wired_to(harness: dict, target: "str | None") -> bool:
    """Whether HARNESS's entry already points at TARGET, the daemon URL (None
    in stdio mode). An http entry on another port or path is rewired, and a
    stdio entry always is: it carries the embedder in its environment."""
    return target is not None and harness["velesdb_memory_entry"] == "http" \
        and harness.get("velesdb_memory_url") == target and not harness.get("legacy_configs")


def _embedder_actions(chosen: dict) -> list[dict]:
    dim = f"{chosen['dimension']}d" if chosen["dimension"] else "dimension probed after pull"
    actions = [{"step": "embedder", "detail": f"{chosen['backend']}/{chosen['model']} ({dim}) — store {chosen['verdict']}"}]
    if chosen["verdict"] == wizard_embedder.MIGRATE:
        actions.append({"step": "migrate", "detail": f"re-embed the store ({chosen['store_model'] or 'unrecorded'}, "
                                                     f"{chosen['store_dimension']}d) with velesdb-memory migrate-embeddings"})
    return actions


def plan_embedder(plan: dict) -> "wizard_embedder.Embedder":
    section = plan.get("embedder")
    return wizard_embedder.from_plan(section) if section else wizard_embedder.HASH


def server_env(store: Path, embedder: "wizard_embedder.Embedder") -> "dict[str, str]":
    """What a stdio velesdb-memory needs: its store and its embedder."""
    return {"VELESDB_MEMORY_PATH": str(store), **wizard_embedder.server_env(embedder)}


def _embedder_line(plan: dict) -> str:
    e = plan.get("embedder")
    if not e:
        return "hash"
    dim = f"{e['dimension']}d" if e["dimension"] else "?d"
    stored = f"{e['store_model'] or 'non enregistré'}, {e['store_dimension']}d" if e["store_dimension"] else "aucun store"
    return f"{e['backend']}/{e['model']} ({dim}) — store : {stored} → {e['verdict']}"


def _lock_holder_label(lock: dict, unknown: str) -> str:
    return f"pid {lock['holder_pid']} ({lock['holder_cmd']})" if lock["holder_pid"] else unknown


def _entry_label(harness: dict) -> str:
    if harness.get("config_error"):
        return "refused"
    if harness.get("config_skipped"):
        return "not read"
    return harness["velesdb_memory_entry"] or "absent"


def _action_line(action: dict) -> str:
    line = f"{action['step']}: {action.get('harness', action.get('detail', ''))}"
    if action.get("from"):
        line += f" {_endpoint(action['from'], action.get('from_url'))}->{_endpoint(action['to'], action.get('to_url'))}"
        line += f" — {action['path']}" if action.get("path") else ""
        line += "".join(f"; its stale entry in {file} removed" for file in action.get("stale") or ())
    elif action.get("harness") and action.get("detail"):
        line += f" — {action['detail']}"
    return line.strip()


def _plan_notes(plan: dict, colon: str) -> "list[str]":
    """The checks the plan ran, then what it warns about, one line each."""
    return ([f"Vérifié{colon} {check}" for check in plan.get("checks", [])]
            + [f"Attention{colon} {warning}" for warning in plan.get("warnings", [])])


def _endpoint(mode: str, url: "str | None") -> str:
    """A wire action's side, with its URL: a port change then reads as one."""
    return f"{mode} ({url})" if url else mode


def _print_harnesses(plan: dict) -> None:
    installed = [h for h in plan["harnesses"] if h["installed"]]
    for h in installed:
        print(f"  - {h['name']}: velesdb-memory = {_entry_label(h)}" + (f" ({h['config']})" if h["config"] else ""))
    if not installed:
        print("  (aucun)")


def print_plan(plan: dict) -> None:
    p = plan["platform"]
    print(f"Platform: {p['os']}/{p['arch']}")
    print(f"Store:    {plan['store']}")
    lock = plan["lock"]
    if lock["locked"]:
        print(f"Lock:     HELD by {_lock_holder_label(lock, 'unknown pid')} — a live process owns the store (VELES-031)")
    else:
        print("Lock:     free")
    print(f"Mode proposé: {plan['proposed_mode']}")
    print(f"Embeddings: {_embedder_line(plan)}")
    print("Harnais détectés:")
    _print_harnesses(plan)
    print("Actions prévues:")
    for a in plan["actions"]:
        print(f"  - {_action_line(a)}")
    if not plan["actions"]:
        print("  (aucune — déjà à jour)")
    for note in _plan_notes(plan, ":"):
        print(note)



# ---------------------------------------------------------------------------
# PR-B: apply
# ---------------------------------------------------------------------------

#: Resources the wizard reads at runtime, repo-relative. package_wizard.py
#: bundles exactly these files and trees (plus the skill sources
#: sync-skills.py declares), so a packaged build finds them under
#: RESOURCE_ROOT as a checkout does.
BUNDLED_RESOURCES: tuple[str, ...] = (
    "scripts/install-memory-daemon.sh",
    "scripts/install-memory-daemon.ps1",
    "scripts/sync-skills.py",
    "scripts/sync-agent-hooks.py",
)
#: The hook sources sync-agent-hooks.py installs from (its test suite stays out).
BUNDLED_TREES: tuple[str, ...] = (
    "integrations/agent-hooks/claude-code",
    "integrations/agent-hooks/codex",
    "integrations/agent-hooks/windsurf",
    "integrations/agent-hooks/devin",
    "integrations/agent-hooks/shared",
)


_EXE = ".exe" if sys.platform == "win32" else ""


def _install_destinations() -> "list[Path]":
    """Where apply installs a missing binary: cargo's bin dir, the release's."""
    return [Path.home() / ".cargo" / "bin" / f"velesdb-memory{_EXE}",
            wizard_release.install_path(detect_platform(), Path.home(), os.environ)]


def planned_binaries() -> "list[Path]":
    """The binary a stdio apply wires: the installed one, else each place
    it may install one."""
    existing = find_binary()
    return [existing] if existing else _install_destinations()


def find_binary() -> Path | None:
    """An already-installed velesdb-memory binary, if any (velesdb-memory.exe
    on Windows): PATH, cargo's bin dir, the wizard's own release install
    location, then a checkout's release build."""
    on_path = shutil.which(f"velesdb-memory{_EXE}")
    if on_path:
        return Path(on_path)
    candidates = [*_install_destinations(), REPO_ROOT / "target" / "release" / f"velesdb-memory{_EXE}"]
    for c in candidates:
        if c.exists():
            return c
    return None


def _cargo_install() -> "tuple[Path | None, str]":
    """Fallback for a platform the release does not cover: build the published
    crate. Never the checkout — a packaged wizard has none."""
    if shutil.which("cargo") is None:
        return None, "cargo not found"
    try:
        r = subprocess.run(["cargo", "install", "velesdb-memory", "--locked"],
                           capture_output=True, text=True, timeout=1800, stdin=subprocess.DEVNULL)
    except (OSError, subprocess.SubprocessError) as e:
        return None, f"cargo install failed to start: {e}"
    if r.returncode != 0:
        return None, f"cargo install exited {r.returncode}: {(r.stderr or '').strip()[-200:]}"
    return find_binary(), "cargo install velesdb-memory"


def ensure_binary(plat: dict, dry: bool = True) -> "tuple[str | None, str]":
    """Return (real binary path or None, status). Installs one when none is on
    disk: the sha256-verified release archive first, `cargo install` second.
    A `command` field only ever receives a path that exists."""
    existing = find_binary()
    if existing:
        return str(existing), f"binary: {existing}"
    if dry:
        return None, "binary: would install velesdb-memory from the latest velesdb-memory-v* release (sha256-verified)"
    try:
        installed = wizard_release.download_binary(plat, Path.home())
        return str(installed.path), f"binary: installed {installed.path} from {installed.tag} (sha256 OK)"
    except wizard_release.ReleaseError as release_error:
        path, detail = _cargo_install()
        if path is None:
            return None, f"binary: FAILED — release: {release_error}; fallback: {detail}"
        return str(path), f"binary: installed {path} ({detail})"


def daemon_installer_script(os_name: str) -> Path:
    name = "install-memory-daemon.ps1" if os_name == "windows" else "install-memory-daemon.sh"
    return RESOURCE_ROOT / "scripts" / name


def is_source_checkout() -> bool:
    """A git checkout with cargo: the daemon installer can build from it.
    Anything else — packaged build, copied script — installs from the release."""
    return (not FROZEN and (REPO_ROOT / ".git").exists()
            and (REPO_ROOT / "crates" / "velesdb-memory").is_dir() and shutil.which("cargo") is not None)


def daemon_installer_cmd(plat: dict, port: int, store: Path, yes: bool, from_release: bool,
                         embedder: "wizard_embedder.Embedder" = wizard_embedder.HASH) -> "list[str] | None":
    """The daemon installer's command line. It is told to wire no client
    (--no-wire, -NoWire): the wizard is the only writer of client configs."""
    script = daemon_installer_script(plat["os"])
    flags = wizard_embedder.daemon_flags(embedder, plat["os"])
    if plat["os"] == "windows":
        ps = shutil.which("pwsh")  # PowerShell 7+: the script's #Requires; never Windows PowerShell 5.1
        if ps is None:
            return None
        cmd = [ps, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script),
               "-Port", str(port), "-Store", str(store), "-NoWire", *flags]
        return cmd + (["-Yes"] if yes else []) + (["-FromRelease"] if from_release else [])
    cmd = ["bash", str(script), f"--port={port}", f"--store={store}", "--no-wire", *flags]
    return cmd + (["--yes"] if yes else []) + (["--from-release"] if from_release else [])


def run_daemon_installer(plat: dict, port: int, store: Path, yes: bool,
                         embedder: "wizard_embedder.Embedder" = wizard_embedder.HASH) -> "tuple[bool, str]":
    """Really run install-memory-daemon, then probe /health. Returns (ok,
    detail). From a checkout it builds there (cwd = the checkout, which its
    `git rev-parse` needs); otherwise it installs the sha256-verified release
    archive. The wizard refuses to wire harnesses to an http endpoint that
    does not answer."""
    script = daemon_installer_script(plat["os"])
    if not script.exists():
        return False, f"daemon installer not found: {script}"
    source = is_source_checkout()
    cmd = daemon_installer_cmd(plat, port, store, yes, from_release=not source, embedder=embedder)
    if cmd is None:
        return False, "pwsh (PowerShell 7+) not found for install-memory-daemon.ps1 — Windows PowerShell 5.1 cannot run it"
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=900, stdin=subprocess.DEVNULL,
                           cwd=str(REPO_ROOT) if source else None)
    except (OSError, subprocess.SubprocessError) as e:
        return False, f"daemon installer failed to start: {e}"
    if r.returncode != 0:
        tail = (r.stderr or r.stdout or "").strip()[-300:]
        return False, f"daemon installer exited {r.returncode}: {tail}"
    ok, detail = probe_health(port)
    return ok, f"/health: {detail}"


def probe_health(port: int, attempts: int = 10) -> "tuple[bool, str]":
    """Poll https://127.0.0.1:<port>/health (self-signed local CA, so the
    default context is disabled on purpose — loopback only, cert is pinned by
    the daemon installer's own ground-truth check)."""
    import ssl, time, urllib.request
    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    last = "no attempt"
    for _ in range(attempts):
        try:
            with urllib.request.urlopen(f"https://127.0.0.1:{port}/health", timeout=3, context=ctx) as resp:
                return resp.status == 200, f"HTTP {resp.status}"
        except Exception as e:  # noqa: BLE001 — probe must never crash the wizard
            last = f"{type(e).__name__}: {e}"
            time.sleep(1)
    return False, last


def config_write_refusal(path: Path, kind: str = "") -> "str | None":
    """Why the writers would refuse to replace PATH, a config of KIND, or
    None: its client writing it now (wizard_settings_lock), a symlink or a
    hard-linked file (the replace would cut the link), a file they cannot
    write, or a directory in which they cannot create the temporary file the
    replace swaps in. The plan asks the same question of each config it
    rewrites, so apply refuses such a config before any step instead of when
    it gets to write it."""
    return wizard_settings_lock.refusal(path, kind) or _file_refusal(path) or _folder_refusal(path)


def _file_refusal(path: Path) -> "str | None":
    """Why the file at PATH itself cannot be replaced, or None."""
    if path.is_symlink():
        return f"{path} is a symlink — refusing to touch it"
    if not path.exists():
        return None
    links = path.stat().st_nlink
    if links > 1:
        return f"{path} has {links} hard links — the replace would cut them; refusing to touch it"
    return None if os.access(path, os.W_OK) else f"{path} is not writable"


def _folder_refusal(path: Path) -> "str | None":
    """Why the temporary file cannot be created beside PATH, or None."""
    folder = next(parent for parent in path.parents if parent.exists())
    if os.access(folder, os.W_OK):
        return None
    return f"{folder} is not writable (the config is written through a file created beside it)"


def _atomic_write(path: Path, data: bytes, dry: bool, kind: str) -> "str | None":
    """Backup + unique tmp (mkstemp, O_EXCL, same dir) + fsync + os.replace +
    post-write re-read through the reader. Preserves the original file mode
    (a created config gets the user's normal one) and keeps only the newest
    backup; refuses what config_write_refusal refuses. Returns an error
    string, or None on success; raises the OSError of any step (mkdir, the
    backup copy, the temporary file, the replace), PATH as it was."""
    refusal = config_write_refusal(path, kind)
    if refusal or dry:
        return refusal
    path.parent.mkdir(parents=True, exist_ok=True)
    backup = path.with_name(f"{path.name}{_BACKUP}{__import__('time').time_ns()}")
    _replace_through_tmp(path, data, _back_up(path, backup))
    # post-write validation: what landed on disk reads as the harness reads it
    err = _validate_written(path, kind)
    if err:
        return _restore_backup(path, backup, err)
    _drop_older_backups(path, backup)
    return None


#: What names the wizard's own backup of a config, `<name>.velesdb-wizard.bak.<ns>`:
#: the installer's `<name>.bak.<epoch>` and the user's backups are not its own.
_BACKUP = ".velesdb-wizard.bak."


def _drop_older_backups(path: Path, newest: Path) -> None:
    """Delete the wizard's backups of PATH but NEWEST: one rewire, one backup
    to go back to. No other file is touched."""
    for backup in path.parent.glob(glob.escape(path.name + _BACKUP) + "*"):
        if backup != newest and backup.is_file():
            with contextlib.suppress(OSError):  # a backup left over is no failure of the write
                backup.unlink()


def _back_up(path: Path, backup: Path) -> int:
    """Copy PATH to BACKUP; the mode the rewrite gets: PATH's, or for a new
    config the user's normal one (0666 less the umask)."""
    if not path.exists():
        umask = os.umask(0)
        os.umask(umask)
        return 0o666 & ~umask
    import stat as _stat
    shutil.copy2(path, backup)
    return _stat.S_IMODE(path.stat().st_mode)


def _replace_through_tmp(path: Path, data: bytes, mode: int) -> None:
    """Write DATA to a unique temporary file beside PATH, fsync it, give it
    MODE and swap it in with os.replace. Raises the OSError, the temporary
    file removed."""
    fd, tmp_name = tempfile.mkstemp(prefix=path.name + ".", suffix=".tmp", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.chmod(tmp_name, mode)
        os.replace(tmp_name, path)
    except OSError:
        with contextlib.suppress(OSError):
            os.unlink(tmp_name)
        raise


def _restore_backup(path: Path, backup: Path, err: str) -> str:
    """Put BACKUP back over a PATH that failed validation with ERR."""
    if backup.exists():
        shutil.copy2(backup, path)
        return f"{err} — restored from backup"
    return err + " — original was empty"


def _validate_written(path: Path, kind: str) -> "str | None":
    try:
        wizard_mcp_config.read_entry(kind, path)
    except wizard_mcp_config.NoTomlParser:
        return None  # only a config created from the renderer is written without a parser
    except Exception as e:  # noqa: BLE001
        return f"post-write validation failed ({e})"
    return None


def wire_harness(harness: dict, mode: str, bin_path: "str | None", port: int, env: "dict[str, str]",
                 dry: bool = True) -> str:
    """Wire one harness to the chosen mode; `env` is a stdio entry's
    environment (see server_env). Returns a status string. A config the
    reader refuses is never written: apply_plan refuses the whole plan before
    any step, so this is the writers' own line of defense."""
    try:
        return _wire_harness(harness, mode, bin_path, port, env, dry)
    except wizard_mcp_config.Unreadable as e:
        return f"{harness['name']}: REFUSED — {e} — config untouched"
    except wizard_mcp_config.Unrewritable as e:
        return skipped(harness["name"], str(e))


def _wire_harness(harness: dict, mode: str, bin_path: "str | None", port: int, env: "dict[str, str]",
                  dry: bool) -> str:
    kind = harness["kind"]
    name = harness["name"]
    target = "http" if mode == "daemon" else "stdio"
    if target == "stdio" and not _on_disk(bin_path):
        return f"{name}: REFUSED — no velesdb-memory binary on disk (the binary step failed)"
    wire = wizard_claude.wire if kind == "claude-cli" else _wire_file
    return wire(harness, wire_target(mode, port, [harness], str(bin_path), env), dry)


def _on_disk(bin_path: "str | None") -> bool:
    return bin_path is not None and Path(bin_path).exists()


def _wire_file(harness: dict, target: "wizard_entries.Target", dry: bool) -> str:
    """Set the harness's entry in its config file (wizard_entries.rewrite).
    Raises wizard_mcp_config.Unreadable or Unrewritable (wire_harness
    reports them)."""
    name, kind = harness["name"], harness["kind"]
    (path, data), *stale = [(file, build()) for file, build in _writes(harness, target)]
    if dry:
        return (f"{name}: would {'update' if path.exists() else 'create'} {path} ({target.transport})"
                + "".join(f"; would remove its stale entry from {file}" for file, _ in stale))
    failure = _write_failure(path, data, kind)
    if failure:
        return f"{name}: {failure}"
    status = f"{name}: wired {target.transport} ({path})"
    for file, removed in stale:
        failure = _write_failure(file, removed, kind)
        status += f"; its stale entry in {file} NOT removed: {failure}" if failure else \
            f"; its stale entry removed from {file}"
    return status


def _write_failure(path: Path, data: bytes, kind: str) -> "str | None":
    """Write DATA to PATH (_atomic_write); why it was not written, or None."""
    try:
        err = _atomic_write(path, data, dry=False, kind=kind)
    except OSError as e:  # this harness fails; the others are still wired
        return f"FAILED — writing {path}: {e.strerror or e}"
    return f"REFUSED — {err} — config untouched" if err else None


def _load_resource_script(filename: str) -> types.ModuleType:
    """A bundled script, imported (its name has a dash) rather than run: in a
    packaged build `sys.executable` is the wizard itself, not a Python."""
    path = RESOURCE_ROOT / "scripts" / filename
    spec = importlib.util.spec_from_file_location("velesdb_" + path.stem.replace("-", "_"), path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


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
        sync = _load_resource_script("sync-skills.py")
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
        sync = _load_resource_script("sync-agent-hooks.py")
    except (ImportError, OSError, SyntaxError) as e:
        return [f"hooks: FAILED: {e}"]
    return [_deploy_hooks(sync, client, plan) for client in clients]


_NOT_REWIRED = "harnesses: NOT rewired — configs untouched"


def _readable_store(plan: dict, embedder: "wizard_embedder.Embedder",
                    session: "wizard_embedder.Session") -> "tuple[str | None, list[str], bool]":
    """(binary path, statuses, ok). stdio needs a binary on disk; so does a
    store migration, which must also precede any daemon start (the daemon
    refuses a store its embedder cannot read)."""
    daemon = plan["proposed_mode"] == "daemon"
    store = Path(plan["store"])
    statuses: list[str] = []
    bin_path = None
    if not daemon or wizard_embedder.needs_migration(embedder, store):
        bin_path, status = ensure_binary(plan["platform"], dry=session.dry)
        statuses.append(status)
    ok, more = wizard_embedder.reconcile_store(embedder, store, bin_path, session, locked=plan.get("lock", {}).get("locked", False))
    return bin_path, statuses + more, ok


def _prepare_server(plan: dict, embedder: "wizard_embedder.Embedder",
                    session: "wizard_embedder.Session") -> "tuple[str | None, list[str], bool]":
    """(binary path, statuses, ok to wire). Daemon mode delegates the binary
    to install-memory-daemon, then needs /health to answer before any
    harness is rewired."""
    bin_path, statuses, ok = _readable_store(plan, embedder, session)
    if not ok:
        return None, statuses + [_NOT_REWIRED], False
    if plan["proposed_mode"] != "daemon":
        return bin_path, statuses, True
    if session.dry:
        return None, statuses + ["daemon: would run install-memory-daemon (installs the binary), then probe /health"], True
    ok, detail = run_daemon_installer(plan["platform"], plan.get("port", 18090), Path(plan["store"]),
                                      session.yes, embedder)
    if not ok:
        return None, statuses + [f"daemon: FAILED — {detail}",
                                 "harnesses: NOT rewired — the daemon endpoint is not answering; configs untouched"], False
    return None, statuses + [f"daemon: up — {detail}"], True


def _wire_planned(plan: dict, bin_path: "str | None", env: "dict[str, str]", dry: bool) -> "list[str]":
    """Wire every installed harness to the plan's mode."""
    mode, port = plan["proposed_mode"], plan.get("port", 18090)
    url = daemon_url(port) if mode == "daemon" else None
    statuses = []
    for h in (h for h in plan["harnesses"] if h["installed"]):
        if is_wired_to(h, url):
            statuses.append(f"{h['name']}: already wired to {url} — untouched")
        elif skip_reason(h):
            statuses.append(skipped(h["name"], skip_reason(h)))
        else:
            statuses.append(wire_harness(h, mode, bin_path, port, env, dry=dry))
    return statuses


_NOTHING_APPLIED = "nothing applied — fix or remove the config(s) above, then re-run the wizard"


def _refused_configs(plan: dict) -> "list[str]":
    """A REFUSED status per installed harness whose config is refused
    (unreadable, or one the writers would not replace)."""
    return [f"{h['name']}: REFUSED — {h['config_error']}" for h in plan["harnesses"]
            if h["installed"] and h.get("config_error")]


def _decline(_question: str) -> bool:
    """--apply asks nothing: a step needing consent is refused unless --yes."""
    return False


def apply_plan(plan: dict, dry: bool = True, yes: bool = False,
               confirm: "Callable[[str], bool]" = _decline) -> list[str]:
    """Execute the plan's actions. Returns per-action status strings; any
    status containing FAILED or REFUSED means the apply did not fully succeed
    (main() turns that into a non-zero exit code). A planned harness whose
    config is refused refuses the whole plan before any step runs: no
    Ollama, no binary, no daemon, no harness."""
    refused = _refused_configs(plan)
    if refused:
        return refused + [_NOTHING_APPLIED]
    wanted = plan_embedder(plan)
    session = wizard_embedder.Session(wizard_embedder.Ops(wanted.url or wizard_embedder.OLLAMA_URL), confirm,
                                      yes=yes, dry=dry)
    embedder, statuses = wizard_embedder.prepare_ollama(wanted, plan["platform"]["os"], session)
    if embedder is None:
        return statuses + [_NOT_REWIRED]
    bin_path, more, ok = _prepare_server(plan, embedder, session)
    statuses += more
    if not ok:
        return statuses
    statuses += _wire_planned(plan, bin_path, server_env(Path(plan["store"]), embedder), dry)
    if not dry:
        statuses += install_skills(plan) + install_hooks(plan)
    return statuses


# ---------------------------------------------------------------------------
# Interactive UI (stdlib only, identical on Windows/macOS/Linux). Unicode box
# when the console is UTF-8, ASCII fallback on legacy Windows consoles
# (cp1252/cp850), ANSI colors only when the terminal advertises support.


def _ui_charset(enc: "str | None" = None) -> tuple[str, str, str, str, str, str]:
    """Box-drawing charset: Unicode on UTF-8 consoles, ASCII on legacy Windows
    consoles (cp1252/cp850). Returns (top-left, horiz, vert, top-right,
    bottom-left, bottom-right)."""
    enc = (enc if enc is not None else (sys.stdout.encoding or "")).lower()
    if "utf" in enc or enc == "cp65001":
        return "┌", "─", "│", "┐", "└", "┘"
    return "+", "-", "|", "+", "+", "+"


def _ui_color() -> bool:
    if os.environ.get("NO_COLOR"):
        return False
    enc = (sys.stdout.encoding or "").lower()
    if "utf" not in enc or not sys.stdout.isatty():
        return False
    return os.name != "nt" or bool(os.environ.get("WT_SESSION") or os.environ.get("ANSICON"))


def _paint(text: str, code: str, color: bool) -> str:
    return f"\033[{code}m{text}\033[0m" if color else text


def _box(title: str, lines: list[str], color: bool, enc: "str | None" = None, max_width: int = 100) -> str:
    """Draw a box, wrapping content to the terminal width (capped) so long
    action lines never blow up the layout."""
    tl, hz, vr, tr, bl, br = _ui_charset(enc)
    term = shutil.get_terminal_size(fallback=(80, 24)).columns
    width = min(max([len(title) + 4] + [len(x) for x in lines] + [40]), max_width, max(term, 40))
    wrapped: list[str] = []
    for x in lines:
        if not x:
            wrapped.append("")
            continue
        indent = "  " if x.startswith("  ") else ""
        wrapped.extend(textwrap.wrap(x, width=width - 4, subsequent_indent=indent) or [""])
    width = max([len(title) + 4] + [len(x) for x in wrapped] + [40])
    out = [_paint(f"{tl}{hz} {title} {hz * max(width - len(title) - 3, 0)}{tr}".rstrip(), "1", color)]
    for x in wrapped:
        pad = width - len(x) - 1
        out.append(f"{vr} {x}{' ' * max(pad, 0)}{vr}")
    out.append(f"{bl}{hz * (width - 2)}{br}")
    return "\n".join(out)


def _pretty_lock_line(lock: dict, color: bool) -> str:
    if lock["locked"]:
        return _paint(f"VERROUILLÉ par {_lock_holder_label(lock, 'pid inconnu')} (VELES-031)", "31", color)
    return _paint("libre", "32", color)


def print_plan_pretty(plan: dict) -> None:
    """Boxed rendering of the plan for interactive terminals."""
    color = _ui_color()
    p = plan["platform"]
    lock_line = _pretty_lock_line(plan["lock"], color)
    lines = [
        f"Plateforme : {p['os']}/{p['arch']}",
        f"Store      : {plan['store']}",
        f"Lock       : {lock_line}",
        f"Mode proposé : {_paint(plan['proposed_mode'], '36', color)}",
        f"Embeddings : {_embedder_line(plan)}",
        "",
        "Harnais détectés :",
    ]
    installed = [h for h in plan["harnesses"] if h["installed"]]
    for h in installed:
        lines.append(f"  • {h['name']} — velesdb-memory = {_entry_label(h)}")
    if not installed:
        lines.append("  (aucun)")
    lines += ["", "Actions prévues :"]
    for a in plan["actions"]:
        lines.append(f"  • {_action_line(a)}")
    if not plan["actions"]:
        lines.append("  (aucune — déjà à jour)")
    lines += _plan_notes(plan, " :")
    print(_box("velesdb-memory — assistant d'installation", lines, color))


def _ask_yes_no(question: str) -> bool:
    try:
        return input(f"{question} [y/N] ").strip().lower() in ("y", "yes", "o", "oui")
    except (EOFError, KeyboardInterrupt):
        print()
        return False


def _choose_embedder(plan: dict, args) -> dict:
    """The embeddings menu: catalog + local Ollama models, ranked against
    the store. Returns the plan rebuilt for the chosen model."""
    store = wizard_embedder.read_store(Path(plan["store"]))
    url = (plan.get("embedder") or {}).get("url")
    local = wizard_embedder.Ops(url or wizard_embedder.OLLAMA_URL).tags() or []
    try:
        chosen = wizard_embedder.choose_embedder(store, local, input)
    except (EOFError, KeyboardInterrupt):
        print()
        return plan
    selection = (chosen.backend, None if chosen.backend == "hash" else chosen.model)
    return build_plan(Path(args.home), Path(plan["store"]), args.mode, plan["port"],
                      scan_cli=not args.no_cli_scan, embedder=selection, ollama_url=url)


#: The menu, as it is shown: each choice's number and label.
_MENU = (("1", "Appliquer ce plan maintenant"), ("2", "Voir le plan en JSON"),
         ("3", "Quitter sans rien changer (dry-run)"), ("4", "Choisir le modèle d'embeddings (Ollama, local)"))


def interactive_menu(plan: dict, args) -> int:
    """Numbered menu on a TTY: apply / json / quit / embeddings. EOF or
    Ctrl-C -> quit (dry-run), so piping the wizard never blocks."""
    color = _ui_color()
    code = None
    while code is None:
        answer = _menu_answer(color)
        choice = _MENU_CHOICES.get(answer, _invalid_choice) if answer is not None else _quit
        plan, code = choice(plan, args)
    return code


def _menu_answer(color: bool) -> "str | None":
    """The menu, shown, then the user's answer, trimmed and lowercased; None
    on EOF or Ctrl-C."""
    print()
    for key, label in _MENU:
        print(_paint(f"  [{key}] {label}", "36" if key == "1" else "0", color))
    try:
        return input("Choix [1/2/3/4] : ").strip().lower()
    except (EOFError, KeyboardInterrupt):
        print()
        return None


def _show_json(plan: dict, _args) -> "tuple[dict, int | None]":
    print(json.dumps(plan, indent=2, ensure_ascii=False))
    return plan, None


def _pick_embedder(plan: dict, args) -> "tuple[dict, int | None]":
    plan = _choose_embedder(plan, args)
    print_plan_pretty(plan)
    return plan, None


def _quit(plan: dict, _args) -> "tuple[dict, int | None]":
    return plan, 0


def _apply_now(plan: dict, args) -> "tuple[dict, int | None]":
    return plan, apply_and_report(plan, args.yes, " :", confirm=_ask_yes_no)


def _invalid_choice(plan: dict, _args) -> "tuple[dict, int | None]":
    print("Choix invalide.")
    return plan, None


#: What each answer to the menu does: (the plan, rebuilt or not; the exit
#: code, or None to ask again).
_MENU_CHOICES: "dict[str, Callable[[dict, object], tuple[dict, int | None]]]" = {
    "1": _apply_now, "y": _apply_now, "apply": _apply_now,
    "2": _show_json, "json": _show_json,
    "3": _quit, "q": _quit, "n": _quit, "": _quit,
    "4": _pick_embedder,
}


def apply_and_report(plan: dict, yes: bool, colon: str, **confirm: "Callable[[str], bool]") -> int:
    """Apply PLAN, printing each status under a heading (COLON is the
    French spacing of its colon, or none); the exit code: 1 when a step
    failed or was refused. CONFIRM is apply_plan's consent prompt."""
    print(f"Application du plan{colon}")
    statuses = apply_plan(plan, dry=False, yes=yes, **confirm)
    for status in statuses:
        print(f"  - {status}")
    return 1 if _statuses_failed(statuses) else 0


def _argument_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--store", default=str(DEFAULT_STORE), help="store directory (default: ~/.velesdb-memory)")
    parser.add_argument("--mode", choices=["stdio", "daemon"], default=None, help="force install mode (default: proposed)")
    parser.add_argument("--port", type=int, default=18090, help="daemon port (daemon mode)")
    parser.add_argument("--home", default=str(Path.home()), help="home directory to scan (testing)")
    parser.add_argument("--dry-run", action="store_true", help="print the plan, change nothing")
    parser.add_argument("--json", action="store_true", help="print the plan as JSON (machine-readable)")
    parser.add_argument("--no-cli-scan", action="store_true", help="detect harnesses by config files only (testing)")
    parser.add_argument("--apply", action="store_true", help="execute the plan (non-interactive)")
    parser.add_argument("--yes", action="store_true",
                        help="assume yes: install Ollama, pull the model, migrate the store, daemon installer prompts")
    parser.add_argument("--embedder", choices=["hash", "ollama"], default=None,
                        help="embedding backend (default: the model the store records, else hash)")
    parser.add_argument("--embedder-model", default=None,
                        help="Ollama embedding model, e.g. bge-m3, all-minilm, nomic-embed-text, mxbai-embed-large")
    parser.add_argument("--ollama-url", default=None,
                        help="Ollama endpoint (default: VELESDB_MEMORY_EMBEDDER_URL, else http://localhost:11434)")
    parser.add_argument("--version", action="store_true", help="print version and publisher, then exit")
    return parser


def main(argv: "list[str] | None" = None) -> int:
    _replace_unencodable()
    parser = _argument_parser()
    args = parser.parse_args(argv)
    if args.version:
        return _print_version()
    ollama_url = _checked(parser, args)
    plan = build_plan(Path(args.home), Path(args.store), args.mode, args.port, scan_cli=not args.no_cli_scan,
                      embedder=(args.embedder, args.embedder_model), ollama_url=ollama_url)
    return _run(plan, args)


def _replace_unencodable() -> None:
    """Legacy Windows consoles (cp1252/cp850) must never crash on a glyph:
    replace unencodable chars instead of raising UnicodeEncodeError."""
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            with contextlib.suppress(OSError, ValueError):
                reconfigure(errors="replace")


def _print_version() -> int:
    print(f"velesdb-install-wizard {__version__} — {PUBLISHER}")
    if BUILD_SIGNATURE:
        print(f"signature: {BUILD_SIGNATURE}")
    return 0


def _checked(parser: argparse.ArgumentParser, args: argparse.Namespace) -> "str | None":
    """The Ollama endpoint ARGS name, once they are checked: a usage error
    exits 2 (parser.error)."""
    error = _usage_error(args)
    if error:
        parser.error(error)
    try:
        return wizard_embedder.resolve_url(args.ollama_url, dict(os.environ))
    except ValueError as e:
        parser.error(str(e))


def _usage_error(args: argparse.Namespace) -> "str | None":
    """What is wrong with ARGS beyond what argparse checks, or None."""
    if args.json and args.apply:
        return "--json and --apply are mutually exclusive"
    if not 1 <= args.port <= 65535:
        return "--port must be in 1..65535"
    if args.embedder == "hash" and args.embedder_model:
        return "--embedder-model needs --embedder=ollama"
    return None


def _run(plan: dict, args: argparse.Namespace) -> int:
    """What ARGS ask of PLAN: JSON, apply, a dry run (also off a terminal),
    else the boxed plan and the interactive menu. The exit code."""
    if args.json:
        print(json.dumps(plan, indent=2, ensure_ascii=False))
        return 0
    if args.apply:
        print_plan(plan)
        return apply_and_report(plan, args.yes, ":")
    if args.dry_run or not (sys.stdin.isatty() and sys.stdout.isatty()):
        print_plan(plan)
        print("\n(dry-run: --apply pour exécuter, ou lancez sans flag en interactif)", file=sys.stderr)
        return 0
    print_plan_pretty(plan)
    return interactive_menu(plan, args)


def _statuses_failed(statuses: "list[str]") -> bool:
    return any(("FAILED" in st or "REFUSED" in st) for st in statuses)


if __name__ == "__main__":
    raise SystemExit(main())
