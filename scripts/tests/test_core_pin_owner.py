"""One owner of the root manifest's core pin (review r17 L1, nits 1-2; docs round 25 items 56 and 57).

Round 24 read and wrote the pin of the workspace's own path dependency,
`velesdb-core = { path = "crates/velesdb-core", version = "X.Y.Z" }`, as
TOML (`doc_sources.core_pin`). But the sync check's target for it made the
root manifest a page of the registry, so the release swept it with the
guard's `cargo-pin-core` regex after `bump_cargo_workspace` had written the
pin: a comment quoting the pin, a sibling crate's pin and a multi-line
string quoting it moved, the pin was written twice and counted twice. And
the sync check and the bumper read a pin written another way differently.

The rule: `core_pin` is the one reader and writer of that pin. No doc claim
reads a manifest; the sync check, the docs freshness guard and the bumper
read the pin through `core_pin`, and refuse the same pin forms by name.

Each tool runs as a process, in the small repository of
`test_one_error_boundary`.
"""

from __future__ import annotations

import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts.tests import test_one_error_boundary as boundary

PIN = 'velesdb-core = { path = "crates/velesdb-core", version = "8.2.0" }'
#: The root manifest with the three forms the review moved on a release: a
#: multi-line string quoting the pin, a comment quoting it, a sibling crate's
#: path pin. None of them is the pin.
MANIFEST = (
    '[workspace.package]\nversion = "8.2.0"\n\n'
    f'[workspace.metadata.notes]\ntext = """\n{PIN}\n"""\n\n'
    "[workspace.dependencies]\n"
    f"# pinned: {PIN}\n"
    'velesdb-server = { path = "crates/velesdb-server", version = "8.2.0" }\n'
    f"{PIN}\n"
)


def released(manifest: str) -> str:
    """`manifest` as a workspace release to 8.3.0 writes it: its version and its pin, nothing else."""
    lines = manifest.split("\n")
    lines[1] = 'version = "8.3.0"'
    lines[-2] = PIN.replace("8.2.0", "8.3.0")
    return "\n".join(lines)


def with_manifest(directory: str, manifest: str) -> Path:
    """The repository of `test_one_error_boundary`, its root manifest `manifest`, committed."""
    root = boundary.tree(directory)
    (root / "Cargo.toml").write_text(manifest, encoding="utf-8")
    subprocess.run(["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qam", "manifest"],
                   check=True, capture_output=True)
    return root


class OneWriterTests(unittest.TestCase):
    """A workspace release writes the pin once, through `core_pin`, and nothing that only quotes it."""

    def test_the_release_moves_the_version_and_the_pin_only(self):
        with tempfile.TemporaryDirectory() as directory:
            root = with_manifest(directory, MANIFEST)
            done = boundary.run(root, "bumper")
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertEqual((root / "Cargo.toml").read_text(encoding="utf-8"), released(MANIFEST))

    def test_the_release_counts_each_place_once(self):
        with tempfile.TemporaryDirectory() as directory:
            done = boundary.run(with_manifest(directory, MANIFEST), "bumper")
        self.assertIn("Cargo.toml [workspace.package] + dep pins: 2 change(s)", done.stdout)
        self.assertNotRegex(done.stdout, r"(?m)^\s+\w+\s+Cargo\.toml \[", "the root manifest is no swept page")
        targets = sum(int(n) for n in re.findall(r"(?m)^\s+OK\s+\S+ \[\w+\]: (\d+)$", done.stdout))
        self.assertIn(f"Bumped {2 + targets} location(s) to 8.3.0.", done.stdout)


