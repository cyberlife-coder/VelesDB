"""The agent harnesses the install wizard knows, and their detection.

HARNESSES lists each harness with its config files per OS (wizard_paths
templates), the file it read its servers from before, and how its MCP entry
is read and written. detect_harnesses finds the installed ones under a home
and reads whether velesdb-memory is already wired into each (stdio direct,
or already pointing at a shared daemon), running no program: a CLI is only
looked up on PATH.
"""

from __future__ import annotations

import os
import shutil
from pathlib import Path

import wizard_claude
import wizard_mcp_config
import wizard_paths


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
