"""The install wizard's writes to the harness configs.

wire_target is what a harness is wired to, writes the files apply writes
for it, and wire_harness writes them: a backup, a unique temporary file
swapped in with os.replace, then the result read back as the harness reads
it. config_write_refusal says which configs the writers would not replace;
the plan asks it of every config it rewrites.
"""

from __future__ import annotations

import contextlib
import glob
import os
import shutil
import tempfile
from pathlib import Path
from typing import Callable

import wizard_bridge
import wizard_claude
import wizard_entries
import wizard_harnesses
import wizard_mcp_config
import wizard_paths
import wizard_settings_lock


def cleaned(h: dict) -> "list[str]":
    """The files H read before whose entry of ours apply removes."""
    return [file for file in h.get("legacy_configs", []) if file not in h.get("legacy_locked", {})]


def writes(h: dict, target: "wizard_entries.Target") -> "list[tuple[Path, Callable[[], bytes]]]":
    """The files apply writes for harness H, each with how its bytes are
    built: its config, and each file it read before where an entry of ours
    is left (removed: the harness would read it back); the first of those
    is the entry rewired. One whose client is writing it (legacy_locked) is
    left, a warning of the plan."""
    path, stale = Path(h["config"]), [Path(file) for file in cleaned(h)]
    legacy = next(iter(h.get("legacy_configs", [])), None)
    legacy = Path(legacy) if legacy else None
    writes = [(path, lambda: wizard_entries.rewrite(h["kind"], path, target, legacy))]
    return writes + [(file, lambda file=file: wizard_entries.unwired(h["kind"], file)) for file in stale]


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
    return wizard_bridge.resolve(wizard_paths.detect_platform()["os"])


def _desktop_bridge(desktop: dict) -> "wizard_bridge.Bridge | str":
    """The bridge the plan resolved for DESKTOP (_planned_bridge), else
    resolved now: Node.js is checked once per plan."""
    planned = desktop.get("bridge")
    if planned is None:
        return desktop_bridge()
    return wizard_bridge.Bridge(**planned) if isinstance(planned, dict) else planned


def daemon_url(port: int) -> str:
    """The MCP endpoint of the shared daemon on PORT: what every http entry
    the wizard writes points at."""
    return f"https://127.0.0.1:{port}/mcp"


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
        return wizard_harnesses.skipped(harness["name"], str(e))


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
    (path, data), *stale = [(file, build()) for file, build in writes(harness, target)]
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
