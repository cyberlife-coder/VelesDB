"""The velesdb-memory entry the install wizard writes, and the rewrite of a
harness's config file that sets it.

The wizard owns the entry's transport fields, and only those: a rewire sets
the target transport's fields (command, args and environment, or the URL),
drops the fields of the transport it leaves, and keeps every other field the
user set (`startup_timeout_sec`, `enabled`, `disabled`, `autoApprove`, a
`cwd` while the entry stays stdio, ...) — keep_user_fields(). Each client
has its own entry (SHAPES, one row per client): Claude Desktop reads stdio
only and gets the mcp-remote bridge, Windsurf a `serverUrl`, Devin a
`transport`, Cline a `streamableHttp` or `stdio` type. A stdio rewire keeps
the user's arguments and merges the user's environment (merge_env).

rewrite() is the one writer of a config file: it reads the file
(wizard_mcp_config.read_config), sets the entry where the file holds it
(wizard_json.set_member, wizard_toml.rewrite_codex / rewrite_vibe), and
returns the file's new bytes, its BOM and line endings kept. It raises
wizard_mcp_config.Unreadable for a config the reader refuses, and
Unrewritable (NoTomlParser included) for one it cannot rewrite in place:
the plan runs it dry, so the plan shows what apply will meet.
"""

from __future__ import annotations

import ipaddress
import re
from pathlib import Path
from typing import Callable, NamedTuple

import wizard_bridge
import wizard_embedder
import wizard_json
import wizard_toml
from wizard_mcp_config import (JSON_LAYOUTS, SERVER, Unreadable, Unrewritable, cline_both_forms, entry_section,
                               entry_url, json_document, json_entry, read_config, toml_document, vibe_server)


class Target(NamedTuple):
    """What a harness is wired to: 'http' and the daemon's URL, or 'stdio'
    and the binary with its environment. `bridge` is Claude Desktop's way
    to the daemon (wizard_bridge.resolve): a Bridge, or why there is none."""

    transport: str
    url: "str | None" = None
    bin_path: str = SERVER
    env: "dict[str, str] | None" = None
    bridge: "wizard_bridge.Bridge | str | None" = None


def merge_env(existing: object, env: "dict[str, str]") -> "dict[str, str]":
    """`env` over an existing stdio entry's environment: the wizard replaces
    only what it owns (wizard_embedder.owned_env_keys); an extractor, a TTL
    or a log filter the user set survives a rewire."""
    owned = wizard_embedder.owned_env_keys(env)
    kept = {k: v for k, v in existing.items() if k not in owned} if isinstance(existing, dict) else {}
    return {**kept, **env}


def _args(old: dict) -> list:
    return old["args"] if isinstance(old.get("args"), list) else []


def _stdio(old: dict, bin_path: str, env: "dict[str, str]") -> dict:
    return {"command": bin_path, "args": _args(old), "env": merge_env(old.get("env"), env)}


def _desktop_stdio(old: dict, bin_path: str, env: "dict[str, str]") -> dict:
    """A bridge's arguments and environment are the bridge's, never the server's."""
    return _stdio({} if wizard_bridge.url_of(old) else old, bin_path, env)


def _desktop_http(target: Target) -> dict:
    """The mcp-remote bridge install-memory-daemon writes: Desktop reads no URL."""
    if not isinstance(target.bridge, wizard_bridge.Bridge):
        raise Unrewritable(target.bridge or wizard_bridge.NO_NODE)
    return wizard_bridge.entry(target.bridge, str(target.url))


def _zed_stdio(old: dict, bin_path: str, env: "dict[str, str]") -> dict:
    """Zed's documented flat form; an entry in the older nested form
    (`command: {path, args, env}`) gives its arguments and environment."""
    command = old.get("command")
    return _stdio({**old, **command} if isinstance(command, dict) else old, bin_path, env)


