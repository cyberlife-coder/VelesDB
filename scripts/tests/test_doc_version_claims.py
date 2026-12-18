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


def _imported(node: ast.stmt) -> "list[str]":
    """The modules a top-level statement imports, if it is an import."""
    if isinstance(node, ast.ImportFrom):
        return [node.module] if node.module else []
    if isinstance(node, ast.Import):
        return [alias.name for alias in node.names]
    return []


def sibling_imports(path: Path, nested: bool = False) -> "set[str]":
    """The modules of scripts/ a script imports at its top level, and with
    `nested` inside its functions too (`memory_upgrade_guard.tree_version`
    imports `doc_sources` where it reads the version)."""
    tree = ast.parse(path.read_text(encoding="utf-8"))
    names = {name for node in (ast.walk(tree) if nested else tree.body) for name in _imported(node)}
    return {name for name in names if (SCRIPTS / f"{name}.py").is_file()}


def modules_read_by(path: Path) -> "set[str]":
    """The modules of scripts/ a script reads, directly or through another,
    wherever it imports them."""
    seen: "set[str]" = set()
    todo = sibling_imports(path, nested=True)
    while todo:
        name = todo.pop()
        seen.add(name)
        todo |= sibling_imports(SCRIPTS / f"{name}.py", nested=True) - seen
    return seen


#: A workflow whose `paths:` filter starts a guard, and the script it runs:
#: the filter names every module of scripts/ the script reads, or an edit to
#: one of them leaves the guard asleep on a push.
GUARDED_BY_FILTER = {
    "doc-contract.yml": "check-doc-freshness.py",
    "promise-contract.yml": "check-promise-contract.py",
    "memory-upgrade-guard.yml": "memory_upgrade_guard.py",
}


class WorkflowCoverageTests(unittest.TestCase):
    def test_each_path_filter_names_every_module_its_guard_reads(self):
        for workflow, script in GUARDED_BY_FILTER.items():
            text = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
            listed = set(re.findall(r"^\s*-\s*'([^']+)'", text, re.M))
            read = modules_read_by(SCRIPTS / script)
            # Every guard here reads the version tools: none read is a walk
            # that missed an import, and a filter test that checks nothing.
            self.assertIn("doc_sources", read, workflow)
            for name in sorted(read):
                with self.subTest(workflow=workflow, module=name):
                    self.assertIn(f"scripts/{name}.py", listed)

    def test_the_doc_contract_push_filter_names_every_module_the_guard_reads(self):
        text = WORKFLOW.read_text(encoding="utf-8")
        listed = set(re.findall(r"^\s*-\s*'([^']+)'", text, re.M))
        for name in modules_read_by(SCRIPTS / "check-doc-freshness.py") | {"doc_version_claims", "doc_install_pins"}:
            with self.subTest(module=name):
                self.assertIn(f"scripts/{name}.py", listed)
        self.assertIn("scripts/tests/test_doc_version_claims.py", listed)

    def test_the_freshness_job_runs_this_self_test(self):
        self.assertIn("scripts.tests.test_doc_version_claims", WORKFLOW.read_text(encoding="utf-8"))

    def test_the_guard_reads_its_claims_from_this_module(self):
        self.assertEqual(sibling_imports(SCRIPTS / "check-doc-freshness.py"), {"doc_sources", "doc_version_claims", "git_paths", "utf8_console"})
        self.assertTrue(claims.VERSION_CLAIMS)


INSTALL = next(claim for claim in claims.VERSION_CLAIMS if claim.name == "install-command-core")

