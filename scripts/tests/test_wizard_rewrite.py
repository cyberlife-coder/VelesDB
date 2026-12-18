"""Install wizard tests: the rewrite of a harness's config — only the
velesdb-memory entry changes. Comments, blank lines, line endings, a BOM,
other servers and the user's own fields of the entry are kept, in JSON,
JSONC (Zed, OpenCode) and TOML (Codex, Vibe) alike."""

from __future__ import annotations

import difflib
import json
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import SCRATCH, JSON_SECTIONS, NEEDS_TOMLLIB, mod

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME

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
        after = self.wire("cursor-json", before).decode("utf-8")
        self.assertOnlyInserted(before, after, '\n        "velesdb-memory": {\n            "url": ')
        self.assertEqual(json.loads(after)["mcpServers"]["velesdb-memory"], {"url": NEW})

    def test_a_server_written_twice_is_skipped_untouched(self):
        before = '{"mcpServers": {"velesdb-memory": {"command": "a"}, "velesdb-memory": {"command": "b"}}}'
        cfg = self.root / "twice.json"
        cfg.write_text(before, encoding="utf-8")
        harness = {"name": "cursor", "kind": "cursor-json", "config": str(cfg), "installed": True}
        status = mod.wire_harness(harness, "daemon", None, 18090, {}, dry=False)
        self.assertIn("cursor: skipped — ", status)
        self.assertIn("written 2 times", status)
        self.assertEqual(cfg.read_text(encoding="utf-8"), before)




class CommentOwnershipTests(unittest.TestCase):
    """A comment belongs to the member whose line it ends, and to no other:
    a removal takes the member and that comment, an insertion after a
    member leaves that member's comment on its line, and every other
    comment stays where it was."""

    json = mod.wizard_entries.wizard_json

    def test_removing_a_member_keeps_the_comments_around_it(self):
        before = ('{\n  "mcp": {\n    // about a\n    "a": 1, // a\'s\n    // about ours\n'
                  '    "velesdb-memory": {"x": 1}, // ours\n    // about b\n    "b": 2 // b\'s\n  }\n}\n')
        after = self.json.remove_member(before, ("mcp",), "velesdb-memory")
        self.assertEqual(after, '{\n  "mcp": {\n    // about a\n    "a": 1, // a\'s\n    // about ours\n'
                                '    // about b\n    "b": 2 // b\'s\n  }\n}\n')

    def test_removing_the_last_member_keeps_the_comments_before_it(self):
        before = ('{\n  "mcp": {\n    "a": 1, // a\'s\n    /* about ours */\n'
                  '    "velesdb-memory": {"x": 1} // ours\n  }\n}\n')
        after = self.json.remove_member(before, ("mcp",), "velesdb-memory")
        self.assertEqual(after, '{\n  "mcp": {\n    "a": 1 // a\'s\n    /* about ours */\n  }\n}\n')

    def test_a_member_of_one_line_is_removed_with_its_comma(self):
        after = self.json.remove_member('{"a": 1, "velesdb-memory": 2, /* b */ "b": 3}', (), "velesdb-memory")
        self.assertEqual(after, '{"a": 1, /* b */ "b": 3}')

    def test_an_insertion_leaves_the_previous_member_s_comment_on_its_line(self):
        for comma in ("", ","):
            with self.subTest(trailing_comma=bool(comma)):
                before = f'{{\n  "mcpServers": {{\n    "a": {{"command": "x"}}{comma} // a\'s\n  }}\n}}\n'
                after = self.json.set_member(before, ("mcpServers",), "velesdb-memory", {"url": NEW})
                self.assertEqual(after, '{\n  "mcpServers": {\n    "a": {"command": "x"}, // a\'s\n'
                                        '    "velesdb-memory": {\n      "url": "' + NEW + '"\n    }\n  }\n}\n')


    def test_a_removal_leaves_every_byte_outside_the_entry_as_it_was(self):
        """The user's trailing comma stays, and on a shared line the entry
        goes with the separator before it, the user's spacing kept."""
        cases = (('{"a": 1, "velesdb-memory": {"x": 1},}', '{"a": 1,}'),
                 ('{"a": 1, "velesdb-memory": {"x": 1}}', '{"a": 1}'),
                 ('{ "a": 1, "velesdb-memory": {} }', '{ "a": 1 }'),
                 ('{"a": 1,  "velesdb-memory": {}, "b": 2}', '{"a": 1, "b": 2}'),
                 ('{\n  "a": 1,\n  "velesdb-memory": {},\n}\n', '{\n  "a": 1,\n}\n'))
        for before, after in cases:
            with self.subTest(before=before):
                self.assertEqual(self.json.remove_member(before, (), "velesdb-memory"), after)

    def test_the_only_member_is_removed_and_its_object_kept(self):
        for before, after in (('{"mcpServers": {"velesdb-memory": {"command": "x"}}, "v": 1}\n',
                               '{"mcpServers": {}, "v": 1}\n'),
                              ('{\n  "mcpServers": {\n    // ours\n'
                               '    "velesdb-memory": {"command": "x"},  // gone\n  },\n}\n',
                               '{\n  "mcpServers": {\n    // ours\n  },\n}\n')):
            with self.subTest(before=before):
                self.assertEqual(self.json.remove_member(before, ("mcpServers",), "velesdb-memory"), after)

