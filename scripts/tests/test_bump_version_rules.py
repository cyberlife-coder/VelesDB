"""What each rewrite rule of scripts/bump_version.py does, and what a run prints.

A characterisation, written before `bump_file` (one branch per format, 27 of
them) and `main` were split: the release depends on every rule, and the only
run that exercises all of them is a release. Each rule is given a page that
holds what it must move, what it must leave (the second occurrence of a rule
that moves the first only, the same shape under another name), and the result
is compared whole — text and count — with what the script wrote before the
split.

A key `<format>#<note>` is a second page for the same format.
"""

from __future__ import annotations

import contextlib
import datetime
import importlib.util
import io
import sys
import tempfile
import types
import unittest
from pathlib import Path
from typing import NamedTuple

SCRIPTS = Path(__file__).resolve().parent.parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))


def _load() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("bump_version", SCRIPTS / "bump_version.py")
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load bump_version.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


bump = _load()

VERSION = "9.8.7"
DATE = datetime.date(2027, 2, 3)


class Case(NamedTuple):
    count: int
    before: str
    after: str


CASES = {
    'toml': Case(
        1,
        '[project]\nname = "x"\nversion = "1.2.3"\n\n[tool.other]\nversion = "1.2.3"\n',
        '[project]\nname = "x"\nversion = "9.8.7"\n\n[tool.other]\nversion = "1.2.3"\n',
    ),
    # The memory crate's own `[package]` version, wherever its table stands:
    # a dependency's `version` line above it is left alone.
    'memory_manifest': Case(
        1,
        '[dependencies.libc]\nversion = "1.2.3"\n\n[package]\nname = "velesdb-memory"\nversion = "1.2.3"\n',
        '[dependencies.libc]\nversion = "1.2.3"\n\n[package]\nname = "velesdb-memory"\nversion = "9.8.7"\n',
    ),
    'json': Case(
        1,
        '{\n  "name": "x",\n  "version": "1.2.3",\n  "nested": {"version": "1.2.3"}\n}\n',
        '{\n  "name": "x",\n  "version": "9.8.7",\n  "nested": {"version": "1.2.3"}\n}\n',
    ),
    'npm_lock': Case(
        2,
        (
            '{\n'
            '  "name": "x",\n'
            '  "version": "1.2.3",\n'
            '  "packages": {\n'
            '    "": {\n'
            '      "name": "x",\n'
            '      "version": "1.2.3"\n'
            '    },\n'
            '    "node_modules/@wiscale/y": {\n'
            '      "version": "1.2.3"\n'
            '    }\n'
            '  }\n'
            '}\n'
        ),
        (
            '{\n'
            '  "name": "x",\n'
            '  "version": "9.8.7",\n'
            '  "packages": {\n'
            '    "": {\n'
            '      "name": "x",\n'
            '      "version": "9.8.7"\n'
            '    },\n'
            '    "node_modules/@wiscale/y": {\n'
            '      "version": "1.2.3"\n'
            '    }\n'
            '  }\n'
            '}\n'
        ),
    ),
    'doc_health_snippet': Case(
        2,
        '{"status": "ok", "version": "1.2.3"}\n{"ready": true, "version":"1.2.3"}\nversion 1.2.3\n',
        '{"status": "ok", "version": "9.8.7"}\n{"ready": true, "version":"9.8.7"}\nversion 1.2.3\n',
    ),
    # Every line in a stamp's shape is a stamp (r8 M1): the five label,
    # header, banner and title rules rewrite every current match.
    'md_version_label': Case(
        2,
        '**VelesDB version:** 1.2.3\n**VelesDB version:** 1.2.3\n**Grammar version:** 1.2.3\n',
        '**VelesDB version:** 9.8.7\n**VelesDB version:** 9.8.7\n**Grammar version:** 1.2.3\n',
    ),
    'py_init_version': Case(
        1,
        '__version__ = "1.2.3"\n__version__ = "1.2.3"\nversion = "1.2.3"\n',
        '__version__ = "9.8.7"\n__version__ = "1.2.3"\nversion = "1.2.3"\n',
    ),
    'wasm_cdn_url': Case(
        2,
        'https://unpkg.com/@wiscale/velesdb-wasm@1.2.3/velesdb_wasm.js\nhttps://cdn/@wiscale/velesdb-wasm@1.2.3/x.js\n@wiscale/other@1.2.3/\n',
        'https://unpkg.com/@wiscale/velesdb-wasm@9.8.7/velesdb_wasm.js\nhttps://cdn/@wiscale/velesdb-wasm@9.8.7/x.js\n@wiscale/other@1.2.3/\n',
    ),
    'doc_toml_header': Case(2, '# Version: 1.2.3\n# Version: 1.2.3\nVersion: 1.2.3\n', '# Version: 9.8.7\n# Version: 9.8.7\nVersion: 1.2.3\n'),
    'dockerfile_label': Case(
        2,
        'FROM a AS b\nLABEL version="1.2.3"\nFROM c\nLABEL version="old-label"\nLABEL maintainer="1.2.3"\n',
        'FROM a AS b\nLABEL version="9.8.7"\nFROM c\nLABEL version="9.8.7"\nLABEL maintainer="1.2.3"\n',
    ),
    'doc_guide_version_header': Case(2, '*Version 1.2.3 — guide*\n*Version 1.2.3*\n', '*Version 9.8.7 — guide*\n*Version 9.8.7*\n'),
    # A "Stable since vX" banner names a floor, which is history, not a stamp
    # (docs/guides/AGENT_MEMORY.md): only the `*Version X` shape is owned.
    'doc_guide_version_header#stable': Case(
        0,
        '*Stable since v 1.2.3 — guide*\n*Stable since v1.2.3*\ntext Version 1.2.3\n',
        '*Stable since v 1.2.3 — guide*\n*Stable since v1.2.3*\ntext Version 1.2.3\n',
    ),
    'md_title_version': Case(
        1,
        '\ufeff# Architecture Diagrams — v1.2.3\n## Section - v1.2.3\nplain — v1.2.3\n## 7. Map (historical — v1.2.3)\n',
        '\ufeff# Architecture Diagrams — v9.8.7\n## Section - v1.2.3\nplain — v1.2.3\n## 7. Map (historical — v1.2.3)\n',
    ),
    'roadmap_current': Case(
        1,
        (
            '> **Last updated:** 2026-10-30 — covers v1.2.3 (current) — the release; the packages published before it are a and b. More.\n'
            'covers v1.2.3 (current)\n'
        ),
        '> **Last updated:** 2026-10-30 — covers v9.8.7 (current) — the release. More.\ncovers v1.2.3 (current)\n',
    ),
    'ts_sdk_banner': Case(2, '**v1.2.3**\n**v1.2.3**\ntext **v1.2.3**\n', '**v9.8.7**\n**v9.8.7**\ntext **v1.2.3**\n'),
    'cargo_pin': Case(
        3,
        'cargo install velesdb-cli@1.2.3\ncargo add velesdb-core@1.2.3 velesdb-server@1.2.3\ncargo add velesdb-memory@1.2.3\n',
        'cargo install velesdb-cli@9.8.7\ncargo add velesdb-core@9.8.7 velesdb-server@9.8.7\ncargo add velesdb-memory@1.2.3\n',
    ),
    'cargo_lock_core': Case(
        1,
        '[[package]]\nname = "velesdb-core"\nversion = "1.2.3"\n\n[[package]]\nname = "velesdb-memory"\nversion = "1.2.3"\n',
        '[[package]]\nname = "velesdb-core"\nversion = "9.8.7"\n\n[[package]]\nname = "velesdb-memory"\nversion = "1.2.3"\n',
    ),
    'pip_common_floor': Case(
        1,
        'dependencies = [\n    "velesdb-common>=1.2.3",\n    "velesdb>=1.2.3",\n]\n',
        'dependencies = [\n    "velesdb-common>=9.8.7",\n    "velesdb>=1.2.3",\n]\n',
    ),
    'cargo_dep_pin': Case(
        3,
        (
            'velesdb-core = "1.2.3"\n'
            'velesdb-server = { version = "1.2.3", features = ["x"] }\n'
            'tauri-plugin-velesdb = "1.2.3"\n'
            'velesdb-memory = "1.2.3"\n'
            'serde = "1.2.3"\n'
        ),
        (
            'velesdb-core = "9.8.7"\n'
            'velesdb-server = { version = "9.8.7", features = ["x"] }\n'
            'tauri-plugin-velesdb = "9.8.7"\n'
            'velesdb-memory = "1.2.3"\n'
            'serde = "1.2.3"\n'
        ),
    ),
    # The install reader's image pins: a pull or a run in code, by the
    # image's exact name; a marked line and a name in prose are left.
    'ghcr_image': Case(
        2,
        '```bash\ndocker pull ghcr.io/cyberlife-coder/velesdb:1.2.3\ndocker run -d \\\n  ghcr.io/cyberlife-coder/velesdb:1.2.3\n```\n'
        '`docker pull ghcr.io/cyberlife-coder/velesdb:0.9.0` <!-- veles:history -->\nghcr.io/cyberlife-coder/velesdb:1.2.3 in prose\n'
        '`docker pull ghcr.io/other/velesdb:1.2.3`\n',
        '```bash\ndocker pull ghcr.io/cyberlife-coder/velesdb:9.8.7\ndocker run -d \\\n  ghcr.io/cyberlife-coder/velesdb:9.8.7\n```\n'
        '`docker pull ghcr.io/cyberlife-coder/velesdb:0.9.0` <!-- veles:history -->\nghcr.io/cyberlife-coder/velesdb:1.2.3 in prose\n'
        '`docker pull ghcr.io/other/velesdb:1.2.3`\n',
    ),
    'fastapi_app_version': Case(
        1,
        'app = FastAPI(title="x", version="1.2.3")\nother(version="1.2.3")\n',
        'app = FastAPI(title="x", version="9.8.7")\nother(version="1.2.3")\n',
    ),
    'deb_release_tag': Case(
        3,
        'wget https://github.com/cyberlife-coder/VelesDB/releases/download/v1.2.3/velesdb-1.2.3-amd64.deb\n'
        'dpkg -i velesdb-1.2.3-amd64.deb\nvelesdb-1.2.3-arm64.deb\nhttps://github.com/o/r/releases/download/v1.2.3/\n',
        'wget https://github.com/cyberlife-coder/VelesDB/releases/download/v9.8.7/velesdb-9.8.7-amd64.deb\n'
        'dpkg -i velesdb-9.8.7-amd64.deb\nvelesdb-1.2.3-arm64.deb\nhttps://github.com/o/r/releases/download/v1.2.3/\n',
    ),
    'applies_to_stamp': Case(
        2,
        'Last updated: 2026-01-01 · Applies to: velesdb-core 1.2.3\nApplies to:  velesdb-core  1.2.3 (part two)\nApplies to: velesdb-memory 1.2.3\n',
        'Last updated: 2026-01-01 · Applies to: velesdb-core 9.8.7\nApplies to:  velesdb-core  9.8.7 (part two)\nApplies to: velesdb-memory 1.2.3\n',
    ),
    'crate_footer_stamp': Case(
        1,
        '`fixture v1.2.3` · Last updated: 2026-01-01\n`other v1.2.3`\n',
        '`fixture v9.8.7` · Last updated: 2026-01-01\n`other v1.2.3`\n',
    ),
    'workspace_stamp': Case(
        3,
        '> **Last updated:** 2026-01-01 — applies to v1.x (workspace 1.2.3).\nSince workspace 0.9.0 the layout changed.\n',
        '> **Last updated:** 2026-01-01 — applies to v9.x (workspace 9.8.7).\nSince workspace 9.8.7 the layout changed.\n',
    ),
    'published_packages_core': Case(
        2,
        'The published v1.2.3 packages are on crates.io.\nIt was first published v0.9.0 packages ago.\n',
        'The published v9.8.7 packages are on crates.io.\nIt was first published v9.8.7 packages ago.\n',
    ),
    'prose_core_version': Case(
        1,
        'This page describes velesdb-core 1.2.3.\nIntroduced in velesdb-core 0.9.0.\n',
        'This page describes velesdb-core 9.8.7.\nIntroduced in velesdb-core 0.9.0.\n',
    ),
    'install_command_core': Case(
        3,
        '```bash\npip install velesdb==1.2.3\n\ndocker pull ghcr.io/cyberlife-coder/velesdb:1.2.3\n\n'
        'cargo install velesdb-cli --version 1.2.3\n\npip install velesdb-memory==1.2.3\n```\n\n'
        'Since 0.9.0, `pip install velesdb==0.9.0` works. <!-- veles:history -->\n\npip install velesdb==1.2.3 in prose.\n',
        '```bash\npip install velesdb==9.8.7\n\ndocker pull ghcr.io/cyberlife-coder/velesdb:9.8.7\n\n'
        'cargo install velesdb-cli --version 9.8.7\n\npip install velesdb-memory==1.2.3\n```\n\n'
        'Since 0.9.0, `pip install velesdb==0.9.0` works. <!-- veles:history -->\n\npip install velesdb==1.2.3 in prose.\n',
    ),
    # Every copy of the header is the shape's span: a stale second one moves
    # and is dated like the first.
    'doc_last_updated_version': Case(
        2,
        'Last updated: 2026-01-01 (v1.2.3 + notes; velesdb-memory 0.1.0)\nLast updated: 2026-01-01 (v1.2.3)\n',
        'Last updated: 2027-02-03 (v9.8.7 + notes; velesdb-memory 0.1.0)\nLast updated: 2027-02-03 (v9.8.7)\n',
    ),
    'doc_last_updated_version#velesdb': Case(
        1,
        '**Last Updated**: May 1, 2026 — VelesDB v1.2.3 (v0.0.1 notes)\n',
        '**Last Updated**: February 3, 2027 — VelesDB v9.8.7 (v0.0.1 notes)\n',
    ),
    'doc_last_updated_version#none': Case(0, 'No stamp here, v1.2.3.\n', 'No stamp here, v1.2.3.\n'),
    # The memory train: each format check-version-sync.py reads among its
    # MEMORY_TARGETS, and the memory claims of the sweep.
    'mcp_server_json': Case(
        2,
        '{\n  "version": "1.2.3",\n  "packages": [\n    {\n      "identifier": "velesdb-memory",\n      "version": "1.2.3"\n    }\n  ]\n}\n',
        '{\n  "version": "9.8.7",\n  "packages": [\n    {\n      "identifier": "velesdb-memory",\n      "version": "9.8.7"\n    }\n  ]\n}\n',
    ),
    'npm_lock_pkg': Case(
        1,
        '{\n  "version": "1.2.3",\n  "packages": {\n    "": {\n      "version": "1.2.3"\n    },\n    "node_modules/x": {\n      "version": "1.2.3"\n    }\n  }\n}\n',
        '{\n  "version": "1.2.3",\n  "packages": {\n    "": {\n      "version": "9.8.7"\n    },\n    "node_modules/x": {\n      "version": "1.2.3"\n    }\n  }\n}\n',
    ),
    'node_readme_stamp': Case(
        2,
        '`velesdb-node v1.2.3` (npm `@wiscale/velesdb-memory-node@1.2.3`) · Applies to: velesdb-core 4.5.6\n`velesdb-nodes v1.2.3`\n',
        '`velesdb-node v9.8.7` (npm `@wiscale/velesdb-memory-node@9.8.7`) · Applies to: velesdb-core 4.5.6\n`velesdb-nodes v1.2.3`\n',
    ),
    'doc_last_updated_memory_version': Case(
        1,
        'Last updated: 2026-01-01 (v4.5.6; velesdb-memory 1.2.3)\nvelesdb-memory 1.2.3 shipped it.\n',
        'Last updated: 2027-02-03 (v4.5.6; velesdb-memory 9.8.7)\nvelesdb-memory 1.2.3 shipped it.\n',
    ),
    'cargo_lock_memory': Case(
        1,
        '[[package]]\nname = "velesdb-memory"\nversion = "1.2.3"\n\n[[package]]\nname = "velesdb-node"\nversion = "1.2.3"\n',
        '[[package]]\nname = "velesdb-memory"\nversion = "9.8.7"\n\n[[package]]\nname = "velesdb-node"\nversion = "1.2.3"\n',
    ),
    'cargo_lock_node': Case(
        1,
        '[[package]]\nname = "velesdb-memory"\nversion = "1.2.3"\n\n[[package]]\nname = "velesdb-node"\nversion = "1.2.3"\n',
        '[[package]]\nname = "velesdb-memory"\nversion = "1.2.3"\n\n[[package]]\nname = "velesdb-node"\nversion = "9.8.7"\n',
    ),
    'memory_cadence': Case(
        1,
        '| **`velesdb-memory`** | MCP server | Independent `0.x` cadence (currently 1.2.3). Depends on 1.2.3. |\n',
        '| **`velesdb-memory`** | MCP server | Independent `0.x` cadence (currently 9.8.7). Depends on 1.2.3. |\n',
    ),
    'roadmap_memory_line': Case(
        1,
        '`velesdb-memory` (1.2.3) versions and releases on its own 0.x cadence.\nIt was `velesdb-memory` (1.2.3) once.\n',
        '`velesdb-memory` (9.8.7) versions and releases on its own 0.x cadence.\nIt was `velesdb-memory` (1.2.3) once.\n',
    ),
    'release_memory_cadence': Case(
        1,
        '| **crates.io (tag)** | velesdb-memory (1.2.3 cadence, via `release-memory.yml`) |\nvelesdb-memory (1.2.3 cadence, via x)\n',
        '| **crates.io (tag)** | velesdb-memory (9.8.7 cadence, via `release-memory.yml`) |\nvelesdb-memory (1.2.3 cadence, via x)\n',
    ),
    'applies_to_memory_stamp': Case(
        2,
        'Applies to: velesdb-memory 1.2.3\nApplies to: velesdb-memory 1.2.3\nApplies to: velesdb-core 1.2.3\n',
        'Applies to: velesdb-memory 9.8.7\nApplies to: velesdb-memory 9.8.7\nApplies to: velesdb-core 1.2.3\n',
    ),
    'cargo_dep_pin_memory': Case(
        2,
        'velesdb-memory = "1.2.3"\nvelesdb-memory = { version = "1.2.3", default-features = false }\nvelesdb-core = "1.2.3"\n',
        'velesdb-memory = "9.8.7"\nvelesdb-memory = { version = "9.8.7", default-features = false }\nvelesdb-core = "1.2.3"\n',
    ),
    # A tag in code where a reader is told to fetch it; in prose, or a bare
    # URL outside code, it names a release and is left.
    'memory_git_tag': Case(
        2,
        '`git checkout velesdb-memory-v1.2.3`, then the velesdb-memory-v1.2.3 tag in prose; `velesdb-v1.2.3` stays.\n'
        '`https://github.com/cyberlife-coder/VelesDB/releases/tag/velesdb-memory-v1.2.3`\n'
        'git checkout velesdb-memory-v1.2.3 in prose\n',
        '`git checkout velesdb-memory-v9.8.7`, then the velesdb-memory-v1.2.3 tag in prose; `velesdb-v1.2.3` stays.\n'
        '`https://github.com/cyberlife-coder/VelesDB/releases/tag/velesdb-memory-v9.8.7`\n'
        'git checkout velesdb-memory-v1.2.3 in prose\n',
    ),
    # The sweep's rule of the swept shapes of each train: the shapes a prose
    # claim could match, on every page the docs freshness guard sweeps.
    'swept_shapes': Case(
        3,
        'Applies to: velesdb-core 1.2.3\n`fixture v1.2.3`\nhttps://unpkg.com/@wiscale/velesdb-wasm@1.2.3/x.js\nApplies to: velesdb-memory 1.2.3\n',
        'Applies to: velesdb-core 9.8.7\n`fixture v9.8.7`\nhttps://unpkg.com/@wiscale/velesdb-wasm@9.8.7/x.js\nApplies to: velesdb-memory 1.2.3\n',
    ),
    'swept_shapes_memory': Case(
        4,
        'Applies to: velesdb-memory 1.2.3\n`velesdb-node v1.2.3` (npm `@wiscale/velesdb-memory-node@1.2.3`)\n'
        '`git checkout velesdb-memory-v1.2.3`\nApplies to: velesdb-core 1.2.3\n`fixture v1.2.3`\n',
        'Applies to: velesdb-memory 9.8.7\n`velesdb-node v9.8.7` (npm `@wiscale/velesdb-memory-node@9.8.7`)\n'
        '`git checkout velesdb-memory-v9.8.7`\nApplies to: velesdb-core 1.2.3\n`fixture v1.2.3`\n',
    ),
    'install_command_memory': Case(
        2,
        '`cargo install velesdb-memory@1.2.3`\n`npm install @wiscale/velesdb-memory-node@1.2.3`\n`cargo install velesdb-cli@1.2.3`\n',
        '`cargo install velesdb-memory@9.8.7`\n`npm install @wiscale/velesdb-memory-node@9.8.7`\n`cargo install velesdb-cli@1.2.3`\n',
    ),
    'prose_memory_version': Case(
        2,
        'Install velesdb-memory 1.2.3 or `@wiscale/velesdb-memory-node@1.2.3`.\n\nThe envelope came in velesdb-memory 1.2.3 (introduced).\n',
        'Install velesdb-memory 9.8.7 or `@wiscale/velesdb-memory-node@9.8.7`.\n\nThe envelope came in velesdb-memory 1.2.3 (introduced).\n',
    ),
}


