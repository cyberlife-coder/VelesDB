"""Executable contracts for the shared-memory daemon installers.

The Codex checks run the real shell and PowerShell installers in ``WireOnly``
mode with a fake ``codex`` executable first on PATH.  They therefore prove
the command line and failure behaviour without reading or changing the
developer's actual Codex configuration.
"""

from __future__ import annotations

import contextlib
import functools
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path
from typing import Callable
from unittest import mock

from scripts.tests.fresh_executable import write_warm_executable
from scripts.tests import GUARD




REPO_ROOT = Path(__file__).resolve().parents[2]
SHELL_INSTALLER = REPO_ROOT / "scripts" / "install-memory-daemon.sh"
POWERSHELL_INSTALLER = REPO_ROOT / "scripts" / "install-memory-daemon.ps1"

# A pwsh launch is called hung once it outlasts this many start-ups of pwsh
# on the same machine. A steady installer launch costs 2 to 4 of them and a
# busy one up to 12, but on a loaded machine one launch ran past 50 while
# the start-ups timed seconds before it read 0.25 s: a burst can land
# between the measurement and the launch. 200 leaves four times that.
PWSH_BUDGET_IN_STARTUPS = 200
# Deadline of each calibration start-up below, which no budget covers yet.
# The cold one is the slow one: run 34503494842 spent over 40 s across the
# launch it killed and the next one.
PWSH_COLD_START_DEADLINE = 120
# The least and the most one launch may take, whatever the start-ups read:
# the floor is the 30 s every launch had before the budget existed, and the
# ceiling bounds a job with no timeout-minutes when one sample is a burst.
PWSH_BUDGET_FLOOR = 30.0
PWSH_BUDGET_CEILING = 180.0


def pwsh_argv(pwsh: str, command: str) -> list[str]:
    """The one pwsh command line of this suite: calibration and tests share it."""
    return [pwsh, "-NoProfile", "-NonInteractive", "-Command", command]


def _time_pwsh_start(pwsh: str) -> float:
    """Seconds pwsh takes to start and exit, in a fresh HOME like each test's.

    HOME holds PowerShell's start-up JIT profile, so a reused one would time
    a faster start than any test launch gets.
    """
    with tempfile.TemporaryDirectory(prefix="pwsh-start-") as home:
        began = time.monotonic()
        subprocess.run(
            pwsh_argv(pwsh, "exit 0"),
            env={**os.environ, "HOME": home},
            capture_output=True,
            timeout=PWSH_COLD_START_DEADLINE,
            check=True,
        )
        return time.monotonic() - began


def _stderr(failure: subprocess.TimeoutExpired | subprocess.CalledProcessError) -> str:
    """What a pwsh start-up wrote to stderr before it failed, as text."""
    return (failure.stderr or b"").decode(errors="replace")


@functools.cache
def pwsh_launch_budget(pwsh: str) -> float | str:
    """Seconds one pwsh launch may take here, or why pwsh could not be timed.

    The first pwsh launch on a fresh machine pays a one-time start-up cost
    that has nothing to do with the installer. On GitHub's ubuntu-24.04
    runners the first pwsh test of this suite took 2.9 to 19.9 s in six green
    runs and every later one 0.8 to 1.8 s -- the same installer, in an
    equally fresh HOME. In run 34503494842 the first ran past its 30 s
    timeout and the next still took 12.3 s. So the cold start is paid here,
    once, outside every test's budget, and the budget is derived from the
    warm start-ups that follow it: a loaded machine starts pwsh slowly and
    gets a proportionally longer budget. The slowest of three is used, so one
    lucky sample cannot shrink it, and the budget is kept between
    PWSH_BUDGET_FLOOR and PWSH_BUDGET_CEILING and printed once. A start-up that
    fails is cached as well, as the message every pwsh test then fails with,
    so a broken pwsh is diagnosed once, its stderr included.
    """
    try:
        _time_pwsh_start(pwsh)  # the cold start, kept out of every budget
        warm = max(_time_pwsh_start(pwsh) for _ in range(3))
    except subprocess.TimeoutExpired as hung:
        return f"pwsh did not start within {hung.timeout:g} s:\n{_stderr(hung)}"
    except subprocess.CalledProcessError as failed:
        return f"pwsh exited {failed.returncode} on start-up:\n{_stderr(failed)}"
    except OSError as unrunnable:
        return f"pwsh could not be run: {unrunnable}"
    budget = min(
        max(PWSH_BUDGET_IN_STARTUPS * warm, PWSH_BUDGET_FLOOR), PWSH_BUDGET_CEILING
    )
    print(
        f"pwsh launch budget: {budget:.1f} s ({PWSH_BUDGET_IN_STARTUPS}x a "
        f"{warm:.2f} s warm start-up, kept within {PWSH_BUDGET_FLOOR:.0f}-"
        f"{PWSH_BUDGET_CEILING:.0f} s)",
        file=sys.stderr,
    )
    return budget


