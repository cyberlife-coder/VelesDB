"""The repository and the loaded scripts the version-stamp tests share.

`test_check_version_stamps.py` and `version_stamps_bumper_cases.py` both read
them; the guard and the bumper are loaded once.
"""

from __future__ import annotations

import contextlib
import datetime
import importlib.util
import io
import subprocess
import sys
import types
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "check-version-stamps.py"


def _load_script() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("check_version_stamps", SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


mod = _load_script()


ROOT = SCRIPT_PATH.parent.parent


def _load_bump() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("bump_version_for_stamp_tests", SCRIPT_PATH.with_name("bump_version.py"))
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load bump_version.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


bump = _load_bump()
SOME_DAY = datetime.date(2000, 1, 1)


def workspace_manifest(version: str) -> str:
    """A root manifest at `version`, the pin of its own path dependency with it."""
    return f'[workspace.package]\nversion = "{version}"\n\n[workspace.dependencies]\nvelesdb-core = {{ path = "crates/velesdb-core", version = "{version}" }}\n'


class StampRepo:
    """A repository with the two manifests that own a version, and one commit."""

    def __init__(self, directory: str, files: "dict[str, str]") -> None:
        self.root = Path(directory)
        self.write({"Cargo.toml": workspace_manifest("8.2.0"), "crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.18.0"\n'})
        self.write(files)
        self.git("init", "-q")
        self.commit("base")

    def git(self, *args: str) -> None:
        subprocess.run(["git", "-C", str(self.root), *args], check=True, capture_output=True)

    def commit(self, message: str) -> None:
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", message)

    def move(self, old: str, new: str) -> None:
        (self.root / new).parent.mkdir(parents=True, exist_ok=True)
        self.git("mv", old, new)

    def write(self, files: "dict[str, str]") -> None:
        for name, text in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

    def verdict(self) -> "tuple[int, str]":
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = mod.main(["--root", str(self.root), "--base", "HEAD"])
        return code, out.getvalue()