class EmptyDocumentTests(_Rewrites):
    """One rule for a JSON config with no member: an empty file, or one of
    comments only, is an empty document — read as no entry, and written
    with its comments kept."""

    DOCUMENTS = ("", "\n", "// my settings\n", "/* one */\n// two\n", "// no newline")

    def test_it_reads_as_no_entry(self):
        for kind, _section in JSON_SECTIONS:
            for text in self.DOCUMENTS:
                with self.subTest(kind=kind, text=text):
                    cfg = self.root / "empty.json"
                    cfg.write_text(text, encoding="utf-8")
                    self.assertEqual(mod.wizard_mcp_config.read_entry(kind, cfg), mod.wizard_mcp_config.Entry())

    def test_it_is_written_with_its_comments_kept(self):
        for text in self.DOCUMENTS:
            with self.subTest(text=text):
                after = self.wire("zed-context-servers", text).decode("utf-8")
                comments = text.rstrip("\n") + "\n" if text.strip() else ""
                self.assertEqual(after, comments + json.dumps({"context_servers": {"velesdb-memory": {"url": NEW}}},
                                                              indent=2) + "\n")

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

    def test_an_identity_is_dropped_when_rewired_to_the_local_daemon(self):
        """`identity` sends an OpenCode identity's token as a bearer token:
        the local daemon has no use for it, and is never sent it."""
        for mode in ("daemon", "stdio"):
            with self.subTest(mode=mode):
                v2 = {"type": "remote", "url": "https://mcp.example/x", "identity": "acme", "disabled": False}
                after = json.loads(self.wire("opencode-mcp", json.dumps({"mcp": {"servers": {"velesdb-memory": v2}}}),
                                             mode=mode))
                entry = after["mcp"]["servers"]["velesdb-memory"]
                self.assertNotIn("identity", entry)
                self.assertFalse(entry["disabled"])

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
        after = self.wire("cursor-json", before).decode("utf-8")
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


    def test_a_nan_elsewhere_in_a_json_config_does_not_stop_the_rewrite(self):
        """NaN is not equal to itself: the parse-back compares documents in
        which it is, so a config holding one is still rewired."""
        self.assertRewiredBesideNan("cursor-json",
                                    '{"x": NaN, "mcpServers": {"velesdb-memory": {"command": "/old"}}}\n')

    @NEEDS_TOMLLIB
    def test_a_nan_elsewhere_in_a_toml_config_does_not_stop_the_rewrite(self):
        self.assertRewiredBesideNan("codex-toml", 'x = nan\n[mcp_servers.velesdb-memory]\ncommand = "/old"\n')
        self.assertRewiredBesideNan("vibe-toml", 'x = nan\n[[mcp_servers]]\nname = "velesdb-memory"\n'
                                                   'transport = "stdio"\ncommand = "/old"\n')

    def assertRewiredBesideNan(self, kind: str, before: str) -> None:
        after = self.wire(kind, before, name=f"{kind}.cfg").decode("utf-8")
        self.assertIn(NEW, after)
        self.assertTrue(after.startswith(before[:7]), after)

    @NEEDS_TOMLLIB
    def test_a_comment_holding_a_unicode_line_break_stays_after_the_entry(self):
        """Only \\n ends a TOML line: a comment holding U+2028 or U+0085 is one
        comment, kept where it is."""
        for char in ("\u2028", "\x85"):
            with self.subTest(char=repr(char)):
                tail = f"\n# keep{char} this\n[other]\nk = 1\n"
                before = '[mcp_servers.velesdb-memory]\ncommand = "/old"\n' + tail
                after = self.wire("codex-toml", before, name="codex.toml").decode("utf-8")
                self.assertOnlyReplaced(before, after, "[mcp_servers.velesdb-memory]\n", tail)

    @NEEDS_TOMLLIB
    def test_a_string_line_that_looks_like_a_comment_is_no_stray_comment(self):
        """A line of a multi-line string that starts with `#` is the
        string's: it never stays after the entry as a comment."""
        tail = "\n# the fetcher\n[mcp_servers.fetch]\ncommand = \"uvx\"\n"
        before = '[mcp_servers.velesdb-memory]\ncommand = "/old"\nnote = """\n# kept as text"""\n' + tail
        after = self.wire("codex-toml", before, name="codex.toml").decode("utf-8")
        self.assertNotIn('text"""', after)
        self.assertTrue(after.endswith(tail), after)

    def test_an_entry_that_cannot_be_written_as_utf8_refuses_its_harness_by_name(self):
        """A variable or path that is not UTF-8 (a lone surrogate, as Python
        reads undecodable bytes) refuses that harness, its config untouched."""
        for kind in ("cursor-json", "zed-context-servers", "codex-toml", "vibe-toml"):
            with self.subTest(kind=kind):
                cfg = self.root / f"{kind}.cfg"
                harness = {"name": kind, "kind": kind, "config": str(cfg), "installed": True}
                status = mod.wire_harness(harness, "stdio", str(self.bin), 18090, {"VELESDB_MEMORY_PATH": "/s\udcff"},
                                          dry=False)
                self.assertEqual(status, f"{kind}: REFUSED — {cfg}: the velesdb-memory entry cannot be written "
                                         f"as UTF-8 ('\\udcff' in it) — config untouched")
                self.assertFalse(cfg.exists())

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


