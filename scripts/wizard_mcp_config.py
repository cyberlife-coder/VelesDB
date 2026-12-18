"""What a harness's MCP config says about velesdb-memory: the one reader.

Detection and the install wizard's writers both read a config through this
module, so a writer never meets a file that detection accepted. A config is
either readable — its velesdb-memory entry present or ABSENT (no file, no
server section, no entry) — or UNREADABLE, with the reason: the file cannot
be read, is not UTF-8, does not parse, or its root or server section has the
wrong type. An unreadable config is refused, never read as absent: absent
plans `absent -> stdio`, and the writer then crashed on the file after the
other install steps had run.

Codex's TOML is read line by line, as its writer rewrites it. Where the
stdlib parser exists (Python 3.11+) a TOML config must also parse and give
`mcp_servers` the type its layout needs; without it only Codex's text is
checked, as its writer's own validation does. Vibe's entry is found by its
parsed name, however the file spells it, so reading an existing Vibe config
needs the parser.
"""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Callable, NamedTuple

SERVER = "velesdb-memory"
CODEX_HEADER = f"[mcp_servers.{SERVER}]"
_TOML_URL_RE = re.compile(r'\burl\s*=\s*"([^"]*)"')


class Unreadable(ValueError):
    """A config the wizard refuses to read or rewrite; str() is the reason."""


class Entry(NamedTuple):
    """The velesdb-memory entry: `mode` is 'stdio', 'http' or None (no entry,
    or one with neither a command nor a URL); `url` is its URL, if any."""

    mode: "str | None" = None
    url: "str | None" = None


def _url_or_command(entry: dict) -> "str | None":
    return "http" if "url" in entry else "stdio" if "command" in entry else None


def _zed_mode(entry: dict) -> "str | None":
    return "http" if "url" in entry else "stdio" if "command" in entry or "path" in entry else None


def _opencode_mode(entry: dict) -> "str | None":
    if entry.get("type") == "remote" or "url" in entry:
        return "http"
    return "stdio" if entry.get("type") == "local" or "command" in entry else None


class JsonLayout(NamedTuple):
    """Where a JSON layout keeps its servers, and how its entry says http (a
    URL) or stdio (a program)."""

    section: str
    mode: "Callable[[dict], str | None]"


#: The JSON layouts, by harness kind.
JSON_LAYOUTS = {
    "claude-cli": JsonLayout("mcpServers", _url_or_command),
    "mcp-json": JsonLayout("mcpServers", _url_or_command),
    "devin-envelope": JsonLayout("mcpServers", _url_or_command),
    "zed-context-servers": JsonLayout("context_servers", _zed_mode),
    "opencode-mcp": JsonLayout("mcp", _opencode_mode),
}


def read_text(path: Path) -> str:
    """The text of a config, tolerating a UTF-8 BOM (Windows editors add one)."""
    try:
        return path.read_text(encoding="utf-8-sig")
    except UnicodeDecodeError as e:
        raise Unreadable(f"{path} is not UTF-8 (byte {e.start})") from None
    except OSError as e:
        raise Unreadable(f"{path} cannot be read ({e.strerror or e})") from None


def json_config(path: Path, section: str) -> dict:
    """The JSON object in PATH (an empty one when there is no file), whose
    SECTION, when present, is an object too."""
    if not path.exists():
        return {}
    text = read_text(path)  # its own reason: Unreadable is a ValueError too
    try:
        data = json.loads(text)
    except ValueError as e:
        raise Unreadable(f"{path} is not valid JSON ({e})") from None
    if not isinstance(data, dict):
        raise Unreadable(f"{path} is valid JSON but not an object")
    if not isinstance(data.get(section, {}), dict):
        raise Unreadable(f"{path}: `{section}` is not an object")
    return data


def toml_text(path: Path, kind: str) -> str:
    """The text of a TOML config (empty when there is no file), checked as
    the module docstring says."""
    if not path.exists():
        return ""
    text = read_text(path)
    table = _parsed_toml(path, text)
    if table is not None:
        _check_toml_layout(path, kind, text, table)
    return text


def _parsed_toml(path: Path, text: str) -> "dict | None":
    try:
        import tomllib
    except ImportError:
        return None
    try:
        return tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        raise Unreadable(f"{path} is not valid TOML ({e})") from None


#: The type each TOML layout gives `mcp_servers`, and its name for a reason.
_TOML_SERVERS = {"codex-toml": (dict, "a table"), "vibe-toml": (list, "an array")}