#: Install commands and the workspace versions each pins (review r9 L-a):
#: a requirement with extras, a flag before it, a second package, the crate
#: version before the crate, an image a `docker run` starts.
PINNED = {
    "pip install velesdb[all]==8.1.0": ["8.1.0"],
    "pip install -q velesdb==8.1.0": ["8.1.0"],
    "pip install velesdb==8.2.0 langchain-velesdb==8.1.0": ["8.2.0", "8.1.0"],
    "cargo install --version 8.1.0 velesdb-cli": ["8.1.0"],
    "docker run -d -p 8080:8080 velesdb/velesdb:8.1.0": ["8.1.0"],
    "pip install velesdb==8.1.0": ["8.1.0"],
    "uv pip install 'velesdb==8.1.0'": ["8.1.0"],
    "python3 -m pip install --upgrade \"velesdb[all]==8.1.0\"": ["8.1.0"],
    "docker pull ghcr.io/cyberlife-coder/velesdb:8.1.0": ["8.1.0"],
    "cargo install velesdb-cli --version 8.1.0": ["8.1.0"],
    "cargo install --locked velesdb-cli --version=8.1.0": ["8.1.0"],
    "cargo install velesdb-cli@8.1.0 velesdb-server@8.1.0": ["8.1.0", "8.1.0"],
    "docker run --rm \\\n  -v data:/data \\\n  velesdb/velesdb:8.1.0": ["8.1.0"],
    # Review r10 L2: the installers and runtimes the reader did not know.
    "pipx install velesdb==8.1.0": ["8.1.0"],
    "uv add velesdb==8.1.0": ["8.1.0"],
    "uv tool install 'velesdb[all]==8.1.0'": ["8.1.0"],
    "docker container run -d velesdb/velesdb:8.1.0": ["8.1.0"],
    "docker image pull ghcr.io/cyberlife-coder/velesdb:8.1.0": ["8.1.0"],
    "podman run -d ghcr.io/cyberlife-coder/velesdb:8.1.0": ["8.1.0"],
    "podman pull docker.io/velesdb/velesdb:8.1.0": ["8.1.0"],
}
#: Commands that pin no workspace version.
UNPINNED = (
    "pip install velesdb",
    'pip install "velesdb>=8.1.0"',
    "cargo install velesdb-memory --version 0.18.0",
    "cargo install ripgrep --version 1.2.3",
    "docker run -v velesdb:/data alpine:3.20.1",
    "pip install langchain==0.3.1 && echo velesdb==8.1.0",
    "pip install foo  # velesdb==8.1.0 is pinned elsewhere",
    # Review r10 L2: a floor is no pin, `--version` of another crate is not
    # the workspace's, and an image is read by its exact name.
    "pip install velesdb~=8.1.0",
    "uv add 'velesdb>=8.1.0'",
    "cargo install sqlx-cli --version 0.7.4 --features velesdb-core",
    "cargo install --features velesdb-cli sqlx-cli --version 0.7.4",
    "docker run myorg/velesdb-proxy:1.0.0",
    "podman run ghcr.io/someone/velesdb:1.0.0",
    "docker run velesdb:8.1.0",
)


class InstallPinTests(unittest.TestCase):
    """An install command is read as a command, token by token (review r9 L-a)."""

    def versions(self, text: str) -> "list[str]":
        return [m.group("version") for m in claims.claim_matches(INSTALL, text)]

    def test_every_pin_of_a_workspace_package_is_read(self):
        for command, expected in PINNED.items():
            with self.subTest(command=command):
                self.assertEqual(self.versions(f"```bash\n{command}\n```\n"), expected)

    def test_a_command_that_pins_no_workspace_version_is_not_read(self):
        for command in UNPINNED:
            with self.subTest(command=command):
                self.assertEqual(self.versions(f"```bash\n{command}\n```\n"), [])

    def test_the_match_spans_the_version_on_its_own_line(self):
        text = "```\ndocker run --rm \\\n  velesdb/velesdb:8.1.0\n```\n"
        (m,) = claims.claim_matches(INSTALL, text)
        self.assertEqual(text[m.start("version") : m.end("version")], "8.1.0")
        self.assertEqual(text.count("\n", 0, m.start()), 2)

    def test_a_release_rewrites_every_pin_of_a_command(self):
        sys.path.insert(0, str(SCRIPTS))
        import bump_version

        for command, expected in PINNED.items():
            with self.subTest(command=command):
                text = f"```bash\n{command.replace('8.1.0', '8.2.0')}\n```\n"
                written, count = bump_version._bump_guarded_claim(text, "install-command-core", "8.3.0")
                self.assertEqual((written, count), (text.replace("8.2.0", "8.3.0"), len(expected)))

    def test_no_tracked_page_but_a_changelog_is_outside_the_sweep(self):
        # The sweep is the registry, every page of it (docs round 20 item
        # 37): a page that pins an install command is read wherever it lives.
        import subprocess

        swept = _freshness().scanned_pages(ROOT)
        tracked = subprocess.run(["git", "-C", str(ROOT), "ls-files", "*.md"], capture_output=True, text=True, check=True).stdout.split()
        outside = [rel for rel in tracked if rel not in swept and not rel.endswith("CHANGELOG.md") and (ROOT / rel).is_file()]
        self.assertEqual(outside, [])


def _freshness():
    import importlib.util

    spec = importlib.util.spec_from_file_location("check_doc_freshness_for_claims_tests", SCRIPTS / "check-doc-freshness.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


if __name__ == "__main__":
    unittest.main()