#: Claude Desktop's bridge, as the tests resolve it.
BRIDGE = mod.wizard_bridge.Bridge("/opt/node/bin/npx", {"NODE_EXTRA_CA_CERTS": "/h/ca.pem", "PATH": "/opt/node/bin:/usr/bin:/bin"})


class ClientShapesTests(_Rewrites):
    """Each client gets its own entry, and a rewire drops the fields of the
    transport form it leaves, client by client."""

    def setUp(self):
        super().setUp()
        patcher = unittest.mock.patch.object(mod, "desktop_bridge", return_value=BRIDGE)
        patcher.start()
        self.addCleanup(patcher.stop)

    def entry(self, kind: str, server: dict, mode: str = "daemon") -> dict:
        after = json.loads(self.wire(kind, json.dumps({"mcpServers": {"velesdb-memory": server}}), mode))
        return after["mcpServers"]["velesdb-memory"]

    def test_cursor_gets_its_documented_url_entry_and_cline_a_streamable_http_one(self):
        self.assertEqual(self.entry("cursor-json", {"type": "sse", "url": "x"}), {"url": NEW})
        self.assertEqual(self.entry("cline-json", {"url": "x", "disabled": False}),
                         {"disabled": False, "type": "streamableHttp", "url": NEW})

    def test_cline_s_nested_transport_is_replaced_by_the_entry_never_left_beside_it(self):
        """Cline also reads `{"transport": {"type", "url"|"command"}}`: the
        entry owns `transport`, whatever form it is rewired to."""
        nested = {"transport": {"type": "sse", "url": "x"}, "autoApprove": ["t"]}
        self.assertEqual(self.entry("cline-json", nested), {"autoApprove": ["t"], "type": "streamableHttp", "url": NEW})
        stdio = self.entry("cline-json", {"transport": {"type": "streamableHttp", "url": "x"}}, "stdio")
        self.assertNotIn("transport", stdio)
        self.assertIn("command", stdio)

    def test_the_setup_guide_s_table_is_the_wizard_s_entries(self):
        """MCP_SERVER_SETUP.md's per-client table of daemon entries."""
        guide = Path(__file__).resolve().parents[2] / "docs" / "guides" / "MCP_SERVER_SETUP.md"
        clients = {"Cursor": "cursor-json", "Cline": "cline-json", "Windsurf": "windsurf-json",
                   "Devin CLI": "devin-json", "Zed": "zed-context-servers", "opencode": "opencode-mcp"}
        rows = {}
        for line in guide.read_text(encoding="utf-8").splitlines():
            cells = [cell.strip().strip("`") for cell in line.strip().strip("|").split("|")]
            if line.startswith("| ") and len(cells) == 3 and cells[0] in clients:
                rows[cells[0]] = (cells[1], json.loads(cells[2]))
        self.assertEqual(set(rows), set(clients))
        for client, kind in clients.items():
            entry = mod.wizard_entries.entry_for(kind, mod.wizard_entries.Target("http", NEW), {})
            self.assertEqual(rows[client], (dict(JSON_SECTIONS)[kind], entry), client)

    def test_windsurf_gets_server_url_and_loses_the_url_it_never_read(self):
        self.assertEqual(self.entry("windsurf-json", {"type": "http", "url": NEW, "disabled": True}),
                         {"disabled": True, "serverUrl": NEW})

    def test_devin_gets_its_transport_in_mcp_config_json_which_has_no_envelope(self):
        """mcp_config.json is `{"mcpServers": ...}`: config.json's `version`
        envelope is not written there."""
        cfg = json.loads(self.wire("devin-json", json.dumps({"mcpServers": {"velesdb-memory": {
            "type": "http", "url": NEW}}})))
        self.assertEqual(cfg, {"mcpServers": {"velesdb-memory": {"url": NEW, "transport": "http"}}})

    def test_claude_desktop_gets_the_bridge_in_place_of_a_url_it_never_reads(self):
        entry = self.entry("claude-desktop-json", {"type": "http", "url": NEW, "disabled": False})
        self.assertEqual(entry, {"disabled": False, **mod.wizard_bridge.entry(BRIDGE, NEW)})
        self.assertEqual(entry["args"], ["-y", "mcp-remote@0.1.38", NEW, "--transport", "http-only"])

    def test_a_bridge_rewired_to_stdio_keeps_none_of_the_bridge_s_arguments_or_variables(self):
        entry = self.entry("claude-desktop-json", mod.wizard_bridge.entry(BRIDGE, NEW), mode="stdio")
        self.assertEqual(entry, {"command": str(self.bin), "args": [], "env": {"VELESDB_MEMORY_PATH": "/s"}})

    def test_claude_desktop_without_node_is_skipped_with_the_reason_and_left_untouched(self):
        cfg = self.root / "claude_desktop_config.json"
        cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        harness = {"name": "claude-desktop", "kind": "claude-desktop-json", "config": str(cfg), "installed": True}
        with unittest.mock.patch.object(mod, "desktop_bridge", return_value=mod.wizard_bridge.NO_NODE):
            status = mod.wire_harness(harness, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"claude-desktop: skipped — {mod.wizard_bridge.NO_NODE}")
        self.assertEqual(cfg.read_text(encoding="utf-8"), '{"mcpServers": {}}')