class InstallerHarness(unittest.TestCase):
    def setUp(self) -> None:
        self.temp_dir = tempfile.TemporaryDirectory(prefix="memory-daemon-installer-")
        self.addCleanup(self.temp_dir.cleanup)
        self.root = Path(self.temp_dir.name)
        # pwsh writes its own caches (~/.cache/powershell, ~/.local/share/powershell,
        # %LOCALAPPDATA%); they live outside the root so "no file written" stays strict.
        shell_owned = tempfile.TemporaryDirectory(prefix="memory-daemon-shell-owned-")
        self.addCleanup(shell_owned.cleanup)
        self.shell_owned = Path(shell_owned.name)
        self.fake_bin = self.root / "bin"
        self.fake_bin.mkdir()
        self.home = self.root / "home"
        self.home.mkdir()
        self.log = self.root / "codex.log"

        self._write_executable(
            "codex",
            """
            #!/bin/sh
            printf '%s\n' "$*" >> "$FAKE_CODEX_LOG"
            if [ "$1" = "--version" ]; then
              printf '%s\n' "$FAKE_CODEX_VERSION"
              exit "${FAKE_CODEX_VERSION_EXIT:-0}"
            fi
            if [ "$1" = "mcp" ] && [ "$2" = "add" ]; then
              exit "${FAKE_CODEX_ADD_EXIT:-0}"
            fi
            if [ "$1" = "mcp" ] && [ "$2" = "remove" ]; then
              exit "${FAKE_CODEX_REMOVE_EXIT:-0}"
            fi
            exit 97
            """,
        )

    def _write_executable(self, name: str, body: str) -> Path:
        """A fake on the test's PATH, already launched once: the installer runs it under a
        20 s deadline, which a new file's first launch on macOS can exceed (#2284)."""
        return write_warm_executable(self.fake_bin / name, textwrap.dedent(body).lstrip())

    def _write_fake_node(self, name: str, version: str = "v20.18.1") -> Path:
        return self._write_executable(
            name,
            f"""
            #!/bin/sh
            if [ "$1" = "--version" ]; then
              printf '%s\\n' '{version}'
              exit 0
            fi
            exit 1
            """,
        )

    def environment(
        self,
        *,
        version: str = "codex-cli 0.113.0",
        add_exit: int = 0,
    ) -> dict[str, str]:
        env = os.environ.copy()
        env.update(
            {
                "HOME": str(self.home),
                "USERPROFILE": str(self.home),
                "APPDATA": str(self.root / "appdata"),
                "LOCALAPPDATA": str(self.shell_owned / "localappdata"),
                "XDG_CACHE_HOME": str(self.shell_owned / "cache"),
                "XDG_DATA_HOME": str(self.shell_owned / "data"),
                "PATH": f"{self.fake_bin}{os.pathsep}{env['PATH']}",
                "FAKE_CODEX_LOG": str(self.log),
                "FAKE_CODEX_VERSION": version,
                "FAKE_CODEX_ADD_EXIT": str(add_exit),
                "FAKE_CODEX_REMOVE_EXIT": "0",
            }
        )
        env.pop("NODE_TLS_REJECT_UNAUTHORIZED", None)
        return env

    @staticmethod
    def skipped_clients() -> list[str]:
        return ["claude-code", "claude-desktop", "windsurf", "devin"]

    def run_shell(self, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
        command = [
            "bash",
            str(SHELL_INSTALLER),
            "--wire-only",
            "--skip-ca-trust",
            *(f"--skip-client={name}" for name in self.skipped_clients()),
        ]
        return subprocess.run(
            command,
            cwd=REPO_ROOT,
            env=env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=20,
            check=False,
        )

    def run_powershell(self, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
        quoted_path = str(POWERSHELL_INSTALLER).replace("'", "''")
        skipped = ",".join(f"'{name}'" for name in self.skipped_clients())
        command = (
            "$PSNativeCommandUseErrorActionPreference = $true; "
            f"& '{quoted_path}' -WireOnly -SkipCaTrust "
            f"-SkipClient @({skipped})"
        )
        return self.run_pwsh(command, env)

    def run_pwsh(
        self, command: str, env: dict[str, str]
    ) -> subprocess.CompletedProcess[str]:
        pwsh = shutil.which("pwsh")
        if pwsh is None:
            self.skipTest("pwsh is not installed")
        budget = pwsh_launch_budget(pwsh)
        if isinstance(budget, str):
            self.fail(budget)
        try:
            return subprocess.run(
                pwsh_argv(pwsh, command),
                cwd=REPO_ROOT,
                env=env,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                timeout=budget,
                check=False,
            )
        except subprocess.TimeoutExpired as hung:
            output = (hung.output or b"").decode(errors="replace")
            self.fail(f"pwsh ran past its {hung.timeout:.1f} s budget:\n{output}")

    def invocation_log(self) -> list[str]:
        if not self.log.exists():
            return []
        return self.log.read_text(encoding="utf-8").splitlines()


class PwshLaunchBudgetTests(InstallerHarness):
    def test_a_launch_past_its_budget_fails_instead_of_hanging(self) -> None:
        with mock.patch(f"{__name__}.pwsh_launch_budget", return_value=2.0):
            with self.assertRaisesRegex(AssertionError, r"past its 2\.0 s budget"):
                self.run_pwsh("Start-Sleep -Seconds 60", self.environment())

    def test_a_launch_past_its_budget_shows_its_output_so_far(self) -> None:
        """What the launch printed before its budget ran out is in the failure.

        The launch is mocked: a real pwsh's first start-up can outlast any
        budget short enough to test, and would print nothing before it.
        """
        hung = subprocess.TimeoutExpired("pwsh", 2.0, output=b"out-2272\n")
        with mock.patch(f"{__name__}.pwsh_launch_budget", return_value=2.0):
            with mock.patch(f"{__name__}.subprocess.run", side_effect=hung):
                with self.assertRaisesRegex(
                    AssertionError, r"past its 2\.0 s budget:\nout-2272"
                ):
                    self.run_pwsh("Start-Sleep -Seconds 60", self.environment())

    def test_a_pwsh_that_could_not_be_timed_fails_the_launch(self) -> None:
        reason = f"pwsh did not start within {PWSH_COLD_START_DEADLINE} s"
        with mock.patch(f"{__name__}.pwsh_launch_budget", return_value=reason):
            with self.assertRaisesRegex(AssertionError, "did not start within"):
                self.run_pwsh("exit 0", self.environment())

    def test_the_cold_start_is_kept_out_of_the_budget(self) -> None:
        """The cold sample never enters the budget, and the slowest warm one sets
        it, wherever it falls among the three."""
        for warm in ([0.3, 0.2, 0.25], [0.2, 0.3, 0.25], [0.2, 0.25, 0.3]):
            printed = io.StringIO()
            with mock.patch(
                f"{__name__}._time_pwsh_start", side_effect=[45.0, *warm]
            ) as start:
                with contextlib.redirect_stderr(printed):
                    budget = pwsh_launch_budget.__wrapped__("pwsh")
            self.assertEqual(start.call_count, 4, warm)
            self.assertEqual(budget, PWSH_BUDGET_IN_STARTUPS * 0.3, warm)
            self.assertIn(f"pwsh launch budget: {budget:.1f} s", printed.getvalue())

    def test_the_budget_stays_within_its_floor_and_ceiling(self) -> None:
        for warm, expected in [(0.01, PWSH_BUDGET_FLOOR), (2.0, PWSH_BUDGET_CEILING)]:
            with mock.patch(
                f"{__name__}._time_pwsh_start", side_effect=[1.0, warm, warm, warm]
            ):
                with contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(pwsh_launch_budget.__wrapped__("pwsh"), expected)

    def test_a_start_up_that_fails_is_reported_with_its_cause(self) -> None:
        for failure, message in [
            (
                subprocess.TimeoutExpired("pwsh", 7, stderr=b"no libicu"),
                "did not start within 7 s:\nno libicu",
            ),
            (
                subprocess.CalledProcessError(1, "pwsh", stderr=b"no libicu"),
                "exited 1 on start-up:\nno libicu",
            ),
            (FileNotFoundError(2, "No such file"), "could not be run"),
        ]:
            with mock.patch(f"{__name__}._time_pwsh_start", side_effect=failure):
                self.assertIn(message, pwsh_launch_budget.__wrapped__("pwsh"))

    def test_a_failed_start_up_is_timed_only_once(self) -> None:
        unrunnable = "/nonexistent/pwsh-that-fails-once"
        with mock.patch(
            f"{__name__}._time_pwsh_start", side_effect=OSError("gone")
        ) as start:
            first = pwsh_launch_budget(unrunnable)
            again = pwsh_launch_budget(unrunnable)
        self.assertEqual(start.call_count, 1)
        self.assertEqual(again, first)

    def test_each_start_up_is_timed_in_a_fresh_home_under_its_deadline(self) -> None:
        homes = []
        clock = [100.0]

        def record(argv, **kwargs):
            clock[0] += 1.5  # the start-up takes 1.5 s on the fake clock
            home = kwargs["env"]["HOME"]
            homes.append(home)
            self.assertTrue(Path(home).is_dir())
            self.assertEqual(argv, pwsh_argv("pwsh", "exit 0"))
            self.assertEqual(kwargs["timeout"], PWSH_COLD_START_DEADLINE)
            self.assertIs(kwargs["check"], True)
            self.assertIs(kwargs["capture_output"], True)
            return subprocess.CompletedProcess(argv, 0)

        with mock.patch(f"{__name__}.subprocess.run", side_effect=record):
            with mock.patch.object(time, "monotonic", side_effect=lambda: clock[0]):
                took = [_time_pwsh_start("pwsh"), _time_pwsh_start("pwsh")]
        self.assertEqual(took, [1.5, 1.5])
        self.assertEqual(len(set(homes)), 2)
        self.assertNotIn(os.environ.get("HOME"), homes)


class CodexWiringContract:
    """The Codex wiring both installers must honour, run once per installer.

    Not a `TestCase` itself, so unittest collects only the two subclasses
    below; each supplies `run_installer`.
    """

    def run_installer(self, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
        raise NotImplementedError

    def test_supported_codex_uses_native_http_without_remove(self) -> None:
        result = self.run_installer(self.environment(version="codex-cli 0.146.0-alpha.9.2"))

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(
            self.invocation_log(),
            [
                "--version",
                "mcp add velesdb-memory --url https://127.0.0.1:18090/mcp",
            ],
        )
        self.assertIn("native Streamable HTTP", result.stdout)
        self.assertIn("codex: wired (native HTTP)", result.stdout)

    def test_old_codex_is_skipped_without_mutation(self) -> None:
        result = self.run_installer(
            self.environment(version="warning: helper 9.9.9\ncodex-cli 0.112.9")
        )

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.invocation_log(), ["--version"])
        self.assertIn("minimum 0.113", result.stdout)
        self.assertIn("codex: not wired (requires >= 0.113)", result.stdout)

    def test_unrecognized_codex_version_is_skipped_without_mutation(self) -> None:
        result = self.run_installer(self.environment(version="development build"))

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.invocation_log(), ["--version"])
        self.assertIn("Unrecognized Codex version", result.stdout)
        self.assertIn("codex: not wired (unrecognized version)", result.stdout)

    def test_failed_add_never_removes_the_existing_entry(self) -> None:
        result = self.run_installer(self.environment(add_exit=42))

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(
            self.invocation_log(),
            [
                "--version",
                "mcp add velesdb-memory --url https://127.0.0.1:18090/mcp",
            ],
        )
        self.assertIn("no existing velesdb-memory entry was removed", result.stdout)
        self.assertIn("codex: not wired (add failed)", result.stdout)


class ShellCodexWiringTests(CodexWiringContract, InstallerHarness):
    def run_installer(self, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
        return self.run_shell(env)


class PowerShellCodexWiringTests(CodexWiringContract, InstallerHarness):
    def run_installer(self, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
        return self.run_powershell(env)


class PowerShellClaudeWiringTests(InstallerHarness):
    def test_failed_remove_does_not_prevent_the_idempotent_add(self) -> None:
        claude_log = self.root / "claude.log"
        self._write_executable(
            "claude",
            """
            #!/bin/sh
            printf '%s\n' "$*" >> "$FAKE_CLAUDE_LOG"
            if [ "$1" = "mcp" ] && [ "$2" = "remove" ]; then
              exit 42
            fi
            if [ "$1" = "mcp" ] && [ "$2" = "add" ]; then
              exit 0
            fi
            exit 97
            """,
        )
        env = self.environment()
        env["FAKE_CLAUDE_LOG"] = str(claude_log)
        quoted_path = str(POWERSHELL_INSTALLER).replace("'", "''")
        command = (
            "$PSNativeCommandUseErrorActionPreference = $true; "
            f"& '{quoted_path}' -WireOnly -SkipCaTrust "
            "-SkipClient @('codex','claude-desktop','windsurf','devin')"
        )

        result = self.run_pwsh(command, env)

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(
            claude_log.read_text(encoding="utf-8").splitlines(),
            [
                "mcp remove velesdb-memory -s user",
                "mcp add --transport http --scope user velesdb-memory "
                "https://127.0.0.1:18090/mcp",
            ],
        )
        self.assertIn("claude-code: wired (user scope)", result.stdout)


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


class DesktopBridgeContractTests(InstallerHarness):
    @staticmethod
    def skipped_clients() -> list[str]:
        """Every client but Claude Desktop, the one these tests wire."""
        return ["claude-code", "codex", "windsurf", "devin"]

    def shell_desktop_config(self) -> Path:
        """An empty Claude Desktop config where the shell installer looks (macOS)."""
        return self._empty_desktop_config(self.home / "Library" / "Application Support" / "Claude")

    def powershell_desktop_config(self) -> Path:
        """An empty Claude Desktop config where the PowerShell installer looks."""
        return self._empty_desktop_config(self.root / "appdata" / "Claude")

    @staticmethod
    def _empty_desktop_config(desktop_dir: Path) -> Path:
        desktop_dir.mkdir(parents=True)
        config = desktop_dir / "claude_desktop_config.json"
        config.write_text("{}\n", encoding="utf-8")
        return config

    def assert_pinned_bridge(self, config: Path, fake_npx: Path) -> dict:
        """The wired entry runs the pinned mcp-remote through `fake_npx`; returns it."""
        entry = json.loads(config.read_text(encoding="utf-8"))["mcpServers"][
            "velesdb-memory"
        ]
        self.assertEqual(entry["command"], str(fake_npx))
        self.assertEqual(
            entry["args"],
            [
                "-y",
                "mcp-remote@0.1.38",
                "https://127.0.0.1:18090/mcp",
                "--transport",
                "http-only",
            ],
        )
        self.assertNotIn("NODE_TLS_REJECT_UNAUTHORIZED", entry["env"])
        return entry

    def test_shell_installer_pins_bridge_and_ignores_global_mcp_remote(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed")

        fake_npx = self._write_executable("npx", "#!/bin/sh\nexit 99\n")
        self._write_fake_node("node")
        self._write_executable("mcp-remote", "#!/bin/sh\nexit 98\n")
        config = self.shell_desktop_config()

        result = self.run_shell(self.environment())

        self.assertEqual(result.returncode, 0, result.stdout)
        entry = self.assert_pinned_bridge(config, fake_npx)
        self.assertEqual(
            entry["env"]["NODE_EXTRA_CA_CERTS"],
            str(self.home / ".velesdb-memory-tls" / "ca-cert.pem"),
        )

    def test_powershell_installer_writes_the_same_pinned_bridge(self) -> None:
        fake_npx = self._write_executable("npx.cmd", "#!/bin/sh\nexit 99\n")
        self._write_fake_node("node.exe")
        self._write_executable("mcp-remote.cmd", "#!/bin/sh\nexit 98\n")
        config = self.powershell_desktop_config()

        result = self.run_powershell(self.environment())

        self.assertEqual(result.returncode, 0, result.stdout)
        entry = self.assert_pinned_bridge(config, fake_npx)
        ca_cert = entry["env"]["NODE_EXTRA_CA_CERTS"].replace("\\", "/")
        self.assertEqual(
            ca_cert,
            f"{self.home}/.velesdb-memory-tls/ca-cert.pem",
        )

    def test_shell_installer_refuses_disabled_tls_verification(self) -> None:
        self._write_executable("npx", "#!/bin/sh\nexit 99\n")
        self._write_fake_node("node")
        config = self.shell_desktop_config()

        env = self.environment()
        env["NODE_TLS_REJECT_UNAUTHORIZED"] = "0"
        result = self.run_shell(env)

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(json.loads(config.read_text(encoding="utf-8")), {})
        self.assertIn("Refusing to wire Claude Desktop", result.stdout)

    def test_powershell_installer_refuses_disabled_tls_verification(self) -> None:
        self._write_executable("npx.cmd", "#!/bin/sh\nexit 99\n")
        self._write_fake_node("node.exe")
        config = self.powershell_desktop_config()

        env = self.environment()
        env["NODE_TLS_REJECT_UNAUTHORIZED"] = "0"
        result = self.run_powershell(env)

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(json.loads(config.read_text(encoding="utf-8")), {})
        self.assertIn("Refusing to wire Claude Desktop", result.stdout)

    def test_shell_installer_refuses_unsupported_node(self) -> None:
        self._write_executable("npx", "#!/bin/sh\nexit 99\n")
        self._write_fake_node("node", "v20.18.0")
        config = self.shell_desktop_config()

        result = self.run_shell(self.environment())

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(json.loads(config.read_text(encoding="utf-8")), {})
        self.assertIn("minimum 20.18.1", result.stdout)

    def test_powershell_installer_refuses_unsupported_node(self) -> None:
        self._write_executable("npx.cmd", "#!/bin/sh\nexit 99\n")
        self._write_fake_node("node.exe", "v18.20.8")
        config = self.powershell_desktop_config()

        result = self.run_powershell(self.environment())

        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(json.loads(config.read_text(encoding="utf-8")), {})
        self.assertIn("minimum 20.18.1", result.stdout)

    def test_both_installers_reject_disabled_tls_verification(self) -> None:
        shell = SHELL_INSTALLER.read_text(encoding="utf-8")
        powershell = POWERSHELL_INSTALLER.read_text(encoding="utf-8")

        self.assertIn('NODE_TLS_REJECT_UNAUTHORIZED:-}', shell)
        self.assertIn("$env:NODE_TLS_REJECT_UNAUTHORIZED -eq '0'", powershell)
        self.assertNotIn("command -v mcp-remote", shell)
        self.assertNotIn("Get-Command 'mcp-remote.cmd'", powershell)
        for source in (shell, powershell):
            self.assertIn("mcp-remote@0.1.38", source)
            self.assertIn("http-only", source)


if __name__ == "__main__":
    unittest.main()


class FromReleaseOutsideCheckoutTests(unittest.TestCase):
    """`--from-release` is how the packaged install wizard runs the shell
    installer: from a directory that is no git checkout, with no cargo. The
    preflight must let it reach the release download instead of demanding a
    checkout only a source build needs."""

    def test_shell_from_release_needs_no_checkout(self) -> None:
        if shutil.which("bash") is None or shutil.which("jq") is None:
            self.skipTest("bash or jq is not installed")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bin_dir, cwd, home = root / "bin", root / "not-a-checkout", root / "home"
            for d in (bin_dir, cwd, home):
                d.mkdir()
            write_warm_executable(bin_dir / "curl", "#!/bin/sh\nexit 22\n")  # offline
            result = subprocess.run(
                ["bash", str(SHELL_INSTALLER), "--from-release", "--yes", "--embedder=hash"],
                cwd=cwd,
                env={**os.environ, "HOME": str(home),
                     "PATH": os.pathsep.join((str(bin_dir), str(GUARD.bin_dir), "/usr/bin", "/bin"))},
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=60,
            )
        output = result.stdout + result.stderr
        self.assertNotIn("not inside a git checkout", output)
        self.assertIn("could not list releases", output)  # it got as far as the download
