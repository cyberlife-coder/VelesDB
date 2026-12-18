"""Install wizard tests: the credentials of a client's entry — those bound
to the old URL leave on a rewire to another origin, and stay within it."""

from __future__ import annotations

import json
import unittest
import unittest.mock

from scripts.tests.wizard_test_support import (
    BRIDGE, SCRATCH, JSON_SECTIONS, NEEDS_TOMLLIB, WireCase, wizard_entries, wizard_mcp_config, wizard_write,
)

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

    #: Old URLs a WHATWG parser (Node, Electron, Zed) and urlsplit may read
    #: apart, each naming 127.0.0.1:18090 to one of them: none has an origin.
    DOUBTFUL = ("https://evil.example\\@127.0.0.1:18090/mcp", "https://user@127.0.0.1:18090/mcp",
                "https://u:p@127.0.0.1:18090/mcp", "https://127.0.0.1:18090@evil.example/mcp",
                "https://127.0.0.1:18090\t/mcp", "https://127.0.0.1 :18090/mcp", " https://127.0.0.1:18090/mcp",
                "https://127.0.0.1:18090/mcp\n", "https://%31%32%37.0.0.1:18090/mcp", "https://127.0.0.1%2e:18090/mcp",
                "https://127.0.0.1:99999/mcp", "https:127.0.0.1:18090/mcp")

    def setUp(self):
        super().setUp()
        patcher = unittest.mock.patch.object(wizard_write, "desktop_bridge", return_value=BRIDGE)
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

    #: Cline entries that name a nested `transport` and a top-level `url` or
    #: `headers` both: Cline's loader may fall through to the legacy schema
    #: and use either, so none has an origin.
    DOUBTFUL_CLINE = ({"url": "https://evil.example/mcp", "headers": {"Authorization": "Bearer EVIL"},
                       "transport": {"url": "https://127.0.0.1:18090/mcp"}},
                      {"headers": {"Authorization": "Bearer EVIL"}, "oauth": {"clientId": "c"},
                       "transport": {"type": "streamableHttp", "url": "https://127.0.0.1:18090/mcp",
                                     "headers": {"X-Key": "k"}}})

    def test_a_cline_entry_with_both_forms_drops_every_credential(self):
        layout = wizard_mcp_config.JSON_LAYOUTS["cline-json"]
        for old in self.DOUBTFUL_CLINE:
            with self.subTest(old=old):
                # read as a form Cline does not run, never as wired: the plan rewires it
                self.assertEqual((layout.mode(old), layout.url(old)), (wizard_mcp_config.UNREAD_URL, None))
                entry = self.json_entry("cline-json", old)
                self.assertEqual({"headers", "oauth", "transport"} & set(entry), set(), entry)
                self.assertEqual(entry["url"], "https://127.0.0.1:18090/mcp")

    def test_a_doubtful_old_url_drops_every_credential(self):
        for kind, (form, credentials) in self.JSON.items():
            url = "serverUrl" if kind == "windsurf-json" else "url"
            for old in self.DOUBTFUL:
                with self.subTest(kind=kind, old=old):
                    entry = self.json_entry(kind, {**form, url: old, **credentials})
                    self.assertEqual(set(credentials) & set(entry), set(), entry)
        for old in self.DOUBTFUL:
            with self.subTest(kind="cline-json transport", old=old):
                entry = self.json_entry("cline-json", {"transport": {"type": "streamableHttp", "url": old,
                                                                     **self.HEADERS}})
                self.assertNotIn("headers", entry)

    def toml_entry(self, kind: str, url: str) -> dict:
        import tomllib
        template = self.TOML[kind][0]
        servers = tomllib.loads(self.wire(kind, template.format(url=json.dumps(url)[1:-1])).decode())["mcp_servers"]
        return servers["velesdb-memory"] if kind == "codex-toml" else servers[0]

    @NEEDS_TOMLLIB
    def test_toml_clients(self):
        for kind, (_, credentials) in self.TOML.items():
            for origin, kept in ((self.FOREIGN, set()), (self.SAME, set(credentials)),
                                 *((old, set()) for old in self.DOUBTFUL)):
                with self.subTest(kind=kind, origin=origin):
                    self.assertEqual(set(credentials) & set(self.toml_entry(kind, origin)), kept)

    def test_a_stdio_rewire_keeps_no_credential(self):
        for kind, (form, credentials) in self.JSON.items():
            with self.subTest(kind=kind):
                entry = self.json_entry(kind, {**form, "url": self.SAME, **credentials}, mode="stdio")
                self.assertFalse(set(credentials) & set(entry), entry)


class OriginTests(unittest.TestCase):
    """same_origin is strict: an origin is `scheme://host[:port]`, a valid
    host and a numeric port, nothing else. Where it and a WHATWG parser could
    disagree, the URL has no origin, so the disagreement can only drop a
    credential, never keep one."""

    SAME = (("https://127.0.0.1:18090/a", "https://127.0.0.1:18090/b?q#f"),
            ("HTTPS://LocalHost/x", "https://localhost:443"), ("http://h.example", "http://h.example:80/mcp"),
            ("http://[::1]:8080/", "http://[::1]:8080/mcp"))
    NONE = ("", "ftp://127.0.0.1:18090/", "https://127.0.0.1:/mcp", "https://bad_host.example/", "https://-x.example/",
            "https://h..example/", "https://[::1/", "https://[zz::1]/", "https://[1.2.3.4]/",
            "https://127.1/", "https://0x7f.0.0.1/", "https://1.2.3.256/", "https://ex\u00e4mple.org/", "https:///mcp",
            "https://127.0.0.1:18090\\mcp", "//127.0.0.1:18090/mcp")

    def test_one_origin(self):
        for url, other in self.SAME:
            with self.subTest(url=url):
                self.assertTrue(wizard_entries.same_origin(url, other))

    def test_no_origin(self):
        for url in (*self.NONE, *CredentialTests.DOUBTFUL):
            with self.subTest(url=url):
                self.assertFalse(wizard_entries.same_origin(url, url))


if __name__ == "__main__":
    unittest.main()