def _opencode_stdio(old: dict, bin_path: str, env: "dict[str, str]") -> dict:
    """The fields OpenCode's V1 and V2 forms share: neither `enabled` (V1)
    nor `disabled` (V2) is written, and both default to a running server."""
    command = old.get("command") if isinstance(old.get("command"), list) else []
    return {"type": "local", "command": [bin_path, *command[1:]],
            "environment": merge_env(old.get("environment"), env)}


def _cline_flat(old: dict) -> dict:
    """A Cline entry in its nested `{"transport": {...}}` form read as the
    flat one: the transport's fields over the entry's own. One in both
    forms (cline_both_forms) is read with no URL: it has no origin, so a
    rewire keeps none of its credentials."""
    nested = old.get("transport")
    if not isinstance(nested, dict):
        return old
    flat = {**{key: value for key, value in old.items() if key != "transport"}, **nested}
    return {key: value for key, value in flat.items() if key != "url"} if cline_both_forms(old) else flat


def _cline_stdio(old: dict, bin_path: str, env: "dict[str, str]") -> dict:
    """The stdio form Cline's loader names: `type: "stdio"`."""
    return {"type": "stdio", **_stdio(old, bin_path, env)}


def _vibe_stdio(old: dict, bin_path: str, env: "dict[str, str]") -> dict:
    return {"name": SERVER, "transport": "stdio", **_stdio(old, bin_path, env)}


class Shape(NamedTuple):
    """One client's entry: the fields each transport owns — a rewire drops
    those of the transport it leaves — and the entry each transport gets,
    stdio from (old entry, binary, environment), http from the Target.
    `stale` are fields every rewire drops: a form the client does not read
    (Windsurf's `url`: it reads `serverUrl`), or one the entry replaces
    (Cline's nested `transport`). `flat` reads an entry in the client's
    flat form (Cline's nested one). `credentials` are the fields bound to
    the entry's URL — headers, tokens, OAuth, OpenCode's `identity` — which
    a rewire to another origin drops (keep_user_fields)."""

    stdio: frozenset
    http: frozenset
    to_stdio: "Callable[[dict, str, dict], dict]"
    to_http: "Callable[[Target], dict]"
    stale: frozenset = frozenset()
    flat: "Callable[[dict], dict]" = dict
    credentials: frozenset = frozenset()


def _owned(names: str) -> frozenset:
    return frozenset(names.split())


_CODEX_CREDENTIALS = "bearer_token_env_var http_headers env_http_headers http_headers_helper"
_VIBE_CREDENTIALS = "headers api_key_env api_key_header api_key_format auth"

#: One row per client, from its documentation (Cursor, Cline, Zed, OpenCode,
#: Codex, Vibe, Devin) or, where it has none, from install-memory-daemon
#: (Claude Desktop's bridge, Windsurf's `serverUrl`): there the wizard's entry
#: is the installer's, pinned by a contract test.
SHAPES = {
    "cursor-json": Shape(_owned("type command args env cwd"), _owned("type url headers auth"),
                         _stdio, lambda t: {"url": t.url}, credentials=_owned("headers auth")),
    "cline-json": Shape(_owned("type transportType command args env cwd"),
                        _owned("type transportType url headers oauth"),
                        _cline_stdio, lambda t: {"type": "streamableHttp", "url": t.url}, _owned("transport"),
                        _cline_flat, _owned("headers oauth")),
    "claude-desktop-json": Shape(_owned("command args env type url headers"),
                                 _owned("command args env type url headers"), _desktop_stdio, _desktop_http),
    "windsurf-json": Shape(_owned("type command args env"), _owned("type serverUrl url headers"),
                           _stdio, lambda t: {"serverUrl": t.url}, _owned("url"), credentials=_owned("headers")),
    "devin-json": Shape(_owned("type transport command args env"), _owned("type transport url headers"),
                        _stdio, lambda t: {"url": t.url, "transport": "http"}, credentials=_owned("headers")),
    "zed-context-servers": Shape(_owned("command args env"), _owned("url headers"),
                                 _zed_stdio, lambda t: {"url": t.url}, credentials=_owned("headers")),
    "opencode-mcp": Shape(_owned("type command environment cwd"), _owned("type url headers oauth identity"),
                          _opencode_stdio, lambda t: {"type": "remote", "url": t.url, "oauth": False},
                          credentials=_owned("headers oauth identity")),
    "codex-toml": Shape(_owned("command args env env_vars cwd"), _owned(f"url {_CODEX_CREDENTIALS}"),
                        _stdio, lambda t: {"url": t.url}, credentials=_owned(_CODEX_CREDENTIALS)),
    "vibe-toml": Shape(_owned("transport command args env"), _owned(f"transport url {_VIBE_CREDENTIALS}"),
                       _vibe_stdio, lambda t: {"name": SERVER, "transport": "streamable-http", "url": t.url},
                       credentials=_owned(_VIBE_CREDENTIALS)),
}