def rewrite(fmt: str, text: str) -> "tuple[int, str]":
    """Run one rule on a page named `crates/fixture/README.md`: a crate README, whose footer is `fixture vX.Y.Z`."""
    with tempfile.TemporaryDirectory() as tmp:
        page = Path(tmp) / "crates" / "fixture" / "README.md"
        page.parent.mkdir(parents=True)
        page.write_text(text, encoding="utf-8")
        count = bump.bump_file(page, fmt, VERSION, DATE)
        return count, page.read_text(encoding="utf-8")


class RewriteRuleTests(unittest.TestCase):
    def test_each_rule_moves_what_it_moved_and_leaves_what_it_left(self) -> None:
        for key, case in CASES.items():
            with self.subTest(rule=key):
                self.assertEqual(rewrite(key.split("#")[0], case.before), (case.count, case.after))

    def test_a_second_run_changes_nothing(self) -> None:
        for key, case in CASES.items():
            with self.subTest(rule=key):
                self.assertEqual(rewrite(key.split("#")[0], case.after)[1], case.after)

    def test_every_format_of_the_target_list_has_a_case(self) -> None:
        used = {fmt for _, fmt in bump.TARGETS} | set(bump.RULE_FOR_CLAIM.values())
        used |= {fmt for _, fmt in bump.memory_targets()} | set(bump.MEMORY_RULE_FOR_CLAIM.values())
        self.assertEqual(used - {key.split("#")[0] for key in CASES}, set())

    def test_an_unknown_format_is_an_error_and_not_a_miss(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "Unknown format 'nope'"):
            rewrite("nope", "version 1.2.3\n")

    def test_a_page_the_rule_does_not_change_is_not_rewritten(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            page = Path(tmp) / "page.md"
            page.write_text("Applies to: velesdb-core 9.8.7\n", encoding="utf-8")
            before = page.stat().st_mtime_ns
            self.assertEqual(bump.bump_file(page, "applies_to_stamp", VERSION, DATE), 1)
            self.assertEqual(page.stat().st_mtime_ns, before)


CARGO = (
    "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"1.2.3\"\n\n[workspace.dependencies]\n"
    "velesdb-core = { path = \"crates/velesdb-core\", version = \"1.2.3\" }\nserde = { version = \"1.2.3\" }\n"
)
USAGE = "usage: bump_version.py [--memory] X.Y.Z [YYYY-MM-DD]  (release versions only, no pre-release suffix)\n"


class RunTests(unittest.TestCase):
    """`main` over a small tree: its exit code, what it prints, what it writes."""

    FILES = {"Cargo.toml": CARGO, "a/pyproject.toml": 'version = "1.2.3"\n', "docs/G.md": "Applies to: velesdb-core 1.2.3\n"}

    def run_main(self, argv: "list[str]", files: "dict[str, str]", targets=(), swept=(), memory=(), memory_swept=()):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        for name, text in files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text, encoding="utf-8")
        names = ("REPO_ROOT", "TARGETS", "swept_stamp_targets", "memory_targets", "memory_swept_targets")
        saved = tuple(getattr(bump, n) for n in names) + (sys.argv,)
        self.addCleanup(lambda: setattr(sys, "argv", saved[-1]))
        self.addCleanup(lambda: [setattr(bump, n, v) for n, v in zip(names, saved)])
        bump.REPO_ROOT, bump.TARGETS, bump.swept_stamp_targets = root, list(targets), lambda: list(swept)
        bump.memory_targets, bump.memory_swept_targets = lambda: list(memory), lambda: list(memory_swept)
        sys.argv = ["bump_version.py", *argv]
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = bump.main()
        return code, out.getvalue(), err.getvalue(), {name: (root / name).read_text(encoding="utf-8") for name in files}

    def test_anything_but_a_release_version_is_a_usage_error_that_writes_nothing(self) -> None:
        for argv in ([], ["1.2"], ["1.2.3-rc1"], ["9.8.7", "2027-02-03", "extra"]):
            with self.subTest(argv=argv):
                self.assertEqual(self.run_main(argv, self.FILES), (2, "", USAGE, self.FILES))

    def test_a_date_that_is_not_iso_is_a_usage_error_that_writes_nothing(self) -> None:
        usage = "usage: bump_version.py [--memory] X.Y.Z [YYYY-MM-DD]  (bump date must be ISO)\n"
        self.assertEqual(self.run_main(["9.8.7", "tomorrow"], self.FILES), (2, "", usage, self.FILES))

    def test_a_memory_run_moves_the_memory_train_and_leaves_the_workspace(self) -> None:
        files = {**self.FILES, "crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.1.0"\n', "docs/M.md": "Applies to: velesdb-memory 0.1.0\n"}
        code, out, err, after = self.run_main(
            ["--memory", "0.2.0", "2027-02-03"],
            files,
            targets=[("a/pyproject.toml", "toml")],
            swept=[("docs/G.md", "applies_to_stamp")],
            memory=[("crates/velesdb-memory/Cargo.toml", "memory_manifest")],
            memory_swept=[("docs/M.md", "applies_to_memory_stamp")],
        )
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(
            out,
            "  OK   crates/velesdb-memory/Cargo.toml [memory_manifest]: 1\n"
            "  OK   docs/M.md [applies_to_memory_stamp]: 1\n"
            "\nBumped 2 location(s) to 0.2.0.\n"
            "Next: run check-version-sync.py.\n",
        )
        self.assertEqual(
            after,
            {**files, "crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.2.0"\n', "docs/M.md": "Applies to: velesdb-memory 0.2.0\n"},
        )

    def test_a_memory_run_takes_the_usage_of_a_workspace_run(self) -> None:
        for argv in (["--memory"], ["--memory", "0.2"], ["--memory", "0.2.0-rc1"]):
            with self.subTest(argv=argv):
                self.assertEqual(self.run_main(argv, self.FILES), (2, "", USAGE, self.FILES))

    def test_a_run_reports_each_target_and_skips_a_missing_file(self) -> None:
        code, out, err, after = self.run_main(
            ["9.8.7", "2027-02-03"],
            self.FILES,
            targets=[("a/pyproject.toml", "toml"), ("missing.toml", "toml")],
            swept=[("docs/G.md", "applies_to_stamp")],
        )
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(
            out,
            "  Cargo.toml [workspace.package] + dep pins: 2 change(s)\n"
            "  OK   a/pyproject.toml [toml]: 1\n"
            "  SKIP missing.toml (missing)\n"
            "  OK   docs/G.md [applies_to_stamp]: 1\n"
            "\nBumped 4 location(s) to 9.8.7.\n"
            "Next: regenerate OpenAPI, refresh Cargo.lock, then run check-version-sync.py.\n",
        )
        self.assertEqual(
            after,
            {
                "Cargo.toml": CARGO.replace('version = "1.2.3"\n\n', 'version = "9.8.7"\n\n').replace(
                    'crates/velesdb-core", version = "1.2.3"', 'crates/velesdb-core", version = "9.8.7"'
                ),
                "a/pyproject.toml": 'version = "9.8.7"\n',
                "docs/G.md": "Applies to: velesdb-core 9.8.7\n",
            },
        )

    def test_a_target_whose_pattern_matches_nothing_refuses_the_run_before_any_write(self) -> None:
        files = {**self.FILES, "a/pyproject.toml": 'name = "x"\n'}
        code, out, err, after = self.run_main(
            ["9.8.7"], files, targets=[("a/pyproject.toml", "toml")], swept=[("docs/G.md", "applies_to_stamp")]
        )
        self.assertEqual((code, err), (1, ""))
        self.assertEqual(
            out,
            "  Cargo.toml [workspace.package] + dep pins: 2 change(s)\n"
            "  MISS a/pyproject.toml [toml]: 0\n"
            "  OK   docs/G.md [applies_to_stamp]: 1\n"
            "\nFAIL: pattern matched nothing in existing file(s) — likely format drift; nothing written:\n"
            "  - a/pyproject.toml [toml]\n",
        )
        self.assertEqual(after, files, "a refused release writes nothing")


if __name__ == "__main__":
    unittest.main()