class DesktopBridgeTests(unittest.TestCase):
    """The bridge as install-memory-daemon resolves it: npx and node on PATH,
    a Node.js new enough for the pinned mcp-remote, TLS verification on."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.bin = Path(tmp.name)

    def resolve(self, version: str, os_name: str = "linux", **env: str) -> "object":
        for name in ("npx", "node", "npx.cmd", "node.exe"):
            exe = self.bin / name
            exe.write_text(f"#!/bin/sh\necho {version}\n", encoding="utf-8")
            exe.chmod(0o755)
        environment = {"PATH": str(self.bin), "PATHEXT": ".EXE;.CMD", **env}
        with unittest.mock.patch.dict(mod.os.environ, environment):
            return mod.wizard_bridge.resolve(os_name)

    @unittest.skipIf(mod.os.name == "nt", "a POSIX fake node")
    def test_a_node_new_enough_gives_the_bridge_and_an_older_one_the_reason(self):
        bridge = self.resolve("v20.18.1")
        self.assertEqual(bridge.command, str(self.bin / "npx"))
        self.assertEqual(bridge.env["PATH"], f"{self.bin}:/usr/bin:/bin")
        self.assertIn("Node.js v20.18.0 is too old for mcp-remote@0.1.38", self.resolve("v20.18.0"))
        self.assertIn("could not be established", self.resolve("not-a-version"))
        self.assertIn("NODE_TLS_REJECT_UNAUTHORIZED=0", self.resolve("v22.0.0", NODE_TLS_REJECT_UNAUTHORIZED="0"))

    @unittest.skipIf(mod.os.name == "nt", "a POSIX fake node")
    def test_on_windows_it_runs_npx_cmd_with_the_ca_and_no_path_as_the_powershell_installer(self):
        bridge = self.resolve("v22.1.0", os_name="windows")
        self.assertEqual(bridge.command, str(self.bin / "npx.cmd"))
        self.assertEqual(set(bridge.env), {"NODE_EXTRA_CA_CERTS"})

    def test_no_node_on_path_is_the_reason_to_skip(self):
        with unittest.mock.patch.object(mod.wizard_bridge.shutil, "which", return_value=None):
            self.assertEqual(mod.wizard_bridge.resolve("macos"), mod.wizard_bridge.NO_NODE)

    def test_a_bridge_is_read_by_its_url_and_any_other_entry_is_not_one(self):
        url_of = mod.wizard_bridge.url_of
        self.assertEqual(url_of(mod.wizard_bridge.entry(BRIDGE, NEW)), NEW)
        self.assertEqual(url_of({"command": "npx", "args": ["mcp-remote", "http://h/mcp"]}), "http://h/mcp")
        for other in ({"url": NEW}, {"command": "/bin/vm", "args": [NEW]}, {"command": "npx", "args": "mcp-remote"}):
            self.assertIsNone(url_of(other), other)


class UserFieldsTests(_Rewrites):
    """A rewire sets the transport's fields and keeps every field the user set."""

    def test_json_keeps_the_user_s_fields_and_drops_the_left_transport_s(self):
        before = json.dumps({"mcpServers": {"velesdb-memory": {
            "command": "/old", "args": ["-q"], "env": {"K": "1"}, "disabled": True, "autoApprove": ["recall"]}}})
        entry = json.loads(self.wire("cursor-json", before))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry, {"disabled": True, "autoApprove": ["recall"], "url": NEW})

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

    def test_one_row_per_client(self):
        written = {h["kind"] for h in mod.HARNESSES} - {"claude-cli"}
        self.assertEqual(set(mod.wizard_entries.SHAPES), written)
        self.assertEqual(len(written), len(mod.HARNESSES) - 1)