def keep_user_fields(kind: str, target: str, old: object, new: dict) -> dict:
    """NEW over OLD, the existing entry: OLD's fields of the transport other
    than TARGET dropped, and its credentials unless NEW points at the same
    origin; every field the user set otherwise kept."""
    shape = SHAPES[kind]
    leaving = (shape.stdio if target == "http" else shape.http) | shape.stale
    if isinstance(old, dict) and not same_origin(entry_url(kind, old), entry_url(kind, new)):
        leaving |= shape.credentials
    # a field NEW sets again keeps its place: a rewire of our own entry gives back the same bytes
    kept = {key: value for key, value in old.items() if key in new or key not in leaving} \
        if isinstance(old, dict) else {}
    return {**kept, **new}


def same_origin(url: "str | None", other: "str | None") -> bool:
    """Whether URL and OTHER have one origin: scheme, host and port, a
    default port named or not. No URL has none."""
    first, second = _origin(url), _origin(other)
    return first is not None and first == second


#: `scheme://host[:port]` and then the path, query, fragment or the end:
#: no userinfo, no percent-encoding, nothing a WHATWG parser (Node, Electron,
#: Zed) could read as another authority than urlsplit does.
_AUTHORITY = re.compile(r"(?P<scheme>https?)://(?P<host>\[[0-9a-f:.]+\]|[a-z0-9.-]+)(?::(?P<port>[0-9]{1,5}))?"
                        r"(?=[/?#]|\Z)", re.IGNORECASE | re.ASCII)
_DOUBT = re.compile(r"[\\\s\x00-\x1f\x7f]")  # a backslash, whitespace or a control character
_LABEL = re.compile(r"[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\Z", re.IGNORECASE | re.ASCII)
_NUMERIC = re.compile(r"([0-9]+|0x[0-9a-f]*)\Z", re.IGNORECASE | re.ASCII)
_DEFAULT_PORTS = {"http": 80, "https": 443}


def _origin(url: "str | None") -> "tuple | None":
    """URL's scheme, host and port, or None at the least doubt: a strict
    parse, so where it and a WHATWG parser disagree the URL has no origin
    and a rewire drops its credentials rather than keeps them."""
    found = _AUTHORITY.match(url) if isinstance(url, str) and not _DOUBT.search(url) else None
    if not found:
        return None
    scheme, host = found["scheme"].lower(), found["host"].lower()
    port = int(found["port"]) if found["port"] else _DEFAULT_PORTS[scheme]
    return (scheme, host, port) if _valid_host(host) and 0 < port < 65536 else None


def _valid_host(host: str) -> bool:
    """A bracketed IPv6 address, a dotted-decimal IPv4 address, or DNS labels
    whose last is no number (WHATWG would read that host as an IPv4 address)."""
    if host.startswith("["):
        return _parses(ipaddress.IPv6Address, host[1:-1])
    if _NUMERIC.match(host.rsplit(".", 1)[-1]):
        return _parses(ipaddress.IPv4Address, host)
    return all(_LABEL.match(label) for label in host.split("."))