class OneReaderTests(unittest.TestCase):
    """The sync check, the docs freshness guard and the stamp guard read the pin, and only the pin."""

    def test_a_line_quoting_an_old_pin_is_no_finding(self):
        quoted = MANIFEST.replace(f"# pinned: {PIN}", "# pinned: " + PIN.replace("8.2.0", "8.1.0"))
        quoted = quoted.replace('server", version = "8.2.0"', 'server", version = "8.1.0"')
        with tempfile.TemporaryDirectory() as directory:
            root = with_manifest(directory, quoted)
            for tool in ("sync", "freshness", "stamps", "stamps --base"):
                done = boundary.run(root, tool)
                with self.subTest(tool=tool):
                    self.assertEqual(done.returncode, 0, done.stdout + done.stderr)

    def test_a_stale_pin_is_one_finding_of_the_sync_check_and_the_freshness_guard(self):
        stale = MANIFEST[: MANIFEST.rindex(PIN)] + PIN.replace("8.2.0", "8.1.0") + "\n"
        #: tool -> how it names the pin, on line 12: every line naming 8.1.0 names it.
        named = {"sync": "Cargo.toml [cargo_dep_pin]", "freshness": "Cargo.toml:12: the velesdb-core pin of [workspace.dependencies] says 8.1.0"}
        with tempfile.TemporaryDirectory() as directory:
            root = with_manifest(directory, stale)
            for tool, name in named.items():
                done = boundary.run(root, tool)
                out = done.stdout + done.stderr
                with self.subTest(tool=tool):
                    self.assertEqual(done.returncode, 1, out)
                    found = [line for line in out.splitlines() if "8.1.0" in line]
                    self.assertTrue(found, out)
                    self.assertEqual([line for line in found if name not in line], [], out)


#: pin form -> the root manifest's pin line written that way. Each is refused
#: by name by every tool that reads the pin, before the release writes.
FORMS = {
    "a literal string": ("velesdb-core = { path = \"crates/velesdb-core\", version = '8.2.0' }", "is not a `version = \"X.Y.Z\"`"),
    "a bare version": ('velesdb-core = "8.2.0"', "pins velesdb-core as '8.2.0'"),
    "an exact requirement": ('velesdb-core = { path = "crates/velesdb-core", version = "=8.2.0" }', "pin '=8.2.0' is no exact version"),
    "a caret requirement": ('velesdb-core = { path = "crates/velesdb-core", version = "^8.2" }', "pin '^8.2' is no exact version"),
    "a partial version": ('velesdb-core = { path = "crates/velesdb-core", version = "8.2" }', "pin '8.2' is no exact version"),
}


class PinFormTests(unittest.TestCase):
    """The sync check, the docs freshness guard and the bumper agree on every pin form: through `core_pin`."""

    def test_each_form_is_refused_by_name_by_every_reader(self):
        for form, (line, why) in FORMS.items():
            with tempfile.TemporaryDirectory() as directory:
                root = with_manifest(directory, MANIFEST.replace(f"\n{PIN}\n", f"\n{line}\n"))
                for tool in ("sync", "freshness", "bumper"):
                    done = boundary.run(root, tool)
                    with self.subTest(form=form, tool=tool):
                        self.assertNotIn("Traceback", done.stderr)
                        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                        self.assertIn(f"cannot read {root / 'Cargo.toml'}: ", done.stderr)
                        self.assertIn(why, done.stderr)
                        written = subprocess.run(["git", "-C", str(root), "status", "--porcelain"], capture_output=True, text=True, check=True).stdout
                        self.assertEqual(written, "", "a refused release writes nothing")

    def test_a_table_of_its_own_is_read_and_written(self):
        manifest = MANIFEST.replace(f"\n{PIN}\n", '\n\n[workspace.dependencies.velesdb-core]\npath = "crates/velesdb-core"\nversion = "8.2.0"\n')
        with tempfile.TemporaryDirectory() as directory:
            root = with_manifest(directory, manifest)
            for tool in ("sync", "freshness", "bumper"):
                done = boundary.run(root, tool)
                with self.subTest(tool=tool):
                    self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            text = (root / "Cargo.toml").read_text(encoding="utf-8")
        self.assertTrue(text.endswith('path = "crates/velesdb-core"\nversion = "8.3.0"\n'), text)
        self.assertEqual(text.count("8.3.0"), 2, text)


if __name__ == "__main__":
    unittest.main()
