"""One error boundary per version tool (review r13 L2; docs round 20 item 38).

A page that is not UTF-8, a `server.json` that is not JSON and a manifest
whose version is no version (`"banana"`) ended the stamp guard, the sync
check, the docs freshness guard and both release bumpers with a traceback,
some of them since before this branch: an exit 1 a reader cannot tell from
a refusal, and no path to fix. Each tool's entry point now goes through
`doc_sources.run`, so a file it cannot read is one named refusal, with its
path, and exit 1.

Each tool runs as a process, from a copy of `scripts/` inside a small
repository: the bumpers write the tree their script sits in.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent

MEMORY_MANIFEST = "crates/velesdb-memory/Cargo.toml"
TREE = {
    "Cargo.toml": '[workspace.package]\nversion = "8.2.0"\n\n[workspace.dependencies]\n'
    'velesdb-core = { path = "crates/velesdb-core", version = "8.2.0" }\n\n'
    '[workspace.dependencies.serde]\nversion = "1.0.0"\n',
    MEMORY_MANIFEST: '[package]\nname = "velesdb-memory"\nversion = "0.18.0"\n\n'
    "[target.'cfg(windows)'.dependencies.atomicwrites]\nversion = \"0.4.4\"\n",
    "server.json": json.dumps({"name": "velesdb-memory", "version": "0.18.0", "packages": [{"version": "0.18.0"}]}, indent=2) + "\n",
    "docs/GUIDE.md": "# Guide\n\nLast updated: 2026-12-01 · Applies to: velesdb-core 8.2.0\n",
    "sdks/typescript/package.json": json.dumps({"name": "@wiscale/velesdb-sdk", "version": "8.2.0"}, indent=2) + "\n",
    "docs/openapi.json": json.dumps({"openapi": "3.1.0", "info": {"title": "VelesDB", "version": "8.2.0"}}, indent=2) + "\n",
}

#: tool -> its command line, run from the root of the tree.
TOOLS = {
    "stamps": ["scripts/check-version-stamps.py", "--root", "."],
    "stamps --base": ["scripts/check-version-stamps.py", "--root", ".", "--base", "HEAD"],
    "sync": ["scripts/check-version-sync.py", "--root", "."],
    "freshness": ["scripts/check-doc-freshness.py", "--guard", "versions", "--root", "."],
    "bumper": ["scripts/bump_version.py", "8.3.0", "2026-12-18"],
    "memory bumper": ["scripts/bump_version.py", "--memory", "0.19.0", "2026-12-18"],
}

#: case -> (the file it breaks, its bytes, the tools that read that file). A
#: bumper reads its own train's manifest only; every other tool exits 0 on
#: a case it does not read, and no tool prints a traceback.
CASES = {
    "a tracked page that is not UTF-8": (
        "docs/BAD.md",
        b"# Bad\n\n\xff\xfe Applies to: velesdb-core 8.2.0\n",
        set(TOOLS),
    ),
    "a server.json that is not JSON": (
        "server.json",
        b"{ not json\n",
        {"stamps --base", "sync", "memory bumper"},
    ),
    "a workspace manifest whose version is banana": (
        "Cargo.toml",
        TREE["Cargo.toml"].replace('version = "8.2.0"\n\n', 'version = "banana"\n\n', 1).encode(),
        set(TOOLS) - {"memory bumper"},
    ),
    "a memory manifest whose version is banana": (
        MEMORY_MANIFEST,
        TREE[MEMORY_MANIFEST].replace("0.18.0", "banana").encode(),
        set(TOOLS) - {"bumper"},
    ),
}


#: case -> (the document, its text, the key the refusal names, the tools that
#: parse it). A JSON document in another shape than its reader expects (a
#: list or a string where an object is, a string where a list is) is one
#: named refusal too, never a traceback, and no bumper iterates a string
#: (review r14 L1; docs round 21 item 42).
SHAPES = {
    "a server.json that is a list": ("server.json", "[1, 2]\n", "the document", {"sync", "memory bumper"}),
    "a server.json whose packages is a string": (
        "server.json", json.dumps({"name": "velesdb-memory", "version": "0.18.0", "packages": "x"}, indent=2) + "\n", "packages", {"sync", "memory bumper"},
    ),
    "a package.json that is a string": ("sdks/typescript/package.json", '"x"\n', "the document", {"sync"}),
    "an OpenAPI document whose info is a list": ("docs/openapi.json", json.dumps({"openapi": "3.1.0", "info": [1]}) + "\n", "info", {"sync"}),
}


def tree(directory: str) -> Path:
    """A repository holding `TREE`, one commit, and a copy of the version tools."""
    root = Path(directory)
    shutil.copytree(SCRIPTS, root / "scripts", ignore=shutil.ignore_patterns("tests", "__pycache__", "*.pyc"))
    for rel, text in TREE.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text, encoding="utf-8")
    for args in (["init", "-q"], ["add", "-A"], ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "base"]):
        subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True)
    return root


def run(root: Path, tool: str) -> "subprocess.CompletedProcess[str]":
    env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
    return subprocess.run([sys.executable, *TOOLS[tool]], cwd=root, capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, timeout=300)


class BaselineTests(unittest.TestCase):
    def test_every_tool_reads_the_sound_tree(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            for tool in ("stamps", "stamps --base", "sync", "freshness"):
                with self.subTest(tool=tool):
                    done = run(root, tool)
                    self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


class OneBoundaryTests(unittest.TestCase):
    """Every case, through every tool: a named refusal where the tool reads the file, never a traceback."""

    def test_each_case_through_each_tool(self):
        for case, (rel, data, readers) in CASES.items():
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                for tool in TOOLS:
                    subprocess.run(["git", "-C", str(root), "checkout", "-q", "--", "."], check=True)
                    (root / rel).write_bytes(data)
                    subprocess.run(["git", "-C", str(root), "add", "-A"], check=True)
                    done = run(root, tool)
                    with self.subTest(case=case, tool=tool):
                        self.assertNotIn("Traceback", done.stderr)
                        if tool in readers:
                            self.assertEqual(done.returncode, 1, done.stderr)
                            self.assertIn("cannot read", done.stderr)
                            self.assertIn(rel, done.stderr)
                            written = subprocess.run(["git", "-C", str(root), "diff", "--name-only"], capture_output=True, text=True, check=True).stdout
                            self.assertEqual(written, "", "a refused release writes nothing")
                        else:
                            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


class MissingManifestTests(unittest.TestCase):
    """A manifest that is missing, or a directory in its place, is a named
    error in every tool that reads it, never a silent pass (review r14 L4;
    docs round 21 item 45)."""

    def test_each_manifest_missing_or_a_directory(self):
        for rel in ("Cargo.toml", MEMORY_MANIFEST):
            for form in ("missing", "a directory"):
                with tempfile.TemporaryDirectory() as directory:
                    root = tree(directory)
                    (root / rel).unlink()
                    if form == "a directory":
                        (root / rel).mkdir()
                    for tool in ("stamps", "stamps --base", "sync", "freshness"):
                        done = run(root, tool)
                        with self.subTest(manifest=rel, form=form, tool=tool):
                            self.assertNotIn("Traceback", done.stderr + done.stdout)
                            self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                            self.assertIn(f"cannot read {Path(directory) / rel}: it is {form}", done.stderr)


class MessageTests(unittest.TestCase):
    """A refusal reads as one sentence: "cannot read" names a file, never a finding."""

    def test_a_rule_that_cannot_apply_is_not_a_file_that_cannot_be_read(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            # The sync check reads a workspace manifest without the path-dependency
            # pin it holds; the bumper, one without the workspace's table.
            manifests = {"sync": '[workspace.package]\nversion = "8.2.0"\n', "bumper": '[package]\nname = "x"\nversion = "8.2.0"\n'}
            said = {"sync": "check-version-sync: No velesdb-core path-dep version pin in ",
                    "bumper": "bump_version: cannot read "}
            for tool, start in said.items():
                (root / "Cargo.toml").write_text(manifests[tool], encoding="utf-8")
                done = run(root, tool)
                with self.subTest(tool=tool):
                    self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                    self.assertIn(start, done.stderr)
                    if tool == "bumper":
                        self.assertIn("Cargo.toml: has no [workspace.package] section", done.stderr)
                    self.assertNotRegex(done.stderr, r"cannot read (No|Could|Missing|Unknown)")


class MissTests(unittest.TestCase):
    """A target whose pattern matches nothing (MISS) refuses the release
    before its first write: a refused release writes nothing (review r14
    nit e; docs round 21 item 46)."""

    def test_a_miss_writes_nothing(self):
        for tool, rel in (("bumper", "ROADMAP.md"), ("memory bumper", "crates/velesdb-memory/README.md")):
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                (root / rel).write_text("# A page that names no version\n", encoding="utf-8")
                done = run(root, tool)
                with self.subTest(tool=tool):
                    self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                    self.assertIn(f"MISS {rel}", done.stdout)
                    self.assertIn("nothing written", done.stdout)
                    status = subprocess.run(["git", "-C", str(root), "status", "--porcelain"], capture_output=True, text=True, check=True).stdout
                    self.assertEqual(status.split(), ["??", rel], status)


class ShapeTests(unittest.TestCase):
    """A JSON document in another shape: refused by its path and key where it is parsed, never a traceback."""

    def test_each_shape_through_each_tool(self):
        for case, (rel, text, key, readers) in SHAPES.items():
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                for tool in TOOLS:
                    subprocess.run(["git", "-C", str(root), "checkout", "-q", "--", "."], check=True)
                    (root / rel).write_text(text, encoding="utf-8")
                    done = run(root, tool)
                    with self.subTest(case=case, tool=tool):
                        self.assertNotIn("Traceback", done.stderr + done.stdout)
                        if tool in readers:
                            self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                            self.assertIn(f"cannot read {rel}", done.stderr.replace(str(root) + os.sep, "").replace("\\", "/"))
                            self.assertIn(key, done.stderr)
                            written = subprocess.run(["git", "-C", str(root), "diff", "--name-only"], capture_output=True, text=True, check=True).stdout
                            self.assertEqual(written.split(), [rel], "a refused release writes nothing")


class NestingTests(unittest.TestCase):
    """A JSON document nested deeper than the parser recurses is refused by
    its path at the JSON boundary, never a traceback (review r15 nit;
    docs round 23 item 49)."""

    def test_a_document_nested_too_deep_is_one_named_refusal(self):
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory)
            for tool in ("stamps --base", "sync", "memory bumper"):
                subprocess.run(["git", "-C", str(root), "checkout", "-q", "--", "."], check=True)
                (root / "server.json").write_text("[" * 100_000 + "]" * 100_000 + "\n", encoding="utf-8")
                done = run(root, tool)
                with self.subTest(tool=tool):
                    self.assertNotIn("Traceback", done.stdout + done.stderr)
                    self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                    self.assertIn("cannot read server.json: is nested too deep", done.stderr.replace(str(root) + os.sep, ""))

    def test_a_manifest_nested_too_deep_is_one_named_refusal(self):
        """The same at the TOML boundary, for each manifest and every tool
        that reads it (review r16 N2)."""
        deep = "deep = " + "[" * 100_000 + "]" * 100_000 + "\n"
        readers = {"Cargo.toml": set(TOOLS) - {"memory bumper"} | {"release check"},
                   MEMORY_MANIFEST: set(TOOLS) - {"bumper"} | {"memory release check"}}
        for rel, tools in readers.items():
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                head = subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True, text=True, check=True).stdout.strip()
                (root / "tags.txt").write_text(f"{head}\trefs/tags/v8.2.0\n{head}\trefs/tags/velesdb-memory-v0.18.0\n", encoding="utf-8")
                for tool in sorted(tools):
                    subprocess.run(["git", "-C", str(root), "checkout", "-q", "--", "."], check=True)
                    (root / rel).write_text(deep + TREE[rel], encoding="utf-8")
                    done = run_any(root, tool)
                    said = (done.stdout + done.stderr).replace(str(root) + os.sep, "")
                    with self.subTest(manifest=rel, tool=tool):
                        self.assertNotIn("Traceback", said)
                        self.assertEqual(done.returncode, 1, said)
                        self.assertIn(f"cannot read {Path(rel)}: is nested too deep", said)


#: release check -> its command line: the train's own version, its tag on HEAD.
RELEASE = {
    "release check": ["scripts/check-release-version.py", "--train", "workspace", "--version", "8.2.0", "--tags-file", "tags.txt", "--root", "."],
    "memory release check": ["scripts/check-release-version.py", "--train", "memory", "--version", "0.18.0", "--tags-file", "tags.txt", "--root", "."],
}

#: case -> (the manifest, its text, the reason it is refused, the tools that
#: read it). Each train's version is its manifest's table's own key --
#: `[workspace.package]` for the workspace, `[package]` for the memory crate
#: -- never the first `version = "..."` line of the file, which in the memory
#: manifest is a dependency's (review r15 L1; docs round 23 item 48).
TABLES = {
    "a memory manifest that inherits the workspace version": (
        MEMORY_MANIFEST,
        TREE[MEMORY_MANIFEST].replace('version = "0.18.0"', "version.workspace = true"),
        "inherits the workspace version",
        set(TOOLS) - {"bumper"} | {"memory release check"},
    ),
    "a memory manifest without its version line": (
        MEMORY_MANIFEST,
        TREE[MEMORY_MANIFEST].replace('version = "0.18.0"\n', ""),
        "declares no version",
        set(TOOLS) - {"bumper"} | {"memory release check"},
    ),
    # The workspace's table is what members inherit from: its refusal says
    # so, not that a train needs its own (review r16 N5).
    "a workspace manifest whose version inherits": (
        "Cargo.toml",
        TREE["Cargo.toml"].replace('version = "8.2.0"\n\n', "version.workspace = true\n\n", 1),
        "declares `version.workspace = true` in [workspace.package], the table every member "
        "inherits from: the workspace's own version is written there, as `version = \"X.Y.Z\"`",
        set(TOOLS) - {"memory bumper"} | {"release check"},
    ),
    "a workspace manifest without its version line": (
        "Cargo.toml",
        TREE["Cargo.toml"].replace('version = "8.2.0"\n\n', "\n", 1),
        "declares no version",
        set(TOOLS) - {"memory bumper"} | {"release check"},
    ),
}


def run_any(root: Path, tool: str) -> "subprocess.CompletedProcess[str]":
    """`tool` of `TOOLS` or `RELEASE`, its output in one string."""
    env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
    command = [sys.executable, *{**TOOLS, **RELEASE}[tool]]
    return subprocess.run(command, cwd=root, capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, timeout=300)


class ManifestTableTests(unittest.TestCase):
    """The version of each train is read from its manifest's table, by every
    tool the same way; a release writes that key and no dependency line."""

    def test_each_table_case_through_each_tool(self):
        for case, (rel, text, reason, readers) in TABLES.items():
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                head = subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True, text=True, check=True).stdout.strip()
                (root / "tags.txt").write_text(f"{head}\trefs/tags/v8.2.0\n{head}\trefs/tags/velesdb-memory-v0.18.0\n", encoding="utf-8")
                for tool in readers:
                    subprocess.run(["git", "-C", str(root), "checkout", "-q", "--", "."], check=True)
                    (root / rel).write_text(text, encoding="utf-8")
                    done = run_any(root, tool)
                    with self.subTest(case=case, tool=tool):
                        said = done.stdout + done.stderr
                        self.assertNotIn("Traceback", said)
                        self.assertEqual(done.returncode, 1, said)
                        self.assertIn(f"cannot read {Path(rel)}: {reason}", said.replace(str(root) + os.sep, ""))
                        written = subprocess.run(["git", "-C", str(root), "diff", "--name-only"], capture_output=True, text=True, check=True).stdout
                        self.assertEqual(written.split(), [rel], "a refused release writes nothing")

    def test_a_release_moves_the_train_s_version_and_no_dependency_line(self):
        """Each manifest also with a dependency table above the train's own
        table: TOML orders tables freely, and the first `version` line of the
        file is then a dependency's."""
        moved = {
            "bumper": ("Cargo.toml", 'version = "8.2.0"', 'version = "8.3.0"'),
            "memory bumper": (MEMORY_MANIFEST, 'version = "0.18.0"', 'version = "0.19.0"'),
        }
        above = {"Cargo.toml": '[workspace.dependencies.anyhow]\nversion = "1.0.0"\n\n',
                 MEMORY_MANIFEST: '[dependencies.libc]\nversion = "0.2.186"\n\n'}
        for tool, (rel, before, after) in moved.items():
            for layout in ("table first", "a dependency first"):
                with tempfile.TemporaryDirectory() as directory:
                    root = tree(directory)
                    text = TREE[rel] if layout == "table first" else above[rel] + TREE[rel]
                    (root / rel).write_text(text, encoding="utf-8")
                    done = run(root, tool)
                    with self.subTest(tool=tool, layout=layout):
                        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
                        # The workspace's path-dependency pin moves with it, by design.
                        self.assertEqual((root / rel).read_text(encoding="utf-8"), text.replace(before, after))

    def test_a_version_line_inside_a_string_is_not_the_version(self):
        """A multi-line string of the train's table can hold a line reading
        `version = "<current>"` above the key (review r16 N1). The bumper
        writes where a probe written there reads back as the table's
        version, and refuses when no line does, writing nothing."""
        description = 'description = """\nversion = "0.18.0"\n"""\n'
        manifest = TREE[MEMORY_MANIFEST].replace('name = "velesdb-memory"\n', 'name = "velesdb-memory"\n' + description)
        literal = manifest.replace('\nversion = "0.18.0"\n\n', "\nversion = '0.18.0'\n\n")
        refusal = f"cannot read {Path(MEMORY_MANIFEST)}: its version is not a `version = \"X.Y.Z\"` line of [package]: a bumper cannot write it"
        cases = {
            "the key below the string": (manifest, 0, manifest.replace('version = "0.18.0"\n\n', 'version = "0.19.0"\n\n')),
            "a key written as a literal string": (literal, 1, literal),
        }
        for case, (text, code, written) in cases.items():
            with tempfile.TemporaryDirectory() as directory:
                root = tree(directory)
                (root / MEMORY_MANIFEST).write_text(text, encoding="utf-8")
                done = run(root, "memory bumper")
                said = (done.stdout + done.stderr).replace(str(root) + os.sep, "")
                with self.subTest(case=case):
                    self.assertNotIn("Traceback", said)
                    self.assertEqual(done.returncode, code, said)
                    self.assertEqual((root / MEMORY_MANIFEST).read_text(encoding="utf-8"), written)
                    if code:
                        self.assertIn(refusal, said)


if __name__ == "__main__":
    unittest.main()