def _check_toml_layout(path: Path, kind: str, text: str, table: dict) -> None:
    servers = table.get("mcp_servers")
    expected, name = _TOML_SERVERS[kind]
    if servers is not None and not isinstance(servers, expected):
        raise Unreadable(f"{path}: `mcp_servers` is not {name}")
    if kind == "codex-toml" and SERVER in (servers or {}) and toml_section(text, CODEX_HEADER) is None:
        raise Unreadable(f"{path}: {SERVER} is not a {CODEX_HEADER} table the wizard can rewrite")


def toml_section(text: str, header: str) -> "list[str] | None":
    """The body lines of a TOML table section (until the next line starting
    with '['), or None if absent."""
    lines = text.splitlines()
    starts = [i for i, line in enumerate(lines) if line.strip() == header]
    if not starts:
        return None
    body = []
    for line in lines[starts[0] + 1:]:
        if line.startswith("["):
            break
        body.append(line)
    return body


def read_entry(kind: str, path: "Path | None") -> Entry:
    """The velesdb-memory entry in the config at PATH, read the way a harness
    of KIND lays it out. Raises Unreadable."""
    if path is None or not path.exists():
        return Entry()
    if kind in JSON_LAYOUTS:
        return _json_entry(JSON_LAYOUTS[kind], path)
    if kind == "codex-toml":
        return _codex_entry(toml_text(path, kind))
    if kind == "vibe-toml":
        return _vibe_entry(vibe_server(vibe_config(path)[1], path))
    return Entry()


def claude_local_projects(path: Path) -> "list[str]":
    """The projects whose Claude Code local scope (`projects.<path>.mcpServers`
    of `.claude.json`, what `claude mcp add` writes without --scope) holds a
    velesdb-memory entry. Raises Unreadable as read_entry does; a `projects`
    table of another shape names no project, since these are only reported,
    never written."""
    projects = json_config(path, JSON_LAYOUTS["claude-cli"].section).get("projects")
    if not isinstance(projects, dict):
        return []
    return [name for name, project in projects.items() if _holds_server(project)]


def _holds_server(project: object) -> bool:
    servers = project.get("mcpServers") if isinstance(project, dict) else None
    return isinstance(servers, dict) and SERVER in servers


def _json_entry(layout: JsonLayout, path: Path) -> Entry:
    entry = json_config(path, layout.section).get(layout.section, {}).get(SERVER)
    if not isinstance(entry, dict):
        return Entry()
    return Entry(layout.mode(entry), entry["url"] if isinstance(entry.get("url"), str) else None)


def _codex_entry(text: str) -> Entry:
    body = toml_section(text, CODEX_HEADER)
    if body is None:
        return Entry()
    keys = [line.strip() for line in body]
    mode = "http" if any(k.startswith("url") for k in keys) else \
        "stdio" if any(k.startswith("command") for k in keys) else None
    return Entry(mode, _toml_url("\n".join(body)))


def vibe_config(path: Path) -> "tuple[str, dict]":
    """The text of Vibe's TOML config and its parsed table, both empty when
    there is no file. Raises Unreadable, also where the stdlib parser is
    missing: without it the entry cannot be found by its parsed name."""
    if not path.exists():
        return "", {}
    text = read_text(path)
    table = _parsed_toml(path, text)
    if table is None:
        raise Unreadable(f"{path}: finding {SERVER} in Vibe's TOML needs Python 3.11+ (tomllib) — "
                         "run the packaged wizard or a newer python3")
    _check_toml_layout(path, "vibe-toml", text, table)
    return text, table


def vibe_server(table: dict, path: "Path | None" = None) -> "dict | None":
    """The element of Vibe's `mcp_servers` whose parsed name is velesdb-memory,
    or None. Two of them are refused: which one Vibe runs is not ours to pick."""
    named = [s for s in table.get("mcp_servers", []) if is_server(s)]
    if len(named) > 1:
        raise Unreadable(f"{path}: holds {len(named)} {SERVER} entries — keep one by hand")
    return named[0] if named else None


def is_server(element: object) -> bool:
    """Whether an element of Vibe's `mcp_servers` is velesdb-memory's."""
    return isinstance(element, dict) and element.get("name") == SERVER


def _vibe_entry(server: "dict | None") -> Entry:
    if server is None:
        return Entry()
    url = server.get("url")
    return Entry(_url_or_command(server), url if isinstance(url, str) else None)


def _toml_url(text: str) -> "str | None":
    match = _TOML_URL_RE.search(text)
    return match.group(1) if match else None
