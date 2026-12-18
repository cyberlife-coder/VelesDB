"""The lock directory a client holds beside its settings file while it
writes it, `<file>.lock`.

The wizard never writes a file whose client holds a fresh lock on it
(refusal): its write would race the client's own. A lock older than the
client's stale window was left by a client that stopped mid-write; the
client takes it over on its next write, so it holds nothing back and is
only named (stale_warnings).
"""

from __future__ import annotations

import time
from pathlib import Path

#: The clients that lock their settings this way, by kind, and how old (s) a
#: lock is when the client takes it over: Cline's SETTINGS_LOCK_STALE_MS
#: (github.com/cline/cline, sdk/packages/core/src/extensions/mcp/config-loader.ts).
CLIENTS = {"cline-json": "Cline"}
STALE_S = 10


def held(path: Path, kind: str) -> "tuple[Path, bool] | None":
    """The lock directory beside PATH, a settings file of KIND, and whether
    it is fresh (younger than STALE_S), or None."""
    lock = path.with_name(f"{path.name}.lock")
    try:
        age = time.time() - lock.stat().st_mtime
    except OSError:
        return None
    return (lock, age < STALE_S) if kind in CLIENTS and lock.is_dir() else None


def refusal(path: Path, kind: str) -> "str | None":
    """Why PATH cannot be written while its client holds a fresh lock, or None."""
    lock, fresh = held(path, kind) or (None, False)
    return f"{CLIENTS[kind]} is writing its settings ({lock} exists) — let it finish, then re-run" if fresh else None


def stale_warnings(harness: dict) -> "list[str]":
    """A lock left beside one of HARNESS's files by a client that stopped
    mid-write, named: the client takes over the one beside its config, never
    one beside a legacy file, which it no longer writes."""
    client = CLIENTS.get(harness["kind"])
    tails = {harness["config"]: f" — {client} takes it over on its next write"} if harness.get("config") else {}
    tails.update({file: " beside a file it no longer reads — the wizard cleans that file; remove the lock by hand"
                  for file in harness.get("legacy_configs", [])})
    found = [(held(Path(file), harness["kind"]), tail) for file, tail in tails.items()]
    return [f"{harness['name']}: {lock[0]} is older than {STALE_S} s, left by a {client} that stopped mid-write{tail}"
            for lock, tail in found if lock and not lock[1]]
