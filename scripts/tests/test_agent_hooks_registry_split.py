"""The agent-hook installer and its registry half load together, wherever it runs.

`sync-agent-hooks.py` grew past the file budget (review r3), so each client's
root, hook table and JSON registry moved to `scripts/agent_hooks_registry.py`,
and later (review r6) the path checks and the `--stage` build moved to
`scripts/agent_hooks_staging.py`, then the command the installer writes
and its inverse to `scripts/agent_hooks_commands.py`, and the one rename
primitive to `scripts/agent_hooks_renames.py`.
The installer is loaded by path everywhere it runs — `python3
scripts/sync-agent-hooks.py`, the install wizard's `wizard_resources.load_script`
in a checkout and in the extracted source bundle, and the PyInstaller build —
so each of those must find the siblings, and the packaged builds must carry
them.
"""

from __future__ import annotations

import importlib.util
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
REGISTRY = "agent_hooks_registry"
#: Every module the installer imports from beside itself.
SIBLINGS = (REGISTRY, "agent_hooks_staging", "agent_hooks_commands", "agent_hooks_renames")

#: Loads the wizard from SCRIPTS_DIR, loads the installer through it (as
#: `install_hooks` does), and dry-runs a stage: every name the installer
#: reads from its registry half is reached. Run with `-I`, so nothing but
#: what the installer arranges itself is on sys.path.
LOAD_THROUGH_THE_WIZARD = """
import sys
scripts, target = sys.argv[1], sys.argv[2]
sys.path.insert(0, scripts)
import velesdb_install_wizard  # noqa: F401 - the wizard's own imports resolve too
import wizard_resources
sync = wizard_resources.load_script("sync-agent-hooks.py")
for name in ("agent_hooks_registry", "agent_hooks_staging", "agent_hooks_commands", "agent_hooks_renames"):
    print(sys.modules[name].__file__)
sys.exit(sync.main(["--stage", target, "--dry-run"]))
"""


def _load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class TheInstallerFindsItsRegistry(unittest.TestCase):
    def load_through_the_wizard(self, scripts: Path, tmp: Path) -> "subprocess.CompletedProcess[str]":
        return subprocess.run(
            [sys.executable, "-I", "-c", LOAD_THROUGH_THE_WIZARD, str(scripts), str(tmp / "staged")],
            capture_output=True,
            text=True,
            cwd=tmp,
            timeout=120,
            check=False,
        )

    def test_run_as_a_script_from_another_directory(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(
                [sys.executable, "-I", str(SCRIPTS / "sync-agent-hooks.py"),
                 "--stage", str(Path(tmp) / "staged"), "--dry-run"],
                capture_output=True, text=True, cwd=tmp, timeout=120, check=False,
            )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("would stage claude-code", result.stdout)

    def test_a_checkout_loads_both_through_the_wizard(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result = self.load_through_the_wizard(SCRIPTS, Path(tmp))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines()[:4], [str(SCRIPTS / f"{name}.py") for name in SIBLINGS])

    def test_the_source_bundle_loads_both_through_the_wizard(self) -> None:
        if str(SCRIPTS) not in sys.path:
            sys.path.insert(0, str(SCRIPTS))
        pkg = _load("package_wizard_for_split", "package_wizard.py")
        with tempfile.TemporaryDirectory() as tmp:
            asset = pkg.build_source_bundle("0.18.0", Path(tmp))
            with tarfile.open(asset) as tar:
                tar.extractall(Path(tmp) / "x", filter="data")
            scripts = Path(tmp) / "x" / "velesdb-install-wizard" / "scripts"

            result = self.load_through_the_wizard(scripts, Path(tmp))

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines()[:4], [str(scripts / f"{name}.py") for name in SIBLINGS])


class ThePackagedBuildCarriesTheRegistry(unittest.TestCase):
    """PyInstaller is not run here; what it is given is checked instead."""

    def setUp(self) -> None:
        if str(SCRIPTS) not in sys.path:
            sys.path.insert(0, str(SCRIPTS))
        self.pkg = _load("package_wizard_for_split", "package_wizard.py")

    def test_it_is_a_bundled_resource_at_its_repo_path(self) -> None:
        resources = _load("wizard_resources_for_split", "wizard_resources.py")
        bundled = {(src.relative_to(self.pkg.REPO_ROOT).as_posix(), dest) for src, dest in self.pkg.bundled_data()}
        for name in SIBLINGS:
            with self.subTest(name=name):
                self.assertIn(f"scripts/{name}.py", resources.BUNDLED_RESOURCES)
                self.assertIn((f"scripts/{name}.py", "scripts"), bundled)

    def test_it_and_its_imports_are_hidden_imports(self) -> None:
        # The installer imports it, so the build's analysis must be told;
        # `--paths scripts` lets PyInstaller find it.
        imports = self.pkg.resource_imports()
        for name in SIBLINGS:
            self.assertIn(name, imports)
        self.assertIn("shlex", imports)


if __name__ == "__main__":
    unittest.main()
