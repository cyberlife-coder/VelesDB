"""Where a client keeps its config, as a template resolved for a home.

A template is a path in which a leading `~` is the home, and %VAR%, ${VAR},
$VAR and ${VAR:-default} are variables, read on every platform
(os.path.expandvars only knows %VAR% on Windows); a default is itself a
template, so it may hold further ${...:-...} to any depth. The variables that move a
config (XDG_CONFIG_HOME, CODEX_HOME, OPENCODE_CONFIG_DIR, %APPDATA%, ...)
describe the account running the wizard: they are read only when the home
is that account's (account_env). For an explicit other home every variable
takes its default, so its paths derive from that home, and a variable with
no default makes the template name no path. A value is trimmed, and an
empty or whitespace-only variable is unset. Only the template's own variables are substituted:
the home and the values are paths, whatever `%` or `$` they contain.
"""

from __future__ import annotations

import os
import platform
import re
from pathlib import Path
from typing import Iterator, Mapping

#: The start of a variable: %VAR%, ${VAR}, ${VAR:- (its default runs to the
#: matching brace), $VAR.
_VAR = re.compile(r"%([A-Za-z_]\w*)%|\$\{([A-Za-z_]\w*)(\}|:-)|\$([A-Za-z_]\w*)")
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


def names(template: str) -> "set[str]":
    """Every variable TEMPLATE reads, those of its defaults included."""
    found: "set[str]" = set()
    for _, _, name, default in _variables(template[1:] if template.startswith("~") else template):
        found |= {name} | (names(default) if default else set())
    return found


def _substituted(template: str, home: Path, env: "Mapping[str, str]") -> "str | None":
    base, rest = (str(home), template[1:]) if template.startswith("~") else ("", template)
    parts, done = [base], 0
    for start, end, name, default in _variables(rest):
        value = _value(name, default, home, env)
        if value is None:
            return None
        parts += [rest[done:start], value]
        done = end
    return "".join(parts) + rest[done:]


def _variables(text: str) -> "Iterator[tuple[int, int, str, str | None]]":
    """Each outermost variable of TEXT: its span, name and default (None for
    none). An unterminated ${VAR:- is text."""
    match = _VAR.search(text)
    while match is not None:
        name = next(group for group in (match.group(1), match.group(2), match.group(4)) if group)
        end, default = match.end(), None
        if match.group(3) == ":-":
            close = _closing_brace(text, end)
            end, default = (close + 1, text[end:close]) if close is not None else (end, None)
        if match.group(3) != ":-" or default is not None:
            yield match.start(), end, name, default
        match = _VAR.search(text, end)


def _closing_brace(text: str, start: int) -> "int | None":
    """The index of the brace that closes a ${ opened just before START."""
    depth = 0
    for index in range(start, len(text)):
        depth += {"{": 1, "}": -1}.get(text[index], 0)
        if depth < 0:
            return index
    return None


def _value(name: str, default: "str | None", home: Path, env: "Mapping[str, str]") -> "str | None":
    value = env.get(name, "").strip()
    return value or (None if default is None else _substituted(default, home, env))


def detect_platform() -> dict:
    """The machine the wizard runs on: its OS, by the names per_os keys
    templates with, and its architecture."""
    system = platform.system().lower()
    os_name = {"darwin": "macos", "linux": "linux", "windows": "windows"}.get(system, system)
    machine = platform.machine().lower()
    arch = {"x86_64": "x86_64", "amd64": "x86_64", "aarch64": "aarch64", "arm64": "aarch64"}.get(
        machine, machine
    )
    return {"os": os_name, "arch": arch, "system": system}
