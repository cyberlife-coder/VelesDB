"""What a harness's MCP config says about velesdb-memory: the one reader.

Detection and the install wizard's writers both read a config through this
module, so a writer never meets a file that detection accepted. A config is
either readable — its velesdb-memory entry present or ABSENT (no file, no
server section, no entry) — or UNREADABLE, with the reason: the file cannot
be read, is not UTF-8, does not parse, or its root or server section has the
wrong type. An unreadable config is refused, never read as absent: absent
plans `absent -> stdio`, and the writer then crashed on the file after the
other install steps had run.

A TOML config (Codex's, Vibe's) is parsed by load_toml, the wizard's one TOML
parser, and its entry read from the parsed table. Where Python has no TOML
parser (tomllib, Python 3.11+) an existing TOML config is neither readable
nor unreadable: NoTomlParser, and its harness is skipped with the reason
while the others are wired. A missing one is created from the renderer.

A JSON config is read with wizard_json's tolerant reader: Zed and OpenCode
write JSONC, with comments and trailing commas.

read_config() keeps what a rewrite must give back: a UTF-8 BOM, and CRLF
line endings (the text is read with "\n" when every line ends in "\r\n",
and ConfigText.encode() puts them back).
"""

from __future__ import annotations

from pathlib import Path
from typing import Callable, NamedTuple

import wizard_bridge
import wizard_json

SERVER = "velesdb-memory"


class Unreadable(ValueError):
    """A config the wizard refuses to read or rewrite; str() is the reason."""


class Unrewritable(Exception):
    """A config the wizard reads but cannot rewrite without touching what is
    not its entry; str() is the reason. Its harness is skipped, the others
    are wired."""


class NoTomlParser(Unrewritable):
    """An existing TOML config this Python cannot parse; str() is the reason
    and the remedy. Its harness is skipped: never refused, never written."""


class Entry(NamedTuple):
    """The velesdb-memory entry: `mode` is 'stdio', 'http', 'sse', 'http+oauth',
    UNREAD_URL or None (no entry, or one with neither a command nor a URL);
    `url` is its URL, if any."""

    mode: "str | None" = None
    url: "str | None" = None


#: The mode of a URL entry in a form its client does not run as streamable
#: HTTP: Claude Desktop's `url`, Windsurf's `url` (it reads `serverUrl`), a
#: Devin entry without `transport`, a Cline type it does not know. Rewired.
UNREAD_URL = "unread-url"


def _command(entry: dict) -> "str | None":
    return "stdio" if "command" in entry else None


def _url_or_command(entry: dict) -> "str | None":
    """'sse' for a URL entry of type sse: the daemon speaks streamable HTTP,
    so such an entry is rewired to http whatever its URL."""
    if "url" in entry:
        return "sse" if entry.get("type") == "sse" else "http"
    return _command(entry)


def _cline_transport(entry: dict) -> dict:
    """The fields that say how Cline runs ENTRY: its nested
    `{"transport": {"type", "url"|"command"}}` form, else the entry itself."""
    nested = entry.get("transport")
    return nested if isinstance(nested, dict) else entry


def cline_both_forms(entry: dict) -> bool:
    """Whether a Cline ENTRY names a nested `transport` and a top-level `url`
    or `headers` both: Cline's loader may fall through to its legacy schema
    and use the top-level fields, so which URL it runs is in doubt."""
    return isinstance(entry.get("transport"), dict) and ("url" in entry or "headers" in entry)


def _cline_mode(entry: dict) -> "str | None":
    """Cline runs a URL entry as streamable HTTP only with `type:
    streamableHttp`: without a type it is legacy SSE. An entry in both
    forms is one Cline may not run as it reads: rewired."""
    if cline_both_forms(entry):
        return UNREAD_URL
    entry = _cline_transport(entry)
    if "url" not in entry:
        return _command(entry)
    kind = entry.get("type")
    return "http" if kind == "streamableHttp" else "sse" if kind in (None, "sse") else UNREAD_URL


def _desktop_mode(entry: dict) -> "str | None":
    """An mcp-remote bridge is Claude Desktop's http entry; a `url` it never reads."""
    if wizard_bridge.url_of(entry):
        return "http"
    return _command(entry) or (UNREAD_URL if "url" in entry else None)


def _windsurf_mode(entry: dict) -> "str | None":
    if "serverUrl" in entry:
        return "http"
    return UNREAD_URL if "url" in entry else _command(entry)


def _devin_mode(entry: dict) -> "str | None":
    if "url" not in entry:
        return _command(entry)
    return {"http": "http", "sse": "sse"}.get(entry.get("transport"), UNREAD_URL)