class IdempotentRewriteTests(_Rewrites):
    """A rewire of an entry the wizard wrote gives back the same bytes, in
    every client's format: the fields keep their order."""

    START = {"codex-toml": "", "vibe-toml": "", "zed-context-servers": "{}", "opencode-mcp": "{}"}

    @NEEDS_TOMLLIB
    def test_a_second_rewire_gives_the_same_bytes(self):
        with unittest.mock.patch.object(mod, "desktop_bridge", return_value=BRIDGE):
            for kind in mod.wizard_entries.SHAPES:
                for mode in ("daemon", "stdio"):
                    with self.subTest(kind=kind, mode=mode):
                        first = self.wire(kind, self.START.get(kind, "{}"), mode=mode)
                        self.assertEqual(self.wire(kind, first, mode=mode).decode(), first.decode())


class CredentialTests(_Rewrites):
    """One rule for every client: a rewire to another origin (scheme, host,
    port) drops every credential bound to the old URL — the local daemon is
    never sent a foreign one — and a rewire within the same origin keeps
    them. Claude Desktop reads no credential field: its bridge, rebuilt
    by every rewire, is the whole entry."""

    FOREIGN, SAME = "https://mcp.example/x", "https://127.0.0.1:18090/old"
    HEADERS = {"headers": {"Authorization": "Bearer t", "X-Key": "k"}}
    JSON = {"cursor-json": ({}, {**HEADERS, "auth": {"CLIENT_ID": "c"}}),
            "cline-json": ({"type": "streamableHttp"}, {**HEADERS, "oauth": {"clientId": "c"}}),
            "windsurf-json": ({}, HEADERS),
            "devin-json": ({"transport": "http"}, HEADERS), "zed-context-servers": ({}, HEADERS),
            "opencode-mcp": ({"type": "remote", "oauth": False}, {**HEADERS, "identity": "acme"})}
    TOML = {"codex-toml": ('[mcp_servers.velesdb-memory]\nurl = "{url}"\nbearer_token_env_var = "TOK"\n'
                           'http_headers = {{ "X-Key" = "k" }}\n', ("bearer_token_env_var", "http_headers")),
            "vibe-toml": ('[[mcp_servers]]\nname = "velesdb-memory"\ntransport = "streamable-http"\n'
                          'url = "{url}"\napi_key_env = "K"\nheaders = {{ "X-Key" = "k" }}\n',
                          ("api_key_env", "headers"))}

    def setUp(self):
        super().setUp()
        patcher = unittest.mock.patch.object(mod, "desktop_bridge", return_value=BRIDGE)
        patcher.start()
        self.addCleanup(patcher.stop)

    def json_entry(self, kind: str, old: dict, mode: str = "daemon") -> dict:
        section = dict(JSON_SECTIONS)[kind]
        after = self.wire(kind, json.dumps({section: {"velesdb-memory": old}}), mode=mode)
        return json.loads(after)[section]["velesdb-memory"]

    def test_json_clients(self):
        for kind, (form, credentials) in self.JSON.items():
            url = "serverUrl" if kind == "windsurf-json" else "url"
            for origin, kept in ((self.FOREIGN, set()), (self.SAME, set(credentials))):
                with self.subTest(kind=kind, origin=origin):
                    entry = self.json_entry(kind, {**form, url: origin, **credentials})
                    self.assertEqual(set(credentials) & set(entry), kept, entry)

    def test_both_cline_forms(self):
        for origin, kept in ((self.FOREIGN, False), (self.SAME, True)):
            with self.subTest(origin=origin):
                entry = self.json_entry("cline-json", {"transport": {"type": "streamableHttp", "url": origin,
                                                                     **self.HEADERS}})
                self.assertEqual("headers" in entry, kept, entry)

    @NEEDS_TOMLLIB
    def test_toml_clients(self):
        import tomllib
        for kind, (template, credentials) in self.TOML.items():
            for origin, kept in ((self.FOREIGN, set()), (self.SAME, set(credentials))):
                with self.subTest(kind=kind, origin=origin):
                    servers = tomllib.loads(self.wire(kind, template.format(url=origin)).decode())["mcp_servers"]
                    entry = servers["velesdb-memory"] if kind == "codex-toml" else servers[0]
                    self.assertEqual(set(credentials) & set(entry), kept, entry)

    def test_a_stdio_rewire_keeps_no_credential(self):
        for kind, (form, credentials) in self.JSON.items():
            with self.subTest(kind=kind):
                entry = self.json_entry(kind, {**form, "url": self.SAME, **credentials}, mode="stdio")
                self.assertFalse(set(credentials) & set(entry), entry)


if __name__ == "__main__":
    unittest.main()
