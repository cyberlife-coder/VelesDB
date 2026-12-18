"""Tests for scripts/doc_version_claims.py: the claim shapes the docs
freshness guard polices and the one reading of history and floors that the
guard, the release bumper and the sync check share."""

from __future__ import annotations

import ast
import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / "scripts"
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

WORKFLOW = ROOT / ".github" / "workflows" / "doc-contract.yml"


def sibling_imports(path: Path) -> "set[str]":
    """The modules of scripts/ a script imports at its top level."""
    tree = ast.parse(path.read_text(encoding="utf-8"))
    names = {node.module for node in tree.body if isinstance(node, ast.ImportFrom) and node.module}
    names |= {alias.name for node in tree.body if isinstance(node, ast.Import) for alias in node.names}
    return {name for name in names if (SCRIPTS / f"{name}.py").is_file()}


class WorkflowCoverageTests(unittest.TestCase):
    def test_the_doc_contract_push_filter_names_every_module_the_guard_reads(self):
        text = WORKFLOW.read_text(encoding="utf-8")
        listed = set(re.findall(r"^\s*-\s*'([^']+)'", text, re.M))
        for name in sibling_imports(SCRIPTS / "check-doc-freshness.py") | {"doc_version_claims"}:
            with self.subTest(module=name):
                self.assertIn(f"scripts/{name}.py", listed)
        self.assertIn("scripts/tests/test_doc_version_claims.py", listed)

    def test_the_freshness_job_runs_this_self_test(self):
        self.assertIn("scripts.tests.test_doc_version_claims", WORKFLOW.read_text(encoding="utf-8"))

    def test_the_guard_reads_its_claims_from_this_module(self):
        self.assertEqual(sibling_imports(SCRIPTS / "check-doc-freshness.py"), {"doc_version_claims"})
        self.assertTrue(claims.VERSION_CLAIMS)


if __name__ == "__main__":
    unittest.main()
