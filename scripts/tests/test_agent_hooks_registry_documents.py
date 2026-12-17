"""One owner reads and validates a client's registry document, in every mode.

Before (review r4, ts-hooks-ci F2/F3): `read_settings` returned whatever
`json.loads` gave, and every caller walked it as if it had the right shape.
A registry that was not JSON, not an object, or held a list where a mapping
belongs ended `--check`, `--install` and `--uninstall` in a traceback
(`JSONDecodeError`, `AttributeError: 'list' object has no attribute 'get'`);
`{"hooks": []}` was rewritten by `--uninstall`, and `{"hooks": {"E": {}}}`
or a group whose `hooks` is not a list was rewritten by `--install`, the
foreign content dropped. `--client all` installed every client before the
malformed one. The install wizard let the `AttributeError` escape.

Now `agent_hooks_registry.read_settings` refuses a malformed document by
name (the file, and what is wrong with it) in every mode, before anything
is written, `--client all` reads every client's document before it
installs any, and the wizard's status carries the refusal.
"""

from __future__ import annotations

import importlib.util
import json
import os
import shutil
import sys
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.test_sync_agent_hooks import load_installer, run

SCRIPTS = Path(__file__).resolve().parents[1]

REGISTRY = {
    "claude": ".claude/settings.json",
    "codex": ".codex/hooks.json",
    "windsurf": ".codeium/windsurf/hooks.json",
    "devin": ".config/devin/config.json",
}

#: The reviewer's nine documents, each with what the refusal must say.
MALFORMED = (
    ("{not json", "is not valid JSON"),
    ("[]", "is a list, not a JSON object"),
    ('"str"', "is a string, not a JSON object"),
    ('{"hooks": []}', '"hooks" is a list, not an object'),
    ('{"hooks": {"SessionStart": {}}}', '"hooks"."SessionStart" is an object, not a list'),
    ('{"hooks": {"SessionStart": [42]}}', '"hooks"."SessionStart"[0] is a number'),
    ('{"hooks": {"SessionStart": [{"hooks": [42]}]}}', '"hooks"."SessionStart"[0]'),
    ('{"hooks": {"SessionStart": [{"hooks": [{"command": 42}]}]}}', '"hooks"."SessionStart"[0]'),
    ('{"hooks": {"SessionStart": [{"hooks": {}}]}}', '"hooks"."SessionStart"[0]'),
)

MODES = (("--check",), ("--install", "--dry-run"), ("--install",), ("--uninstall",))


def _home() -> Path:
    home = Path(tempfile.mkdtemp())
    return home


class MalformedRegistryIsRefusedByName(unittest.TestCase):
    def test_every_document_every_mode_every_client(self) -> None:
        for client, relative in REGISTRY.items():
            for document, says in MALFORMED:
                for mode in MODES:
                    with self.subTest(client=client, document=document, mode=mode):
                        self._assert_refused(client, relative, document, says, mode)

    def _assert_refused(self, client, relative, document, says, mode) -> None:
        home = _home()
        self.addCleanup(shutil.rmtree, home)
        registry = home / relative
        registry.parent.mkdir(parents=True)
        registry.write_text(document, encoding="utf-8")

        result = run(*mode, "--client", client, home=home)

        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        self.assertIn(str(registry), result.stderr)
        self.assertIn(says, result.stderr)
        self.assertEqual(registry.read_text(encoding="utf-8"), document, "the registry is never rewritten")
        self.assertFalse((registry.parent / "hooks" / "velesdb-memory").exists(), "nothing is installed")


