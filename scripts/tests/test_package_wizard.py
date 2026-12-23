"""Tests for scripts/package_wizard.py + scripts/validate_package.py (#2759 packaging)."""

from __future__ import annotations

import ast
import importlib.util
import io
import struct
import sys
import tarfile
import tempfile
import unittest
from unittest import mock
import zlib
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))


def _load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / filename)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


from scripts.tests.wizard_test_support import SCRATCH  # noqa: E402

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME, for the wizards it runs

pkg = _load("package_wizard", "package_wizard.py")
ver = _load("validate_package", "validate_package.py")

SIGNATURE = b'BUILD_SIGNATURE = "WISCALE-PKG-SIG v1 publisher=WiScale product=velesdb-install-wizard version=0.18.0"\n'


def fake_pyinstaller_executable(entries: dict[str, bytes], compress: bool = True) -> bytes:
    """An executable stub followed by a PyInstaller-6 CArchive: data, TOC, cookie."""
    stub = b"\x7fELF bootloader stub " * 8
    data, toc = b"", b""
    for name, payload in entries.items():
        stored = zlib.compress(payload) if compress else payload
        raw_name = name.encode() + b"\0"
        raw_name += b"\0" * (-(struct.calcsize("!IIIIBc") + len(raw_name)) % 16)
        header_len = struct.calcsize("!IIIIBc") + len(raw_name)
        toc += struct.pack("!IIIIBc", header_len, len(data), len(stored), len(payload), int(compress), b"x") + raw_name
        data += stored
    cookie_len = struct.calcsize("!8sIIII64s")
    archive_len = len(data) + len(toc) + cookie_len
    cookie = struct.pack("!8sIIII64s", b"MEI\014\013\012\013\016", archive_len, len(data), len(toc), 313, b"libpython3.13.so")
    return stub + data + toc + cookie


