"""The velesdb-memory binary and the shared daemon, for the install wizard.

find_binary looks for an installed velesdb-memory, ensure_binary installs
one when there is none (the sha256-verified release archive, else `cargo
install`), and run_daemon_installer runs install-memory-daemon, then waits
for the daemon's /health to answer.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

import wizard_embedder
import wizard_paths
import wizard_release
import wizard_resources


_EXE = ".exe" if sys.platform == "win32" else ""


def _install_destinations() -> "list[Path]":
    """Where apply installs a missing binary: cargo's bin dir, the release's."""
    return [Path.home() / ".cargo" / "bin" / f"velesdb-memory{_EXE}",
            wizard_release.install_path(wizard_paths.detect_platform(), Path.home(), os.environ)]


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
    candidates = [*_install_destinations(), wizard_resources.REPO_ROOT / "target" / "release" / f"velesdb-memory{_EXE}"]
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
    return wizard_resources.RESOURCE_ROOT / "scripts" / name


def is_source_checkout() -> bool:
    """A git checkout with cargo: the daemon installer can build from it.
    Anything else — packaged build, copied script — installs from the release."""
    root = wizard_resources.REPO_ROOT
    return (not wizard_resources.FROZEN and (root / ".git").exists()
            and (root / "crates" / "velesdb-memory").is_dir() and shutil.which("cargo") is not None)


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
                           cwd=str(wizard_resources.REPO_ROOT) if source else None)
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
