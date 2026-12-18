"""Install wizard tests: the rewrite of a harness's config — only the
velesdb-memory entry changes. Comments, blank lines, line endings, a BOM,
other servers and the user's own fields of the entry are kept, in JSON,
JSONC (Zed, OpenCode) and TOML (Codex, Vibe) alike."""

from __future__ import annotations

import difflib
import json
import tempfile
import unittest
from pathlib import Path

from scripts.tests.wizard_test_support import NEEDS_TOMLLIB, mod

NEW = "https://127.0.0.1:18090/mcp"

#: Zed's settings.json as Zed creates it: JSONC, a commented header, trailing commas.
ZED_DEFAULT = """// Zed settings
//
// For information on how to configure Zed, see the Zed
// documentation: https://zed.dev/docs/configuring-zed
//
// To see all of Zed's default settings without changing your
// custom settings, run `zed: open default settings` from the
// command palette (cmd-shift-p / ctrl-shift-p)
{
  "ui_font_size": 16,
  "buffer_font_size": 15,
  "theme": {
    "mode": "system",
    "light": "One Light",
    "dark": "One Dark",
  },
}
"""


class _Rewrites(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.bin = self.root / "velesdb-memory"
        self.bin.write_bytes(b"")

    def wire(self, kind: str, data: "bytes | str", mode: str = "daemon", name: str = "cfg") -> bytes:
        cfg = self.root / name
        cfg.write_bytes(data.encode("utf-8") if isinstance(data, str) else data)
        harness = {"name": kind, "kind": kind, "config": str(cfg), "installed": True}
        status = mod.wire_harness(harness, mode, str(self.bin), 18090, {"VELESDB_MEMORY_PATH": "/s"}, dry=False)
        self.assertIn(f"{kind}: wired", status)
        return cfg.read_bytes()

    def assertOnlyInserted(self, before: str, after: str, inserted: str) -> None:
        """AFTER is BEFORE with text inserted, nothing removed or changed, and
        INSERTED in what was."""
        ops = difflib.SequenceMatcher(None, before, after, autojunk=False).get_opcodes()
        self.assertEqual({op for op, *_ in ops} - {"equal", "insert"}, set(), ops)
        added = "".join(after[j1:j2] for op, _, _, j1, j2 in ops if op == "insert")
        self.assertIn(inserted, added)

    def assertOnlyReplaced(self, before: str, after: str, head: str, tail: str) -> None:
        """BEFORE is HEAD + our entry + TAIL; AFTER keeps HEAD and TAIL byte for byte."""
        self.assertTrue(before.startswith(head) and before.endswith(tail))
        self.assertTrue(after.startswith(head), after)
        self.assertTrue(after.endswith(tail), after)


class JsoncRewriteTests(_Rewrites):
    def test_zed_s_default_settings_keep_every_comment_and_trailing_comma(self):
        after = self.wire("zed-context-servers", ZED_DEFAULT).decode("utf-8")
        self.assertOnlyInserted(ZED_DEFAULT, after, '"context_servers": {')
        servers = mod.wizard_entries.wizard_json.loads(after)["context_servers"]
        self.assertEqual(servers, {"velesdb-memory": {"url": NEW}})

    def test_a_comment_inside_context_servers_and_another_server_are_kept(self):
        head = ('{\n  // my servers\n  "context_servers": {\n    /* the fetcher */\n'
                '    "fetch": { "command": "uvx", "args": ["mcp-server-fetch"], },\n    "velesdb-memory": ')
        tail = ', // ours\n  },\n}\n'
        before = head + '{ "command": "/old", "args": [], "env": {} }' + tail
        after = self.wire("zed-context-servers", before).decode("utf-8")
        self.assertOnlyReplaced(before, after, head, tail)
        parsed = mod.wizard_entries.wizard_json.loads(after)["context_servers"]
        self.assertEqual(parsed["velesdb-memory"], {"url": NEW})
        self.assertEqual(parsed["fetch"]["args"], ["mcp-server-fetch"])

    def test_zed_gets_its_documented_flat_stdio_entry(self):
        after = self.wire("zed-context-servers", "{}", mode="stdio")
        entry = json.loads(after)["context_servers"]["velesdb-memory"]
        self.assertEqual(entry, {"command": str(self.bin), "args": [], "env": {"VELESDB_MEMORY_PATH": "/s"}})

    def test_opencode_jsonc_is_rewritten_in_place(self):
        head = '{\n  "$schema": "https://opencode.ai/config.json",\n  // MCP\n  "mcp": {\n    "velesdb-memory": '
        tail = ',\n  },\n}\n'
        before = head + '{ "type": "local", "command": ["/old"], "enabled": false }' + tail
        after = self.wire("opencode-mcp", before).decode("utf-8")
        self.assertOnlyReplaced(before, after, head, tail)
        self.assertEqual(mod.wizard_entries.wizard_json.loads(after)["mcp"]["velesdb-memory"],
                         {"enabled": False, "type": "remote", "url": NEW, "oauth": False})

    def test_cursor_still_wired_in_its_own_indentation(self):
        before = '{\n    "mcpServers": {\n        "fetch": {\n            "command": "uvx"\n        }\n    }\n}\n'
        after = self.wire("mcp-json", before).decode("utf-8")
        self.assertOnlyInserted(before, after, '\n        "velesdb-memory": {\n            "url": ')
        self.assertEqual(json.loads(after)["mcpServers"]["velesdb-memory"], {"url": NEW, "type": "http"})

    def test_a_server_written_twice_is_skipped_untouched(self):
        before = '{"mcpServers": {"velesdb-memory": {"command": "a"}, "velesdb-memory": {"command": "b"}}}'
        cfg = self.root / "twice.json"
        cfg.write_text(before, encoding="utf-8")
        harness = {"name": "cursor", "kind": "mcp-json", "config": str(cfg), "installed": True}
        status = mod.wire_harness(harness, "daemon", None, 18090, {}, dry=False)
        self.assertIn("cursor: skipped — ", status)
        self.assertIn("written 2 times", status)
        self.assertEqual(cfg.read_text(encoding="utf-8"), before)



class OpenCodeFormsTests(_Rewrites):
    """OpenCode reads its servers from `mcp.<name>` (V1, read by every
    version) and from the native V2 `mcp.servers.<name>`, which wins when both
    name the same server. Our entry is read and rewritten where it lives; a
    new one is V1; the remote one turns OpenCode's default OAuth off."""

    V2_OURS = {"type": "local", "command": ["/old", "-q"], "environment": {"K": "1"}, "disabled": False,
               "timeout": {"catalog": 9000, "execution": 9000}}

    def read(self, data: dict) -> "tuple[str | None, str | None]":
        cfg = self.root / "read.json"
        cfg.write_text(json.dumps(data), encoding="utf-8")
        entry = mod.wizard_mcp_config.read_entry("opencode-mcp", cfg)
        return entry.mode, entry.url

    def test_the_v2_entry_is_read_and_wins_over_a_v1_one(self):
        v2 = {"servers": {"velesdb-memory": {"type": "remote", "url": NEW, "oauth": False}}}
        self.assertEqual(self.read({"mcp": v2}), ("http", NEW))
        self.assertEqual(self.read({"mcp": {"velesdb-memory": {"type": "local", "command": ["/x"]}, **v2}}),
                         ("http", NEW))
        self.assertEqual(self.read({"mcp": {"servers": {"type": "local", "command": ["/x"]}}}), (None, None))

    def test_a_v2_entry_is_rewired_in_place_and_a_stale_v1_copy_removed(self):
        head = '{\n  // MCP\n  "mcp": {\n'
        before = (head + '    "fetch": { "type": "local", "command": ["uvx"] },\n'
                  '    "velesdb-memory": { "type": "local", "command": ["/stale"] },\n'
                  '    "servers": {\n      "velesdb-memory": ' + json.dumps(self.V2_OURS) + ',\n    },\n  },\n}\n')
        after = mod.wizard_entries.wizard_json.loads(self.wire("opencode-mcp", before, mode="stdio").decode())
        self.assertEqual(set(after["mcp"]), {"fetch", "servers"})
        self.assertEqual(after["mcp"]["servers"]["velesdb-memory"],
                         {"type": "local", "command": [str(self.bin), "-q"], "environment": {"K": "1", "VELESDB_MEMORY_PATH": "/s"},
                          "disabled": False, "timeout": {"catalog": 9000, "execution": 9000}})
        self.assertTrue(self.root.joinpath("cfg").read_text(encoding="utf-8").startswith(head))

    def test_a_new_entry_is_v1_even_beside_v2_servers(self):
        before = json.dumps({"mcp": {"servers": {"fetch": {"type": "local", "command": ["uvx"]}}}})
        after = json.loads(self.wire("opencode-mcp", before))
        self.assertEqual(after["mcp"]["velesdb-memory"], {"type": "remote", "url": NEW, "oauth": False})
        self.assertEqual(after["mcp"]["servers"], {"fetch": {"type": "local", "command": ["uvx"]}})

    def test_a_new_stdio_entry_names_only_what_every_version_reads(self):
        entry = json.loads(self.wire("opencode-mcp", "{}", mode="stdio"))["mcp"]["velesdb-memory"]
        self.assertEqual(entry, {"type": "local", "command": [str(self.bin)],
                                 "environment": {"VELESDB_MEMORY_PATH": "/s"}})

    def test_a_remote_entry_with_oauth_on_is_not_wired_and_is_rewired(self):
        self.assertEqual(self.read({"mcp": {"velesdb-memory": {"type": "remote", "url": NEW}}}),
                         ("http+oauth", NEW))
        harness = {"name": "opencode", "velesdb_memory_entry": "http+oauth", "velesdb_memory_url": NEW}
        self.assertFalse(mod.is_wired_to(harness, NEW))


class ByteRewriteTests(_Rewrites):
    def test_crlf_and_a_bom_are_kept_in_json(self):
        head = '\ufeff{\r\n  "mcpServers": {\r\n    "velesdb-memory": '
        tail = '\r\n  }\r\n}\r\n'
        before = (head + '{"command": "/old"}' + tail).encode("utf-8")
        after = self.wire("mcp-json", before).decode("utf-8")
        self.assertOnlyReplaced(before.decode("utf-8"), after, head, tail)
        self.assertNotIn("\n", after.replace("\r\n", ""))

    @NEEDS_TOMLLIB
    def test_crlf_a_bom_comments_and_blank_lines_are_kept_in_toml(self):
        head = '\ufeff# my codex\r\nmodel = "m"\r\n\r\n[mcp_servers.velesdb-memory]\r\n'
        tail = '\r\n# the fetcher\r\n[mcp_servers.fetch]\r\ncommand = "uvx"\r\n'
        before = (head + 'command = "/old"\r\nargs = []\r\n' + tail).encode("utf-8")
        after = self.wire("codex-toml", before).decode("utf-8")
        self.assertOnlyReplaced(before.decode("utf-8"), after, head, tail)
        self.assertNotIn("\n", after.replace("\r\n", ""))


@NEEDS_TOMLLIB
class CodexTomlRewriteTests(_Rewrites):
    def parsed(self, data: bytes) -> dict:
        import tomllib
        return tomllib.loads(data.decode("utf-8"))

    def test_the_env_sub_table_codex_mcp_add_writes_is_our_entry(self):
        before = ('[mcp_servers.velesdb-memory]\ncommand = "/old"\nargs = ["--quiet"]\n\n'
                  '[mcp_servers.velesdb-memory.env]\nVELESDB_MEMORY_PATH = "/old-store"\nKEEP = "1"\n\n'
                  '[mcp_servers.velesdb-memory.tools.search]\napproval_mode = "approve"\n\n[other]\nk = 1\n')
        after = self.parsed(self.wire("codex-toml", before, mode="stdio"))
        self.assertEqual(after["mcp_servers"]["velesdb-memory"],
                         {"command": str(self.bin), "args": ["--quiet"],
                          "env": {"VELESDB_MEMORY_PATH": "/s", "KEEP": "1"},
                          "tools": {"search": {"approval_mode": "approve"}}})
        self.assertEqual(after["other"], {"k": 1})

    def test_any_header_spelling_is_ours(self):
        for header in ('[ mcp_servers.velesdb-memory ]', '  [mcp_servers."velesdb-memory"] # ours',
                       "[mcp_servers.'velesdb-memory']\t"):
            with self.subTest(header=header):
                before = f'model = "m"\n{header}\ncommand = "/old"\n\n[other]\nk = 1\n'
                self.assertEqual(mod.wizard_mcp_config.read_entry("codex-toml", self._write(before)).mode, "stdio")
                after = self.wire("codex-toml", before).decode("utf-8")
                self.assertOnlyReplaced(before, after, f'model = "m"\n{header}\n', '\n[other]\nk = 1\n')
                self.assertEqual(self.parsed(after.encode())["mcp_servers"]["velesdb-memory"], {"url": NEW})

    def _write(self, text: str) -> Path:
        path = self.root / "read.toml"
        path.write_text(text, encoding="utf-8")
        return path

    def test_a_header_inside_a_multi_line_string_is_text(self):
        before = ('[notes]\ntext = """\n[mcp_servers.velesdb-memory]\nurl = "not a server"\n"""\n\n'
                  '[mcp_servers.velesdb-memory]\ncommand = "/old"\n')
        after = self.wire("codex-toml", before).decode("utf-8")
        self.assertTrue(after.startswith(before.split("[mcp_servers.velesdb-memory]\ncommand")[0]))
        parsed = self.parsed(after.encode())
        self.assertEqual(parsed["mcp_servers"]["velesdb-memory"], {"url": NEW})
        self.assertIn("not a server", parsed["notes"]["text"])

    def test_an_inline_server_is_skipped_untouched(self):
        before = 'mcp_servers = { velesdb-memory = { command = "x" } }\n'
        cfg = self._write(before)
        harness = {"name": "codex", "kind": "codex-toml", "config": str(cfg), "installed": True}
        status = mod.wire_harness(harness, "daemon", None, 18090, {}, dry=False)
        self.assertIn("codex: skipped — velesdb-memory is not written as a [mcp_servers.velesdb-memory] table", status)
        self.assertEqual(cfg.read_text(encoding="utf-8"), before)


@NEEDS_TOMLLIB
class VibeTomlRewriteTests(_Rewrites):
    def test_a_quoted_array_of_tables_header_is_ours(self):
        before = ('[["mcp_servers"]] # ours\nname = "velesdb-memory"\ntransport = "stdio"\ncommand = "/old"\n\n'
                  '# theirs\n[[mcp_servers]]\nname = "fetch"\ncommand = "uvx"\n')
        after = self.wire("vibe-toml", before).decode("utf-8")
        self.assertOnlyReplaced(before, after, '[["mcp_servers"]] # ours\n',
                                '\n# theirs\n[[mcp_servers]]\nname = "fetch"\ncommand = "uvx"\n')
        import tomllib
        servers = tomllib.loads(after)["mcp_servers"]
        self.assertEqual(servers[0], {"name": "velesdb-memory", "transport": "streamable-http", "url": NEW})


class UserFieldsTests(_Rewrites):
    """A rewire sets the transport's fields and keeps every field the user set."""

    def test_json_keeps_the_user_s_fields_and_drops_the_left_transport_s(self):
        before = json.dumps({"mcpServers": {"velesdb-memory": {
            "command": "/old", "args": ["-q"], "env": {"K": "1"}, "disabled": True, "autoApprove": ["recall"]}}})
        entry = json.loads(self.wire("mcp-json", before))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry, {"disabled": True, "autoApprove": ["recall"], "url": NEW, "type": "http"})

    @NEEDS_TOMLLIB
    def test_codex_keeps_timeouts_and_enabled_and_the_stdio_fields_while_stdio(self):
        import tomllib
        before = ('[mcp_servers.velesdb-memory]\ncommand = "/old"\ncwd = "/w"\nenv_vars = ["HOME"]\n'
                  'startup_timeout_sec = 30\nenabled = false\n')
        stdio = tomllib.loads(self.wire("codex-toml", before, mode="stdio").decode())["mcp_servers"]["velesdb-memory"]
        self.assertEqual({k: stdio[k] for k in ("cwd", "env_vars", "startup_timeout_sec", "enabled")},
                         {"cwd": "/w", "env_vars": ["HOME"], "startup_timeout_sec": 30, "enabled": False})
        http = tomllib.loads(self.wire("codex-toml", before).decode())["mcp_servers"]["velesdb-memory"]
        self.assertEqual(http, {"startup_timeout_sec": 30, "enabled": False, "url": NEW})

    def test_one_rule_for_every_layout(self):
        self.assertEqual(set(mod.wizard_entries.TRANSPORT_FIELDS),
                         {"mcp-json", "devin-envelope", "zed-context-servers", "opencode-mcp", "codex-toml", "vibe-toml"})


if __name__ == "__main__":
    unittest.main()