class PackagePlanTests(unittest.TestCase):
    def test_assets_are_named_per_target_like_the_daemon_archives(self):
        self.assertEqual(pkg.asset_names("x86_64-pc-windows-msvc"), ["velesdb-install-wizard-x86_64-pc-windows-msvc.exe"])
        self.assertEqual(pkg.asset_names("aarch64-apple-darwin"),
                         ["velesdb-install-wizard-aarch64-apple-darwin.tar.gz", "velesdb-install-wizard-aarch64-apple-darwin.dmg"])
        self.assertEqual(pkg.asset_names("x86_64-unknown-linux-gnu"), ["velesdb-install-wizard-x86_64-unknown-linux-gnu.tar.gz"])

    def test_version_defaults_to_the_memory_crate(self):
        self.assertRegex(pkg.memory_version(), r"^\d+\.\d+\.\d+")
        self.assertEqual(pkg.plan("x86_64-unknown-linux-gnu", "0.18.0", Path("/tmp/d"))["version"], "0.18.0")

    def test_the_version_is_the_memory_crate_s_own_and_never_a_dependency_s(self):
        # Read by the one manifest reader of the version tools (review r15 L1).
        manifest = '[dependencies.libc]\nversion = "0.2.186"\n\n[package]\nname = "velesdb-memory"\nversion = "0.18.0"\n'
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "crates" / "velesdb-memory" / "Cargo.toml"
            path.parent.mkdir(parents=True)
            path.write_text(manifest, encoding="utf-8")
            self.assertEqual(pkg.memory_version(Path(tmp)), "0.18.0")
            path.write_text(manifest.replace('version = "0.18.0"', "version.workspace = true"), encoding="utf-8")
            with self.assertRaisesRegex(SystemExit, f"cannot read {path}: inherits the workspace version"):
                pkg.memory_version(Path(tmp))

    def test_every_runtime_resource_and_skill_is_bundled_at_its_repo_path(self):
        bundled = {(src.relative_to(pkg.REPO_ROOT).as_posix(), dest) for src, dest in pkg.bundled_data()}
        self.assertIn(("scripts/install-memory-daemon.sh", "scripts"), bundled)
        self.assertIn(("scripts/install-memory-daemon.ps1", "scripts"), bundled)
        self.assertIn(("scripts/sync-skills.py", "scripts"), bundled)
        self.assertIn(("scripts/sync-agent-hooks.py", "scripts"), bundled)
        self.assertIn(("integrations/agent-hooks/claude-code", "integrations/agent-hooks/claude-code"), bundled)
        self.assertIn(("integrations/agent-hooks/shared", "integrations/agent-hooks/shared"), bundled)
        self.assertNotIn(("integrations/agent-hooks/test", "integrations/agent-hooks/test"), bundled)
        self.assertIn(("crates/velesdb-memory/skill/velesdb-memory", "crates/velesdb-memory/skill/velesdb-memory"), bundled)
        for src, _ in pkg.bundled_data():
            self.assertTrue(src.exists(), src)

    def test_pyinstaller_cmd_carries_resources_and_windows_version_file(self):
        with tempfile.TemporaryDirectory() as d:
            work = Path(d)
            meta = work / "_wizard_build_meta.py"
            meta.write_text(pkg.build_meta_source("0.18.0"))
            cmd = pkg.pyinstaller_cmd("x86_64-pc-windows-msvc", "0.18.0", work / "out", work, meta)
            self.assertIn("--onefile", cmd)
            self.assertIn("--version-file", cmd)
            self.assertTrue(cmd[-1].endswith("velesdb_install_wizard.py"))
            self.assertTrue(any(c.endswith("install-memory-daemon.ps1:scripts") for c in cmd))
            linux = pkg.pyinstaller_cmd("x86_64-unknown-linux-gnu", "0.18.0", work / "out", work, meta)
            self.assertNotIn("--version-file", linux)

    def test_imports_of_dynamically_loaded_scripts_are_hidden_imports(self):
        # agent_hooks_registry.py (imported by sync-agent-hooks.py) imports
        # shlex, which the wizard itself never does
        self.assertIn("shlex", pkg.resource_imports())
        self.assertNotIn("__future__", pkg.resource_imports())
        with tempfile.TemporaryDirectory() as d:
            work = Path(d)
            meta = work / "_wizard_build_meta.py"
            meta.write_text(pkg.build_meta_source("0.18.0"))
            cmd = pkg.pyinstaller_cmd("x86_64-unknown-linux-gnu", "0.18.0", work / "out", work, meta)
        self.assertIn("shlex", [cmd[i + 1] for i, c in enumerate(cmd) if c == "--hidden-import"])

    def test_windows_version_resource_has_wiscale(self):
        rc = pkg.windows_version_resource("0.18.0")
        self.assertIn("StringStruct('CompanyName', 'WiScale')", rc)
        self.assertIn("filevers=(0, 18, 0, 0)", rc)

    def test_windows_version_resource_is_the_python_expression_pyinstaller_evals(self):
        # PyInstaller's load_version_info_from_text_file runs eval() on the
        # file: only its versioninfo constructors and literals may appear.
        allowed = {"VSVersionInfo", "FixedFileInfo", "StringFileInfo", "StringTable",
                   "StringStruct", "VarFileInfo", "VarStruct"}
        tree = ast.parse(pkg.windows_version_resource("0.18.0"), mode="eval")
        names = {n.id for n in ast.walk(tree) if isinstance(n, ast.Name)}
        self.assertLessEqual(names, allowed)
        self.assertEqual(tree.body.func.id, "VSVersionInfo")

    def test_windows_version_resource_loads_with_pyinstallers_own_parser(self):
        try:
            import PyInstaller.compat as compat
            if not hasattr(compat, "win32api"):  # only imported on Windows; unused by the parser
                compat.win32api = None
            from PyInstaller.utils.win32 import versioninfo
        except ImportError:
            self.skipTest("PyInstaller (and pefile) not installed")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "version.txt"
            path.write_text(pkg.windows_version_resource("0.18.0"), encoding="utf-8")
            info = versioninfo.load_version_info_from_text_file(str(path))
        self.assertIn("WiScale", str(info))

    def test_build_meta_carries_signature_and_version(self):
        src = pkg.build_meta_source("9.9.9")
        self.assertIn("WISCALE-PKG-SIG v1 publisher=WiScale", src)
        self.assertIn('BUILD_VERSION = "9.9.9"', src)

    def test_macos_launcher_runs_the_wizard_beside_it(self):
        launcher = pkg.macos_command_launcher()
        self.assertTrue(launcher.startswith("#!/bin/bash"))
        self.assertIn('cd "$(dirname "$0")"', launcher)
        self.assertIn("./velesdb-install-wizard", launcher)

    def test_sidecar_matches_the_daemon_archive_format(self):
        with tempfile.TemporaryDirectory() as d:
            asset = Path(d) / "velesdb-install-wizard-x86_64-unknown-linux-gnu.tar.gz"
            asset.write_bytes(b"payload")
            sidecar = pkg.write_sidecar(asset)
            self.assertEqual(sidecar.read_text(), f"{pkg.sha256_file(asset)}  {asset.name}\n")

    def test_dry_run_builds_nothing(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(pkg.main(["--target", "x86_64-unknown-linux-gnu", "--out", d]), 0)
            self.assertEqual(list(Path(d).iterdir()), [])

    def test_apply_builds_the_planned_target(self):
        calls = []
        with tempfile.TemporaryDirectory() as d, \
                mock.patch.object(pkg, "detect_target", return_value="x86_64-unknown-linux-gnu"), \
                mock.patch.object(pkg, "build", side_effect=lambda *a: calls.append(a) or 0):
            self.assertEqual(pkg.main(["--apply", "--version", "1.2.3", "--out", d]), 0)
        self.assertEqual(calls, [("x86_64-unknown-linux-gnu", "1.2.3", Path(d))])

    def test_apply_refuses_another_machine_s_target(self):
        err = io.StringIO()
        with tempfile.TemporaryDirectory() as d, \
                mock.patch.object(pkg, "detect_target", return_value="x86_64-unknown-linux-gnu"), \
                mock.patch.object(pkg, "build") as build, mock.patch.object(sys, "stderr", err):
            self.assertEqual(pkg.main(["--apply", "--target", "aarch64-apple-darwin", "--out", d]), 2)
        build.assert_not_called()
        self.assertIn("cannot build aarch64-apple-darwin on this machine", err.getvalue())

    def test_source_refuses_a_bundle_that_does_not_run(self):
        err = io.StringIO()
        with tempfile.TemporaryDirectory() as d, \
                mock.patch.object(pkg, "build_source_bundle", return_value=Path(d) / "a.tar.gz"), \
                mock.patch.object(pkg, "smoke_source_bundle", return_value="exit 1"), \
                mock.patch.object(pkg, "write_sidecar") as sidecar, mock.patch.object(sys, "stderr", err):
            self.assertEqual(pkg.main(["--source", "--version", "1.2.3", "--out", d]), 1)
        sidecar.assert_not_called()
        self.assertIn("source bundle REFUSED: exit 1", err.getvalue())

    def test_source_names_a_bundle_that_runs(self):
        out = io.StringIO()
        with tempfile.TemporaryDirectory() as d:
            asset = Path(d) / "a.tar.gz"
            with mock.patch.object(pkg, "build_source_bundle", return_value=asset) as bundle, \
                    mock.patch.object(pkg, "smoke_source_bundle", return_value=None), \
                    mock.patch.object(pkg, "write_sidecar", return_value=Path(d) / "a.tar.gz.sha256"), \
                    mock.patch.object(sys, "stdout", out):
                self.assertEqual(pkg.main(["--source", "--version", "1.2.3", "--out", d]), 0)
            bundle.assert_called_once_with("1.2.3", Path(d))
        self.assertIn(f"asset: {asset} (a.tar.gz.sha256, runs)", out.getvalue())



class SourceBundleTests(unittest.TestCase):
    """The asset for a platform with no native build (Intel Macs): the wizard
    and every resource it reads, runnable with any python3 >= 3.9."""

    def test_the_wizard_modules_are_found_through_its_imports(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "entry.py").write_text("import json\nimport helper_a\n", encoding="utf-8")
            (root / "helper_a.py").write_text("from helper_b import x\n", encoding="utf-8")
            (root / "helper_b.py").write_text("x = 1\n", encoding="utf-8")
            (root / "unused.py").write_text("", encoding="utf-8")
            names = [p.name for p in pkg.wizard_modules(root / "entry.py")]
        self.assertEqual(names, ["entry.py", "helper_a.py", "helper_b.py"])

    def test_every_wizard_module_is_found_through_the_entry_s_imports(self):
        found = {path.name for path in pkg.wizard_modules()}
        self.assertLessEqual({path.name for path in pkg.SCRIPT_DIR.glob("wizard_*.py")}, found)
        self.assertLessEqual({"wizard_harnesses.py", "wizard_store_lock.py", "wizard_plan.py", "wizard_write.py",
                              "wizard_render.py", "wizard_menu.py", "wizard_apply.py", "wizard_binary.py",
                              "wizard_skills_hooks.py", "wizard_resources.py"}, found)

    def test_bundle_carries_the_wizard_and_everything_it_reads(self):
        names = {arc for _, arc in pkg.source_members()}
        self.assertIn("scripts/velesdb_install_wizard.py", names)
        self.assertIn("scripts/wizard_release.py", names)
        self.assertIn("scripts/sync-agent-hooks.py", names)
        self.assertIn("integrations/agent-hooks/shared/hooks/lib/common.sh", names)
        self.assertIn("crates/velesdb-memory/skill/velesdb-memory/SKILL.md", names)
        self.assertFalse(any("/test/" in n or "__pycache__" in n for n in names), names)

    def test_bundle_carries_the_config_reader_and_the_writers(self):
        names = {arc for _, arc in pkg.source_members()}
        for module in ("wizard_mcp_config", "wizard_toml", "wizard_entries", "wizard_json"):
            self.assertIn(f"scripts/{module}.py", names)

    @unittest.skipIf(sys.version_info < (3, 11), "Vibe's config is read with the stdlib TOML parser")
    def test_the_extracted_bundle_reads_configs_through_its_own_modules(self):
        """--version only imports them: a plan reads a JSON and a TOML config,
        through wizard_mcp_config, from the bundle alone."""
        import json
        import subprocess
        with tempfile.TemporaryDirectory() as d:
            with tarfile.open(pkg.build_source_bundle("0.18.0", Path(d))) as tar:
                tar.extractall(Path(d) / "x", filter="data")
            home = Path(d) / "home"
            old = "https://127.0.0.1:18090/mcp"
            (home / ".vibe").mkdir(parents=True)
            (home / ".vibe" / "config.toml").write_text(f'[[mcp_servers]]\nname = "velesdb-memory"\nurl = "{old}"\n',
                                                        encoding="utf-8")
            (home / ".cursor").mkdir()
            (home / ".cursor" / "mcp.json").write_text(json.dumps({"mcpServers": {"velesdb-memory": {"url": old}}}),
                                                       encoding="utf-8")
            wizard = Path(d) / "x" / "velesdb-install-wizard" / "scripts" / "velesdb_install_wizard.py"
            # -E -s and a cwd outside the checkout: only the bundle's own modules can be imported
            run = subprocess.run([sys.executable, "-E", "-s", str(wizard), "--home", str(home), "--no-cli-scan",
                                  "--json", "--mode", "daemon", "--port", "18091", "--store", str(home / "store")],
                                 capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL, cwd=d)
        self.assertEqual(run.returncode, 0, run.stderr)
        plan = json.loads(run.stdout)
        urls = {h["name"]: h["velesdb_memory_url"] for h in plan["harnesses"] if h["installed"]}
        self.assertEqual(urls, {"cursor": old, "vibe": old})

    def test_extracted_bundle_runs_and_verifies(self):
        import subprocess
        with tempfile.TemporaryDirectory() as d:
            out = Path(d) / "dist"
            out.mkdir()
            asset = pkg.build_source_bundle("0.18.0", out)
            pkg.write_sidecar(asset)
            self.assertEqual(asset.name, "velesdb-install-wizard-src.tar.gz")
            ok, logs = ver.verify(asset)
            self.assertTrue(ok, logs)
            with tarfile.open(asset) as tar:
                tar.extractall(Path(d) / "x", filter="data")
            root = Path(d) / "x" / "velesdb-install-wizard"
            run = subprocess.run([sys.executable, str(root / "scripts" / "velesdb_install_wizard.py"), "--version"],
                                 capture_output=True, text=True, timeout=60)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertIn("velesdb-install-wizard 0.18.0", run.stdout)
            self.assertIn("WISCALE-PKG-SIG v1", run.stdout)

    def test_the_source_build_runs_its_own_bundle(self):
        with tempfile.TemporaryDirectory() as d:
            asset = pkg.build_source_bundle("0.18.0", Path(d))
            self.assertIsNone(pkg.smoke_source_bundle(asset, "0.18.0"))
            self.assertIn("not 'velesdb-install-wizard 0.19.0'", pkg.smoke_source_bundle(asset, "0.19.0"))


class VerifyPackageTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)

    def _asset(self, name: str, payload: bytes, sidecar_hash: "str | None" = None) -> Path:
        asset = self.dir / name
        asset.write_bytes(payload)
        digest = sidecar_hash or ver.sha256_bytes(payload)
        (self.dir / f"{name}.sha256").write_text(f"{digest}  {name}\n")
        return asset

    def _tar_gz(self, member: bytes) -> bytes:
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tar:
            info = tarfile.TarInfo("velesdb-install-wizard")
            info.size = len(member)
            tar.addfile(info, io.BytesIO(member))
        return buf.getvalue()

    def test_signature_is_read_from_the_compressed_pyinstaller_archive(self):
        exe = fake_pyinstaller_executable({"PYZ.pyz": b"x" * 64, "_wizard_build_meta.py": SIGNATURE})
        self.assertNotIn(b"WISCALE-PKG-SIG", exe)  # compressed: a raw grep cannot see it
        self.assertEqual(ver.publisher(exe), "WiScale")

    def test_official_exe_verifies(self):
        asset = self._asset("velesdb-install-wizard-x86_64-pc-windows-msvc.exe",
                            fake_pyinstaller_executable({"_wizard_build_meta.py": SIGNATURE}))
        ok, logs = ver.verify(asset)
        self.assertTrue(ok, logs)

    def test_tarball_binary_is_checked(self):
        exe = fake_pyinstaller_executable({"_wizard_build_meta.py": SIGNATURE})
        asset = self._asset("velesdb-install-wizard-x86_64-unknown-linux-gnu.tar.gz", self._tar_gz(exe))
        ok, logs = ver.verify(asset)
        self.assertTrue(ok, logs)

    def test_unsigned_build_fails(self):
        exe = fake_pyinstaller_executable({"PYZ.pyz": b"x"})
        ok, logs = ver.verify(self._asset("velesdb-install-wizard-x86_64-pc-windows-msvc.exe", exe))
        self.assertFalse(ok)
        self.assertIn("NOT found", logs[-1])

    def test_tampered_asset_fails(self):
        asset = self._asset("velesdb-install-wizard-x86_64-pc-windows-msvc.exe", b"MZ", sidecar_hash="0" * 64)
        ok, logs = ver.verify(asset)
        self.assertFalse(ok)
        self.assertIn("MISMATCH", logs[-1])

    def test_missing_checksum_file_fails(self):
        asset = self.dir / "velesdb-install-wizard-x86_64-pc-windows-msvc.exe"
        asset.write_bytes(fake_pyinstaller_executable({"_wizard_build_meta.py": SIGNATURE}))
        ok, logs = ver.verify(asset)
        self.assertFalse(ok)
        self.assertIn("no checksum file", logs[-1])

    def test_dmg_is_sha256_only(self):
        ok, logs = ver.verify(self._asset("velesdb-install-wizard-aarch64-apple-darwin.dmg", b"koly"))
        self.assertTrue(ok, logs)
        self.assertIn(".dmg", logs[-1])

    def test_main_exit_codes(self):
        good = self._asset("velesdb-install-wizard-x86_64-pc-windows-msvc.exe",
                           fake_pyinstaller_executable({"_wizard_build_meta.py": SIGNATURE}))
        self.assertEqual(ver.main([str(good)]), 0)
        self.assertEqual(ver.main([str(self.dir / "nope.exe")]), 1)


if __name__ == "__main__":
    unittest.main()