def _zed_mode(entry: dict) -> "str | None":
    return "http" if "url" in entry else "stdio" if "command" in entry or "path" in entry else None


def _opencode_mode(entry: dict) -> "str | None":
    """'http+oauth' for a remote entry with OpenCode's default OAuth on: the
    daemon has no OAuth, so such an entry is rewired with `oauth: false`."""
    if entry.get("type") == "remote" or "url" in entry:
        return "http" if entry.get("oauth") is False else "http+oauth"
    return "stdio" if entry.get("type") == "local" or "command" in entry else None


def _field(name: str) -> "Callable[[dict], str | None]":
    return lambda entry: entry[name] if isinstance(entry.get(name), str) else None


class JsonLayout(NamedTuple):
    """Where a JSON client keeps its servers, how its entry says http or
    stdio, and where its entry keeps its URL."""

    section: str
    mode: "Callable[[dict], str | None]"
    url: "Callable[[dict], str | None]" = _field("url")


#: The JSON layouts, one per client, by harness kind.
JSON_LAYOUTS = {
    "claude-cli": JsonLayout("mcpServers", _url_or_command),
    "cursor-json": JsonLayout("mcpServers", _url_or_command),
    "cline-json": JsonLayout("mcpServers", _cline_mode,
                             lambda entry: None if cline_both_forms(entry) else _field("url")(_cline_transport(entry))),
    "claude-desktop-json": JsonLayout("mcpServers", _desktop_mode,
                                      lambda entry: wizard_bridge.url_of(entry) or _field("url")(entry)),
    "windsurf-json": JsonLayout("mcpServers", _windsurf_mode,
                                lambda entry: _field("serverUrl")(entry) or _field("url")(entry)),
    "devin-json": JsonLayout("mcpServers", _devin_mode),
    "zed-context-servers": JsonLayout("context_servers", _zed_mode),
    "opencode-mcp": JsonLayout("mcp", _opencode_mode),
}


def entry_url(kind: str, entry: dict) -> "str | None":
    """The URL ENTRY, a velesdb-memory entry of a harness of KIND, points at."""
    layout = JSON_LAYOUTS.get(kind)
    return layout.url(entry) if layout else _field("url")(entry)


class ConfigText(NamedTuple):
    """A config's text, and how its file spells it: a UTF-8 BOM (Windows
    editors add one) and CRLF line endings, which `text` reads as "\n"."""

    text: str
    bom: bool = False
    crlf: bool = False

    def encode(self, text: str) -> bytes:
        """TEXT, a rewrite of `text`, as the file's own bytes."""
        lines = text.replace("\n", "\r\n") if self.crlf else text
        return ("\ufeff" if self.bom else "").encode("utf-8") + lines.encode("utf-8")


def read_config(path: Path) -> ConfigText:
    """The config at PATH, empty when there is no file. Raises Unreadable."""
    if not path.exists():
        return ConfigText("")
    try:
        text = path.read_bytes().decode("utf-8")
    except UnicodeDecodeError as e:
        raise Unreadable(f"{path} is not UTF-8 (byte {e.start})") from None
    except OSError as e:
        raise Unreadable(f"{path} cannot be read ({e.strerror or e})") from None
    bom = text.startswith("\ufeff")
    text = text[1:] if bom else text
    crlf = "\r\n" in text and text.count("\r\n") == text.count("\n")
    return ConfigText(text.replace("\r\n", "\n") if crlf else text, bom, crlf)


def read_text(path: Path) -> str:
    """The text of a config (see read_config)."""
    return read_config(path).text


def json_config(path: Path, section: str) -> dict:
    """The JSON object in PATH (an empty one when there is no file), whose
    SECTION, when present, is an object too."""
    if not path.exists():
        return {}
    return json_document(read_text(path), path, section)


def json_document(text: str, path: Path, section: str) -> dict:
    """TEXT, the JSON (or JSONC) config at PATH, parsed: json_config's checks."""
    try:
        data = wizard_json.loads(text)
    except ValueError as e:
        raise Unreadable(f"{path} is not valid JSON ({e})") from None
    if not isinstance(data, dict):
        raise Unreadable(f"{path} is valid JSON but not an object")
    if not isinstance(data.get(section, {}), dict):
        raise Unreadable(f"{path}: `{section}` is not an object")
    return data


