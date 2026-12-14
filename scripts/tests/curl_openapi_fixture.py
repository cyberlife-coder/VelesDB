"""What the suites of scripts/check-curl-openapi.py share: a small spec, a tree
to run the guard on, and the verdicts of a page.

Not a test module: its name keeps discovery from collecting it twice. The
suites import it.
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
REPO_ROOT = SCRIPTS.parent


def _load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / filename)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


guard = _load("check_curl_openapi", "check-curl-openapi.py")


def _body(schema: str) -> dict:
    return {"requestBody": {"content": {"application/json": {"schema": {"$ref": f"#/components/schemas/{schema}"}}}}}


def _object(properties: tuple[str, ...], required: tuple[str, ...] = (), **more) -> dict:
    return {"type": "object", "properties": {name: {} for name in properties}, "required": list(required), **more}


#: One operation per shape the guard tells apart.
SPEC = {
    "openapi": "3.1.0",
    "paths": {
        "/collections": {"get": {}, "post": _body("Create")},
        "/collections/{name}": {"get": {}, "delete": {}},
        "/collections/{name}/flush": {"post": {}},
        "/collections/{name}/points": {"post": _body("Upsert")},
        # The parameter before the literal: a reader that takes the first
        # route that fits would send `/points/raw` to `/points/{id}`.
        "/collections/{name}/points/{id}": {"get": {}},
        "/collections/{name}/points/raw": {"post": {"requestBody": {"content": {"application/octet-stream": {}}}}},
        "/collections/{name}/search": {"post": _body("Search")},
        "/collections/{name}/search/hybrid": {"post": _body("Hybrid")},
        "/guardrails": {"put": _body("Open")},
        "/limits": {"put": _body("Strict"), "patch": _body("Loose")},
        "/shapes": {"post": _body("OneOf"), "put": _body("AnyOf"), "patch": _body("Mixed")},
        "/query": {"post": _body("Query")},
    },
    "components": {
        "schemas": {
            "Create": _object(("name", "dimension", "metric"), ("name",)),
            "Upsert": _object(("points",), ("points",)),
            "Search": _object(("vector", "top_k", "filter"), ("vector",)),
            "Hybrid": {"allOf": [{"$ref": "#/components/schemas/Search"}, _object(("rrf_k",))]},
            "Open": {"type": "object", "additionalProperties": {}},
            "Strict": _object(("rate",), additionalProperties=False),
            "Loose": _object(("rate",), additionalProperties=True),
            "OneOf": _object(("kind",), oneOf=[{"required": ["circle"]}, {"required": ["square"]}]),
            "AnyOf": _object(("kind",), anyOf=[{"required": ["circle"]}, {"required": ["square"]}]),
            "Mixed": {"allOf": [{"$ref": "#/components/schemas/Search"}, {"$ref": "#/components/schemas/Open"}]},
            "Query": _object(("query", "params"), ("query",)),
        }
    },
}

URL = "http://localhost:8080/collections"
GOOD = '{"name": "docs", "dimension": 4}'
BAD = '{"name": "docs", "dimenson": 4}'
#: What the guard says of `BAD`.
UNKNOWN = "unknown field `dimenson`"


def fence(*lines: str, language: str = "sh") -> str:
    return "\n".join((f"```{language}", *lines, "```", ""))


def tree(case: unittest.TestCase, pages: dict[str, str], spec: object = SPEC) -> Path:
    """A repository holding `pages` and, unless `spec` is None, the spec."""
    holder = tempfile.TemporaryDirectory()
    case.addCleanup(holder.cleanup)
    root = Path(holder.name)
    files = dict(pages)
    if spec is not None:
        files[guard.SPEC] = spec if isinstance(spec, str) else json.dumps(spec)
    for relative, text in files.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


def run(root: Path, *argv: str) -> tuple[int, str]:
    out = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
        code = guard.main(["--root", str(root), *argv])
    return code, out.getvalue()


def _kind(verdict) -> tuple[int, str, str]:
    if verdict.findings:
        return verdict.line, "finding", f"{verdict.label}: " + "; ".join(verdict.findings)
    if verdict.unjudged:
        return verdict.line, "not judged", verdict.unjudged
    return verdict.line, "ok", verdict.label


def page_verdicts(markdown: str) -> list[tuple[int, str, str]]:
    """`(line, "ok" | "finding" | "not judged", text)` for each request judged."""
    return [_kind(verdict) for verdict in guard.verdicts(guard.Spec(SPEC), markdown)]


class Verdicts(unittest.TestCase):
    """What a page gets, said in one line per expectation."""

    def kinds(self, markdown: str) -> list[str]:
        return [kind for _, kind, _ in page_verdicts(markdown)]

    def assertAccepted(self, markdown: str, count: int = 1) -> None:
        self.assertEqual(self.kinds(markdown), ["ok"] * count, page_verdicts(markdown))

    def assertRefused(self, markdown: str, fragment: str, line: int | None = None) -> None:
        found = page_verdicts(markdown)
        self.assertEqual([kind for _, kind, _ in found], ["finding"], found)
        self.assertIn(fragment, found[0][2])
        if line is not None:
            self.assertEqual(found[0][0], line)

    def assertNotJudged(self, markdown: str, fragment: str) -> None:
        found = page_verdicts(markdown)
        self.assertEqual([kind for _, kind, _ in found], ["not judged"], found)
        self.assertIn(fragment, found[0][2])

    def assertUnseen(self, markdown: str) -> None:
        self.assertEqual(page_verdicts(markdown), [])