class ClientAllReadsEveryDocumentFirst(unittest.TestCase):
    def test_a_malformed_registry_refuses_the_install_of_every_client(self) -> None:
        home = _home()
        self.addCleanup(shutil.rmtree, home)
        for client, relative in REGISTRY.items():
            (home / relative).parent.mkdir(parents=True, exist_ok=True)
            (home / relative).write_text("{}", encoding="utf-8")
        (home / REGISTRY["windsurf"]).write_text('{"hooks": []}', encoding="utf-8")
        (home / REGISTRY["devin"]).write_text("[]", encoding="utf-8")

        result = run("--install", "--client", "all", home=home)

        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(str(home / REGISTRY["windsurf"]), result.stderr)
        self.assertIn(str(home / REGISTRY["devin"]), result.stderr)
        self.assertNotIn("installed", result.stdout)
        for client, relative in REGISTRY.items():
            self.assertFalse((home / relative).parent.joinpath("hooks").exists(), client)
        self.assertEqual((home / REGISTRY["claude"]).read_text(encoding="utf-8"), "{}")


class WellFormedForeignContentIsKept(unittest.TestCase):
    def test_a_foreign_handler_without_a_command_is_kept(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed")
        cases = {
            "claude": {"hooks": {"Stop": [{"hooks": [{"type": "prompt", "prompt": "x"}]}]}},
            "windsurf": {"hooks": {"post_cascade_response": [{"powershell": "echo x"}]}},
        }
        for client, document in cases.items():
            with self.subTest(client=client):
                home = _home()
                self.addCleanup(shutil.rmtree, home)
                registry = home / REGISTRY[client]
                registry.parent.mkdir(parents=True)
                registry.write_text(json.dumps(document), encoding="utf-8")

                result = run("--install", "--client", client, home=home)

                self.assertEqual(result.returncode, 0, result.stderr)
                event, entries = next(iter(document["hooks"].items()))
                self.assertIn(entries[0], json.loads(registry.read_text(encoding="utf-8"))["hooks"][event])


class ReadSettingsIsTheOneReader(unittest.TestCase):
    def test_read_settings_refuses_and_settings_refusal_names_it(self) -> None:
        installer = load_installer()
        home = _home()
        self.addCleanup(shutil.rmtree, home)
        registry = home / REGISTRY["claude"]
        registry.parent.mkdir(parents=True)
        with unittest.mock.patch.dict(os.environ, {"HOME": str(home)}):
            self.assertEqual(installer.read_settings("claude"), {})
            self.assertIsNone(installer.settings_refusal("claude"))
            registry.write_text('{"hooks": {"Stop": {}}}', encoding="utf-8")
            refusal = installer.settings_refusal("claude")
            self.assertIn(str(registry), refusal)
            with self.assertRaises(SystemExit) as raised:
                installer.read_settings("claude")
        self.assertEqual(str(raised.exception), refusal)


def _wizard():
    path = SCRIPTS / "velesdb_install_wizard.py"
    if str(SCRIPTS) not in sys.path:
        sys.path.insert(0, str(SCRIPTS))
    spec = importlib.util.spec_from_file_location("velesdb_install_wizard_documents", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


class TheWizardCarriesTheRefusal(unittest.TestCase):
    def test_a_malformed_registry_is_a_named_status_not_an_escape(self) -> None:
        if shutil.which("bash") is None or shutil.which("jq") is None:
            self.skipTest("bash or jq is not installed")
        wizard = _wizard()
        for document, says in MALFORMED:
            with self.subTest(document=document):
                home = _home()
                self.addCleanup(shutil.rmtree, home)
                registry = home / REGISTRY["claude"]
                registry.parent.mkdir(parents=True)
                registry.write_text(document, encoding="utf-8")
                plan = {"platform": {"os": "linux"}, "harnesses": [{"name": "claude-code", "installed": True}]}
                with unittest.mock.patch.dict(os.environ, {"HOME": str(home), "USERPROFILE": str(home)}):
                    statuses = wizard.install_hooks(plan)
                self.assertEqual(len(statuses), 1, statuses)
                self.assertTrue(statuses[0].startswith("hooks claude: FAILED"), statuses)
                self.assertIn(str(registry), statuses[0])
                self.assertIn(says, statuses[0])
                self.assertEqual(registry.read_text(encoding="utf-8"), document)


if __name__ == "__main__":
    unittest.main()