def load_toml(text: str, origin: object) -> dict:
    """TEXT parsed: the wizard's one TOML parser, for detection, the readers
    and the writers' parse-back. Raises NoTomlParser, or Unreadable when TEXT
    does not parse; ORIGIN names it in the reason."""
    try:
        import tomllib
    except ImportError:
        raise NoTomlParser(f"{origin}: reading TOML needs Python 3.11+ (tomllib) — "
                           "run the packaged wizard, or this one with python3 >= 3.11") from None
    try:
        return tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        raise Unreadable(f"{origin} is not valid TOML ({e})") from None


def toml_config(path: Path, kind: str) -> "tuple[str, dict]":
    """The text of a TOML config and its parsed table, both empty when there
    is no file. Raises NoTomlParser or Unreadable."""
    if not path.exists():
        return "", {}
    text = read_text(path)
    return text, toml_document(text, path, kind)


def toml_document(text: str, path: Path, kind: str) -> dict:
    """TEXT, the TOML config at PATH, parsed, its `mcp_servers` of the type
    KIND gives it. Raises NoTomlParser or Unreadable."""
    table = load_toml(text, path)
    servers = table.get("mcp_servers")
    expected, name = _TOML_SERVERS[kind]
    if servers is not None and not isinstance(servers, expected):
        raise Unreadable(f"{path}: `mcp_servers` is not {name}")
    return table


#: The type each TOML layout gives `mcp_servers`, and its name for a reason.
_TOML_SERVERS = {"codex-toml": (dict, "a table"), "vibe-toml": (list, "an array")}


def read_entry(kind: str, path: "Path | None") -> Entry:
    """The velesdb-memory entry in the config at PATH, read the way a harness
    of KIND lays it out. Raises Unreadable, or Unrewritable for one its
    harness is skipped for (NoTomlParser, two entries in Vibe's)."""
    if path is None or not path.exists():
        return Entry()
    if kind in JSON_LAYOUTS:
        return _json_entry(kind, path)
    if kind in _TOML_SERVERS:
        return _toml_entry(_toml_server(kind, toml_config(path, kind)[1], path))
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


def _json_entry(kind: str, path: Path) -> Entry:
    layout = JSON_LAYOUTS[kind]
    entry = json_entry(kind, json_config(path, layout.section))
    if not isinstance(entry, dict):
        return Entry()
    return Entry(layout.mode(entry), layout.url(entry))


def entry_section(kind: str, data: dict) -> "tuple[str, ...]":
    """The key path of the object that holds the velesdb-memory entry in DATA,
    a parsed JSON config of KIND: the layout's section, except for OpenCode
    when its native V2 `mcp.servers` holds that entry — V2 wins over the V1
    `mcp.<name>` form when both name the same server."""
    section = JSON_LAYOUTS[kind].section
    v2 = opencode_servers(data) if kind == "opencode-mcp" else None
    return (section, "servers") if v2 is not None and SERVER in v2 else (section,)


def opencode_servers(data: dict) -> "dict | None":
    """OpenCode's native V2 `mcp.servers` table, or None. A V1 server named
    `servers` (it has a `type`) is not that table."""
    servers = data.get("mcp", {}).get("servers")
    return servers if isinstance(servers, dict) and not isinstance(servers.get("type"), str) else None


def json_entry(kind: str, data: dict) -> object:
    """The velesdb-memory entry of DATA, a parsed JSON config of KIND."""
    holder = data
    for key in entry_section(kind, data):
        holder = holder.get(key, {})
    return holder.get(SERVER)


def vibe_server(table: dict, path: "Path | None" = None) -> "dict | None":
    """The element of Vibe's `mcp_servers` whose parsed name is velesdb-memory,
    or None. Two of them make Vibe a skip, as a JSON key written twice does:
    which one Vibe runs is not ours to pick. Raises Unrewritable."""
    named = [s for s in table.get("mcp_servers", []) if is_server(s)]
    if len(named) > 1:
        raise Unrewritable(f"{path}: holds {len(named)} {SERVER} entries — keep one by hand")
    return named[0] if named else None


def is_server(element: object) -> bool:
    """Whether an element of Vibe's `mcp_servers` is velesdb-memory's."""
    return isinstance(element, dict) and element.get("name") == SERVER


def _toml_server(kind: str, table: dict, path: Path) -> object:
    """The velesdb-memory server of a parsed TOML config of KIND."""
    if kind == "codex-toml":
        return table.get("mcp_servers", {}).get(SERVER)
    return vibe_server(table, path)


def _toml_entry(server: object) -> Entry:
    if not isinstance(server, dict):
        return Entry()
    return Entry(_url_or_command(server), _field("url")(server))
