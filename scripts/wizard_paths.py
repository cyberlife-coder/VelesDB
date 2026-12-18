"""Where a client keeps its config, as a template resolved for a home.

A template is a path in which a leading `~` is the home, and %VAR%, ${VAR},
$VAR and ${VAR:-default} are variables, read on every platform
(os.path.expandvars only knows %VAR% on Windows). The variables that move a
config (XDG_CONFIG_HOME, CODEX_HOME, OPENCODE_CONFIG_DIR, %APPDATA%, ...)
describe the account running the wizard: they are read only when the home
is that account's (account_env). For an explicit other home every variable
takes its default, so its paths derive from that home, and a variable with
no default makes the template name no path. An empty variable is unset, as
the clients read it. Only the template's own variables are substituted:
the home and the values are paths, whatever `%` or `$` they contain.
"""

from __future__ import annotations

import os
import re
from pathlib import Path
from typing import Mapping

#: %VAR%, ${VAR}, ${VAR:-default} (the default may hold one ${...}), $VAR.
_VAR = re.compile(r"%([A-Za-z_]\w*)%|\$\{([A-Za-z_]\w*)(?::-((?:[^{}]|\$\{[^{}]*\})*))?\}|\$([A-Za-z_]\w*)")
#: Windows' roaming application data, %APPDATA%.
APPDATA = "${APPDATA:-~/AppData/Roaming}"
#: The XDG configuration directory.
XDG_CONFIG = "${XDG_CONFIG_HOME:-~/.config}"


def per_os(macos: "list[str]", linux: "list[str]", windows: "list[str]") -> "dict[str, list[str]]":
    """A client's candidate config templates, per OS, first existing wins."""
    return {"macos": macos, "linux": linux, "windows": windows}


def everywhere(*templates: str) -> "dict[str, list[str]]":
    """The same candidates on every OS."""
    return per_os(list(templates), list(templates), list(templates))


def candidates(configs: "dict[str, list[str]]", os_name: str) -> "list[str]":
    """The templates for OS_NAME; another Unix is read as Linux."""
    return configs.get(os_name) or configs.get("linux", [])


def account_env(home: Path) -> "Mapping[str, str]":
    """The variables that describe HOME: the environment when HOME is the
    home of the account running the wizard, none for any other home."""
    return os.environ if home.resolve() == Path.home().resolve() else {}


def resolve(template: str, home: Path) -> "Path | None":
    """TEMPLATE's path under HOME, or None when a variable it needs is unset."""
    text = _substituted(template, home, account_env(home))
    return None if text is None else Path(text)


def expand(template: str, home: Path) -> Path:
    """resolve(), with a path that never exists for a template naming none."""
    return resolve(template, home) or home / ".nonexistent-candidate"


def _substituted(template: str, home: Path, env: "Mapping[str, str]") -> "str | None":
    base, rest = (str(home), template[1:]) if template.startswith("~") else ("", template)
    values = [_value(match, home, env) for match in _VAR.finditer(rest)]
    if None in values:
        return None
    found = iter(values)
    return base + _VAR.sub(lambda _match: str(next(found)), rest)


def _value(match: "re.Match[str]", home: Path, env: "Mapping[str, str]") -> "str | None":
    name = next(group for group in (match.group(1), match.group(2), match.group(4)) if group)
    default = match.group(3)
    return env.get(name) or (None if default is None else _substituted(default, home, env))
