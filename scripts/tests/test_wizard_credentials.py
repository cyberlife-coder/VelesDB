"""Install wizard tests: the credentials of a client's entry — those bound
to the old URL leave on a rewire to another origin, and stay within it."""

from __future__ import annotations

import json
import unittest
import unittest.mock

from scripts.tests.wizard_test_support import BRIDGE, SCRATCH, JSON_SECTIONS, NEEDS_TOMLLIB, WireCase, mod

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME


class CredentialTests(WireCase):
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
