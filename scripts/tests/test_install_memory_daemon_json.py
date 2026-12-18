"""Executable contracts for the JSON client configs both daemon installers
write: the PowerShell installer's one JSON writer (whole documents, UTF-8
without BOM, a too-deep document refused), the uninstall cleanup, Devin's
stale entry in config.json, and the outcome record each client is summed up
by. They run the real scripts with HOME in a scratch directory."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import unittest
from pathlib import Path
from typing import Callable

from scripts.tests.test_install_memory_daemon import (POWERSHELL_INSTALLER, REPO_ROOT, SHELL_INSTALLER,
                                                      InstallerHarness)


class PowerShellUninstallTests(InstallerHarness):
    def test_failed_native_removals_do_not_skip_json_cleanup(self) -> None:
        self._write_executable("claude", "#!/bin/sh\nexit 41\n")
        desktop_dir = self.root / "appdata" / "Claude"
        desktop_dir.mkdir(parents=True)
        config = desktop_dir / "claude_desktop_config.json"
        env = self.environment()
        env["FAKE_CODEX_REMOVE_EXIT"] = "42"
        quoted_path = str(POWERSHELL_INSTALLER).replace("'", "''")
        for preference in ("$true", "$false"):
            with self.subTest(native_errors_terminate=preference):
                config.write_text(
                    json.dumps(
                        {
                            "mcpServers": {
                                "velesdb-memory": {"command": "old"},
                                "foreign": {"command": "keep"},
                            },
                            "keep": True,
                        }
                    ),
                    encoding="utf-8",
                )
                command = (
                    f"$PSNativeCommandUseErrorActionPreference = {preference}; "
                    "function Unregister-ScheduledTask { param($TaskName, $TaskPath, "
                    "[switch]$Confirm, $ErrorAction) }; "
                    f"& '{quoted_path}' -Uninstall"
                )

                result = self.run_pwsh(command, env)

                self.assertEqual(result.returncode, 0, result.stdout)
                after = json.loads(config.read_text(encoding="utf-8"))
                self.assertNotIn("velesdb-memory", after["mcpServers"])
                self.assertEqual(
                    after["mcpServers"]["foreign"], {"command": "keep"}
                )
                self.assertTrue(after["keep"])
                self.assertIn(
                    "Could not remove the Claude Code entry", result.stdout
                )
                self.assertIn("Could not remove the Codex entry", result.stdout)


def nested(levels: int) -> dict:
    """A JSON object LEVELS deep, a non-ASCII string at the bottom."""
    value: dict = {"leaf": "café"}
    for _ in range(levels - 1):
        value = {"n": value}
    return value


class PowerShellJsonWriteTests(InstallerHarness):
    """Every JSON config the PowerShell installer writes goes through one
    writer: the whole document (ConvertTo-Json -Depth 100, and a document
    deeper than that refused by name, never truncated), UTF-8 without BOM.
    A config.json it cannot parse is reported, never silently left."""

    URL = "https://127.0.0.1:18090/mcp"

    @staticmethod
    def skipped_clients() -> list[str]:
        return ["claude-code", "codex", "claude-desktop"]

    def setUp(self) -> None:
        super().setUp()
        self.windsurf = self.home / ".codeium" / "windsurf" / "mcp_config.json"
        self.windsurf.parent.mkdir(parents=True)
        self.devin_dir = self.root / "appdata" / "devin"

    def test_a_deep_document_is_written_whole_as_utf8_without_bom(self) -> None:
        document = {"deep": nested(40), "mcpServers": {"other": {"command": "café"}}}
        self.windsurf.write_text(json.dumps(document), encoding="utf-8")
        result = self.run_powershell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        raw = self.windsurf.read_bytes()
        self.assertFalse(raw.startswith(b"\xef\xbb\xbf"), raw[:8])
        document["mcpServers"]["velesdb-memory"] = {"serverUrl": self.URL}
        self.assertEqual(json.loads(raw.decode("utf-8")), document)

    def test_a_document_deeper_than_the_writer_reaches_is_refused_by_name(self) -> None:
        text = json.dumps({"deep": nested(120), "mcpServers": {}})
        self.windsurf.write_text(text, encoding="utf-8")
        result = self.run_powershell(self.environment())
        self.assertIn("mcp_config.json nests deeper than 100 levels", result.stdout)
        self.assertEqual(self.windsurf.read_text(encoding="utf-8"), text)
        self.assertEqual([p.name for p in self.windsurf.parent.iterdir()], ["mcp_config.json"])  # no backup

    def test_a_config_json_too_deep_to_clean_gets_no_backup(self) -> None:
        self.devin_dir.mkdir(parents=True)
        text = json.dumps({"deep": nested(120), "mcpServers": {"velesdb-memory": {"command": "/old"}}})
        (self.devin_dir / "config.json").write_text(text, encoding="utf-8")
        result = self.run_powershell(self.environment())
        self.assertIn("config.json nests deeper than 100 levels", result.stdout)
        self.assertEqual((self.devin_dir / "config.json").read_text(encoding="utf-8"), text)
        self.assertEqual(sorted(p.name for p in self.devin_dir.iterdir() if "config.json" in p.name and
                                "mcp_" not in p.name), ["config.json"])

    def test_devin_s_stale_entry_is_removed_from_a_deep_config_json_whole(self) -> None:
        self.devin_dir.mkdir(parents=True)
        legacy = {"hooks": nested(30), "mcpServers": {"velesdb-memory": {"command": "/old"}, "o": {"command": "o"}}}
        (self.devin_dir / "config.json").write_text(json.dumps(legacy), encoding="utf-8")
        result = self.run_powershell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        raw = (self.devin_dir / "config.json").read_bytes()
        self.assertFalse(raw.startswith(b"\xef\xbb\xbf"), raw[:8])
        del legacy["mcpServers"]["velesdb-memory"]
        self.assertEqual(json.loads(raw.decode("utf-8")), legacy)

    def test_an_unparsable_config_json_is_reported_by_name(self) -> None:
        self.devin_dir.mkdir(parents=True)
        (self.devin_dir / "config.json").write_text("{not json", encoding="utf-8")
        result = self.run_powershell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("; a stale velesdb-memory entry may remain in ", result.stdout)  # under $env:APPDATA\devin
        self.assertIn("config.json — it is not valid JSON; remove it by hand if it is there", result.stdout)
        self.assertEqual((self.devin_dir / "config.json").read_text(encoding="utf-8"), "{not json")

    def test_the_shell_installer_reports_an_unparsable_config_json_alike(self) -> None:
        if shutil.which("jq") is None or os.name == "nt":
            self.skipTest("the shell installer needs bash and jq")
        legacy = self.home / ".config" / "devin" / "config.json"
        legacy.parent.mkdir(parents=True)
        legacy.write_text("{not json", encoding="utf-8")
        result = self.run_shell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn(f"; a stale velesdb-memory entry may remain in {legacy} — it is not valid JSON; "
                      "remove it by hand if it is there", result.stdout)
        self.assertEqual(legacy.read_text(encoding="utf-8"), "{not json")


class ClientOutcomeSummaryTests(InstallerHarness):
    """Both installers keep one outcome record per client, written when the
    client's wiring ends and printed again by the summary: a client whose
    write was refused, or whose stale entry was left, is never summed up as
    "wired"."""

    @staticmethod
    def skipped_clients() -> list[str]:
        return ["claude-code", "codex", "claude-desktop"]

    @staticmethod
    def summary(stdout: str) -> "dict[str, str]":
        """The summary's line for each client: what follows `<client>: `."""
        tail = stdout.split("velesdb-memory daemon — summary", 1)[1]
        lines = (line.strip() for line in tail.splitlines())
        return dict(line.split(": ", 1) for line in lines
                    if line.split(":", 1)[0] in ("claude-code", "codex", "claude-desktop", "windsurf", "devin"))

    def run_both(self, prepare: "Callable[[Path, Path], None]") -> "dict[str, dict[str, str]]":
        """The summary of each installer run over a config tree PREPARE
        writes: (Windsurf's config, Devin's folder), where that installer looks."""
        if shutil.which("jq") is None or os.name == "nt":
            self.skipTest("the shell installer needs bash and jq")
        runs = {"sh": (self.run_shell, self.home / ".config" / "devin"),
                "ps1": (self.run_powershell, self.root / "appdata" / "devin")}
        summaries = {}
        for name, (run, devin) in runs.items():
            windsurf = self.home / ".codeium" / "windsurf" / "mcp_config.json"
            windsurf.parent.mkdir(parents=True, exist_ok=True)
            devin.mkdir(parents=True, exist_ok=True)
            prepare(windsurf, devin)
            result = run(self.environment())
            self.assertEqual(result.returncode, 0, result.stdout)
            summaries[name] = self.summary(result.stdout)
        return summaries

    def test_a_refused_write_is_summed_up_as_refused(self) -> None:
        def prepare(windsurf: Path, devin: Path) -> None:
            windsurf.write_text("{not json", encoding="utf-8")
            (devin / "mcp_config.json").write_text(json.dumps({"deep": nested(120)}), encoding="utf-8")
        for installer, summary in self.run_both(prepare).items():
            with self.subTest(installer=installer):
                self.assertTrue(summary["windsurf"].startswith("refused: "), summary)
                self.assertIn("not valid JSON", summary["windsurf"])
                self.assertEqual(summary["codex"], "skipped (--skip-client)" if installer == "sh"
                                 else "skipped (-SkipClient)")
                if installer == "ps1":
                    self.assertTrue(summary["devin"].startswith("refused: "), summary)
                    self.assertIn("nests deeper than 100 levels", summary["devin"])

    def test_a_stale_entry_left_behind_is_in_the_summary(self) -> None:
        def prepare(windsurf: Path, devin: Path) -> None:
            windsurf.write_text("{}", encoding="utf-8")
            (devin / "config.json").write_text("{not json", encoding="utf-8")
        for installer, summary in self.run_both(prepare).items():
            with self.subTest(installer=installer):
                self.assertTrue(summary["windsurf"].startswith("wired "), summary)
                self.assertIn("mcp_config.json", summary["windsurf"])
                self.assertTrue(summary["devin"].startswith("wired "), summary)
                self.assertIn("; a stale velesdb-memory entry may remain in ", summary["devin"])
                self.assertIn("config.json — it is not valid JSON", summary["devin"])

    def test_a_client_not_detected_is_skipped_with_the_reason(self) -> None:
        def prepare(windsurf: Path, devin: Path) -> None:
            devin.rmdir()
        for installer, summary in self.run_both(prepare).items():
            with self.subTest(installer=installer):
                self.assertTrue(summary["devin"].startswith("skipped (not detected"), summary)
                self.assertTrue(summary["claude-desktop"].startswith("skipped ("), summary)


