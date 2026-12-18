"""The velesdb-memory entry the install wizard writes, and the rewrite of a
harness's config file that sets it.

The wizard owns the entry's transport fields, and only those: a rewire sets
the target transport's fields (command, args and environment, or the URL),
drops the fields of the transport it leaves, and keeps every other field the
user set (`startup_timeout_sec`, `enabled`, `disabled`, `autoApprove`, a
`cwd` while the entry stays stdio, ...) — keep_user_fields(), for every
layout. A stdio rewire keeps the user's arguments and merges the user's
environment (merge_env).

rewrite() is the one writer of a config file: it reads the file
(wizard_mcp_config.read_config), sets the entry where the file holds it
(wizard_json.set_member, wizard_toml.rewrite_codex / rewrite_vibe), and
returns the file's new bytes, its BOM and line endings kept. It raises
wizard_mcp_config.Unreadable for a config the reader refuses, and
Unrewritable (NoTomlParser included) for one it cannot rewrite in place:
the plan runs it dry, so the plan shows what apply will meet.
"""

from __future__ import annotations

from pathlib import Path
from typing import Callable, NamedTuple

import wizard_embedder
import wizard_json
import wizard_toml
from wizard_mcp_config import (JSON_LAYOUTS, SERVER, Unrewritable, entry_section, json_document, json_entry,
                               read_config, toml_document, vibe_server)


class Transports(NamedTuple):
    """A layout's fields for each transport: what a rewire drops when it
    leaves that transport."""

    stdio: frozenset
    http: frozenset


_MCP_JSON = Transports(frozenset({"command", "args", "env", "type"}), frozenset({"url", "type", "headers"}))
#: Per layout, from each harness's documentation.
TRANSPORT_FIELDS = {
    "mcp-json": _MCP_JSON,
    "devin-envelope": _MCP_JSON,
    "zed-context-servers": Transports(frozenset({"command", "args", "env"}), frozenset({"url", "headers"})),
    "opencode-mcp": Transports(frozenset({"type", "command", "environment", "cwd"}),
                               frozenset({"type", "url", "headers", "oauth"})),
    "codex-toml": Transports(frozenset({"command", "args", "env", "env_vars", "cwd"}),
                             frozenset({"url", "bearer_token_env_var", "http_headers", "env_http_headers",
                                        "http_headers_helper"})),
    "vibe-toml": Transports(frozenset({"transport", "command", "args", "env"}),
                            frozenset({"transport", "url", "headers", "api_key_env", "api_key_header",
                                       "api_key_format", "auth"})),
}


def keep_user_fields(kind: str, target: str, old: object, new: dict) -> dict:
    """NEW over OLD, the existing entry: OLD's fields of the transport other
    than TARGET dropped, every field the user set otherwise kept."""
    fields = TRANSPORT_FIELDS[kind]
    leaving = fields.stdio if target == "http" else fields.http
    kept = {key: value for key, value in old.items() if key not in leaving} if isinstance(old, dict) else {}
    return {**kept, **new}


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


def _vibe_stdio(old: dict, bin_path: str, env: "dict[str, str]") -> dict:
    return {"name": SERVER, "transport": "stdio", **_stdio(old, bin_path, env)}


#: Each layout's stdio fields, from (old entry, binary, environment).
_STDIO: "dict[str, Callable[[dict, str, dict], dict]]" = {
    "mcp-json": _stdio, "devin-envelope": _stdio, "codex-toml": _stdio, "zed-context-servers": _zed_stdio,
    "opencode-mcp": _opencode_stdio, "vibe-toml": _vibe_stdio,
}
#: Each layout's http fields, from the daemon's URL.
_HTTP: "dict[str, Callable[[str], dict]]" = {
    "mcp-json": lambda url: {"url": url, "type": "http"},
    "devin-envelope": lambda url: {"url": url, "type": "http"},
    "codex-toml": lambda url: {"url": url},
    "zed-context-servers": lambda url: {"url": url},
    "opencode-mcp": lambda url: {"type": "remote", "url": url, "oauth": False},
    "vibe-toml": lambda url: {"name": SERVER, "transport": "streamable-http", "url": url},
}


class Target(NamedTuple):
    """What a harness is wired to: 'http' and the daemon's URL, or 'stdio'
    and the binary with its environment."""

    transport: str
    url: "str | None" = None
    bin_path: str = SERVER
    env: "dict[str, str] | None" = None


def entry_for(kind: str, target: Target, old: object) -> dict:
    """The entry a harness of KIND gets for TARGET, over OLD, its entry."""
    old = old if isinstance(old, dict) else {}
    if target.transport == "http":
        new = _HTTP[kind](target.url)
    else:
        new = _STDIO[kind](old, target.bin_path, target.env or {})
    return keep_user_fields(kind, target.transport, old, new)


def rewrite(kind: str, path: Path, target: Target) -> bytes:
    """The bytes of the config at PATH with its velesdb-memory entry set for
    TARGET: created from the renderer when there is no file. Raises
    Unreadable or Unrewritable (see the module docstring)."""
    config = read_config(path)
    created = not path.exists()
    if kind in JSON_LAYOUTS:
        return config.encode(_json_rewrite(kind, config.text, path, target))
    if kind == "codex-toml":
        table = toml_document(config.text, path, kind) if not created else {}
        entry = entry_for(kind, target, table.get("mcp_servers", {}).get(SERVER))
        return config.encode(wizard_toml.rewrite_codex(config.text, table, entry, created))
    table = toml_document(config.text, path, kind) if not created else {}
    entry = entry_for(kind, target, vibe_server(table, path))
    return config.encode(wizard_toml.rewrite_vibe(config.text, table, entry, created))


def _json_rewrite(kind: str, text: str, path: Path, target: Target) -> str:
    """The entry set where the config holds it (wizard_mcp_config.entry_section),
    a new one in the layout's section: for OpenCode the V1 `mcp.<name>` form
    every version reads. An OpenCode V2 entry wins, so a V1 copy of it is a
    stale duplicate, removed in the same write."""
    section = JSON_LAYOUTS[kind].section
    data = json_document(text, path, section) if text.strip() else {}
    where = entry_section(kind, data)
    entry = entry_for(kind, target, json_entry(kind, data))
    try:
        text = wizard_json.set_member(text, where, SERVER, entry)
        stale = len(where) > 1 and SERVER in data[section]
        return wizard_json.remove_member(text, (section,), SERVER) if stale else text
    except ValueError as e:
        raise Unrewritable(f"{path}: {e} — {SERVER} not written") from None