def _parses(address: Callable[[str], object], text: str) -> bool:
    try:
        address(text)
    except ValueError:
        return False
    return True


def entry_for(kind: str, target: Target, old: object) -> dict:
    """The entry a harness of KIND gets for TARGET, over OLD, its entry."""
    shape = SHAPES[kind]
    old = shape.flat(old) if isinstance(old, dict) else {}
    if target.transport == "http":
        new = shape.to_http(target)
    else:
        new = shape.to_stdio(old, target.bin_path, target.env or {})
    return keep_user_fields(kind, target.transport, old, new)


def rewrite(kind: str, path: Path, target: Target, legacy: "Path | None" = None) -> bytes:
    """The bytes of the config at PATH with its velesdb-memory entry set for
    TARGET: created from the renderer when there is no file. LEGACY is a
    JSON file the client read before (Devin's config.json): the entry left
    there is the one rewired when PATH has none. Raises
    Unreadable or Unrewritable (see the module docstring); Unreadable, too,
    for an entry that cannot be written as UTF-8 (a variable or a path of
    bytes Python read with surrogates)."""
    config = read_config(path)
    try:
        return config.encode(_rewritten(kind, config.text, path, target, _legacy_entry(kind, legacy)))
    except UnicodeEncodeError as e:
        raise Unreadable(f"{path}: the {SERVER} entry cannot be written as UTF-8 "
                         f"({e.object[e.start:e.end]!r} in it)") from None


def unwired(kind: str, path: Path) -> bytes:
    """The bytes of the JSON config at PATH without its velesdb-memory entry,
    the rest kept. Raises Unreadable or Unrewritable."""
    config = read_config(path)
    json_document(config.text, path, JSON_LAYOUTS[kind].section)
    try:
        return config.encode(wizard_json.remove_member(config.text, (JSON_LAYOUTS[kind].section,), SERVER))
    except ValueError as e:
        raise Unrewritable(f"{path}: {e} — its stale {SERVER} entry not removed") from None


def _legacy_entry(kind: str, legacy: "Path | None") -> object:
    """The entry in LEGACY (rewrite), or None."""
    if legacy is None:
        return None
    text = read_config(legacy).text
    return json_entry(kind, json_document(text, legacy, JSON_LAYOUTS[kind].section))


def _rewritten(kind: str, text: str, path: Path, target: Target, fallback: object) -> str:
    if kind in JSON_LAYOUTS:
        return _json_rewrite(kind, text, path, target, fallback)
    created = not path.exists()
    table = toml_document(text, path, kind) if not created else {}
    if kind == "codex-toml":
        entry = entry_for(kind, target, table.get("mcp_servers", {}).get(SERVER))
        return wizard_toml.rewrite_codex(text, table, entry, created)
    entry = entry_for(kind, target, vibe_server(table, path))
    return wizard_toml.rewrite_vibe(text, table, entry, created)


def _json_rewrite(kind: str, text: str, path: Path, target: Target, fallback: object) -> str:
    """The entry set where the config holds it (wizard_mcp_config.entry_section),
    a new one in the layout's section: for OpenCode the V1 `mcp.<name>` form
    every version reads. An OpenCode V2 entry wins, so a V1 copy of it is a
    stale duplicate, removed in the same write."""
    section = JSON_LAYOUTS[kind].section
    data = json_document(text, path, section)
    where = entry_section(kind, data)
    entry = entry_for(kind, target, json_entry(kind, data) or fallback)
    try:
        text = wizard_json.set_member(text, where, SERVER, entry)
        stale = len(where) > 1 and SERVER in data[section]
        return wizard_json.remove_member(text, (section,), SERVER) if stale else text
    except ValueError as e:
        raise Unrewritable(f"{path}: {e} — {SERVER} not written") from None