class ShellJsonFileTests(InstallerHarness):
    """The shell installer replaces a JSON config through a file beside it
    that has the config's mode, and refuses a symlinked config, whose
    replace would cut the link: the wizard's rules."""

    @staticmethod
    def skipped_clients() -> list[str]:
        return ["claude-code", "codex", "claude-desktop"]

    def setUp(self) -> None:
        super().setUp()
        if shutil.which("jq") is None or os.name == "nt":
            self.skipTest("the shell installer needs bash and jq")
        self.windsurf = self.home / ".codeium" / "windsurf" / "mcp_config.json"
        self.devin = self.home / ".config" / "devin"
        for folder in (self.windsurf.parent, self.devin):
            folder.mkdir(parents=True)
        (self.devin / "mcp_config.json").write_text("{}", encoding="utf-8")
        self.legacy = {"theme": "dark", "mcpServers": {"velesdb-memory": {"command": "/old"}}}

    def test_a_rewritten_config_keeps_its_mode(self) -> None:
        self.windsurf.write_text("{}", encoding="utf-8")
        (self.devin / "config.json").write_text(json.dumps(self.legacy), encoding="utf-8")
        for path, mode in ((self.windsurf, 0o640), (self.devin / "config.json", 0o604)):
            path.chmod(mode)
        result = self.run_shell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("velesdb-memory", json.loads(self.windsurf.read_text(encoding="utf-8"))["mcpServers"])
        self.assertEqual(json.loads((self.devin / "config.json").read_text(encoding="utf-8")),
                         {"theme": "dark", "mcpServers": {}})
        for path, mode in ((self.windsurf, 0o640), (self.devin / "config.json", 0o604)):
            self.assertEqual(path.stat().st_mode & 0o777, mode, path)
        self.assertEqual(sorted(p.name for p in self.windsurf.parent.iterdir() if ".bak." not in p.name),
                         ["mcp_config.json"])

    def test_a_symlinked_config_is_refused_by_name_and_left_as_it_is(self) -> None:
        real = self.root / "real"
        real.mkdir()
        (real / "windsurf.json").write_text("{}", encoding="utf-8")
        (real / "devin.json").write_text(json.dumps(self.legacy), encoding="utf-8")
        self.windsurf.symlink_to(real / "windsurf.json")
        (self.devin / "config.json").symlink_to(real / "devin.json")
        result = self.run_shell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn(f"windsurf: refused: {self.windsurf} is a symlink — refusing to touch it", result.stdout)
        self.assertIn(f"; stale entry left in {self.devin / 'config.json'} — it is a symlink, refusing to touch it",
                      result.stdout)
        self.assertTrue(self.windsurf.is_symlink() and (self.devin / "config.json").is_symlink())
        self.assertEqual((real / "windsurf.json").read_text(encoding="utf-8"), "{}")
        self.assertEqual(json.loads((real / "devin.json").read_text(encoding="utf-8")), self.legacy)

    def link(self, path: Path, document: dict) -> Path:
        """PATH made a symlink to a file holding DOCUMENT; that file."""
        target = self.root / "real" / f"{path.parent.name}-{path.name}"
        target.parent.mkdir(exist_ok=True)
        target.write_text(json.dumps(document), encoding="utf-8")
        path.symlink_to(target)
        return target

    def test_a_symlinked_legacy_file_without_our_entry_is_no_concern(self) -> None:
        self.link(self.devin / "config.json", {"theme": "dark", "mcpServers": {"other": {"command": "o"}}})
        self.windsurf.write_text("{}", encoding="utf-8")
        result = self.run_shell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertNotIn("symlink", result.stdout)
        self.assertNotIn("stale", result.stdout)

    def test_the_uninstall_names_a_symlinked_config_only_when_it_holds_our_entry(self) -> None:
        for tool in ("systemctl", "launchctl", "claude"):  # nothing of the account's own is reached
            self._write_executable(tool, "#!/bin/sh\nexit 1\n")
        ours = {"mcpServers": {"velesdb-memory": {"url": "https://127.0.0.1:18090/mcp"}}}
        targets = {self.windsurf: (self.link(self.windsurf, ours), ours),
                   self.devin / "config.json": (self.link(self.devin / "config.json", {"theme": "dark"}),
                                                {"theme": "dark"})}
        result = subprocess.run(["bash", str(SHELL_INSTALLER), "--uninstall"], cwd=REPO_ROOT, env=self.environment(),
                                text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=20, check=False)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn(f"{self.windsurf} is a symlink — remove its velesdb-memory entry by hand", result.stdout)
        self.assertNotIn(f"{self.devin / 'config.json'} is a symlink", result.stdout)
        for link, (target, document) in targets.items():
            self.assertTrue(link.is_symlink(), link)
            self.assertEqual(json.loads(target.read_text(encoding="utf-8")), document, link)


if __name__ == "__main__":
    unittest.main()
