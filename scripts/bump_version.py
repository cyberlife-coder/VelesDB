#!/usr/bin/env python3
"""Bump the workspace version, or the memory train's, across every policed manifest.

The only version bumper (it replaced `bump-version.ps1`, which required pwsh
and is no longer in the tree). The set of files and the per-format patterns
are kept in lock-step with `check-version-sync.py`, which is the authoritative
gate: run this script, then run `check-version-sync.py` to prove every location
landed on the new version.

Two trains. The workspace (`X.Y.Z`): the root manifest, `TARGETS` and the
sweep of the workspace claims of the docs freshness guard. The memory train
(`--memory X.Y.Z`): `velesdb-memory` and its Node addon, which version on their
own; its targets are the owning manifest and the `MEMORY_TARGETS` of
`check-version-sync.py`, the one table that names each line held to the memory
crate, read there and written here under the same format name; and the sweep
of the memory claims. A line that names a memory version as history (`since
velesdb-memory 0.14.1`) is no target and is left as it is.

`docs/openapi.{json,yaml}` are intentionally NOT rewritten here — they are
generated from the crate version. Regenerate them after bumping Cargo.toml with:

    UPDATE_OPENAPI_SNAPSHOT=1 cargo test -p velesdb-server --features openapi generate_openapi_spec_files

Usage:
    python3 scripts/bump_version.py 1.17.0 [2026-06-05]
    python3 scripts/bump_version.py --memory 0.19.0 [2026-06-05]

The optional second argument is the bump date (ISO) stamped onto each line a
rule dates whose version the release moves; it defaults to the UTC day
(`release_day()`), whatever the host's time zone. The rules that date a line
are the `dated` shapes of `doc_version_claims.STAMP_SHAPES`, one per train,
each read right after `Last updated: <date>`: the workspace's is `(vX.Y.Z`,
`(... VelesDB vX.Y.Z`, `- vX.Y.Z` or `- VelesDB vX.Y.Z` (any dash), and the
memory train's is `(... velesdb-memory X.Y.Z`. Any other `Last updated:`
date, the header of ROADMAP.md included, is left as it is.
"""

import datetime
import difflib
import json
import os
import re
import sys
from pathlib import Path
from typing import Callable, NamedTuple

if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from git_paths import tracked_paths  # noqa: E402  (a sibling module, not a package)
from utf8_console import utf8_streams  # noqa: E402  (a sibling module, not a package)

REPO_ROOT = Path(__file__).resolve().parent.parent
VERSION_RE = r"\d+\.\d+\.\d+"

# (relative_path, format) — mirrors check-version-sync.py TARGETS, minus the two
# generated OpenAPI specs (regenerated from code, see module docstring).
TARGETS: "list[tuple[str, str]]" = [
    ("crates/velesdb-python/pyproject.toml", "toml"),
    ("crates/tauri-plugin-velesdb/guest-js/package.json", "json"),
    ("integrations/common/pyproject.toml", "toml"),
    ("integrations/langchain/pyproject.toml", "toml"),
    ("integrations/llamaindex/pyproject.toml", "toml"),
    ("integrations/haystack/pyproject.toml", "toml"),
    ("integrations/langgraph/pyproject.toml", "toml"),
    # Each integration imports `velesdb_common` modules added in the release it
    # ships with (`scores` came in 8.0.0), and the packages publish in lock-step.
    # A floor left at an older release let pip keep a velesdb-common without the
    # module, and the integration failed at import: 8.0.0 shipped `>=4.0.0`.
    ("integrations/langchain/pyproject.toml", "pip_common_floor"),
    ("integrations/llamaindex/pyproject.toml", "pip_common_floor"),
    ("integrations/haystack/pyproject.toml", "pip_common_floor"),
    ("integrations/langgraph/pyproject.toml", "pip_common_floor"),
    ("integrations/haystack/src/haystack_velesdb/__init__.py", "py_init_version"),
    ("examples/wasm-browser-demo/index.html", "wasm_cdn_url"),
    ("docs/guides/CONFIGURATION.md", "doc_toml_header"),
    ("docs/guides/SERVER_REST_TOUR.md", "doc_health_snippet"),
    # Every STAMPED crate README, not one of them. A crate README is the page
    # a user lands on from crates.io, npm or PyPI, so its `Applies to:` stamp
    # is the first version claim anybody reads. Only velesdb-python was
    # rewritten here, and measured on 4.2.0 the other seven still said 4.1.0.
    # Enumerated rather than globbed on purpose: bump_version refuses a target
    # whose pattern matches nothing (format drift), so a crate README without
    # a stamp — velesdb-memory today — must be a deliberate absence, not a
    # glob's silent inclusion.
    ("crates/tauri-plugin-velesdb/README.md", "applies_to_stamp"),
    ("crates/velesdb-cli/README.md", "applies_to_stamp"),
    ("crates/velesdb-core/README.md", "applies_to_stamp"),
    ("crates/velesdb-migrate/README.md", "applies_to_stamp"),
    ("crates/velesdb-mobile/README.md", "applies_to_stamp"),
    ("crates/velesdb-node/README.md", "applies_to_stamp"),
    ("crates/velesdb-python/README.md", "applies_to_stamp"),
    ("crates/velesdb-server/README.md", "applies_to_stamp"),
    ("crates/velesdb-wasm/README.md", "applies_to_stamp"),
    # The `` `<crate> vX.Y.Z` `` half of the same footer, which the guard pins
    # too and `applies_to_stamp` does not touch.
    ("crates/tauri-plugin-velesdb/README.md", "crate_footer_stamp"),
    ("crates/velesdb-cli/README.md", "crate_footer_stamp"),
    ("crates/velesdb-migrate/README.md", "crate_footer_stamp"),
    ("crates/velesdb-mobile/README.md", "crate_footer_stamp"),
    ("crates/velesdb-python/README.md", "crate_footer_stamp"),
    ("crates/velesdb-server/README.md", "crate_footer_stamp"),
    ("crates/velesdb-wasm/README.md", "crate_footer_stamp"),
    ("demos/rag-pdf-demo/pyproject.toml", "toml"),
    ("sdks/typescript/package.json", "json"),
    ("sdks/typescript/package-lock.json", "npm_lock"),
    # The workspace root lockfile itself: rewriting its `velesdb-core` entry at
    # bump time keeps `cargo ... --locked` green without waiting for the next
    # build to refresh it, and check-version-sync's `cargo_lock_core` entry on
    # the same file polices it (the memory/node entries are MEMORY_TARGETS,
    # written by the memory train: `--memory`).
    ("Cargo.lock", "cargo_lock_core"),
    # The lockfiles of the crates built OUTSIDE the workspace (the fuzz targets,
    # the Rust examples, the Tauri demo) pin velesdb-core by path, so each
    # records its version. `cargo build` at the root refreshes only the root
    # lockfile: these stayed on the old version through the 7.1.0 bump and the
    # fuzz compile check, which builds with `--locked`, failed the release PR.
    ("demos/tauri-rag-app/src-tauri/Cargo.lock", "cargo_lock_core"),
    ("examples/agent_memory/Cargo.lock", "cargo_lock_core"),
    ("examples/ecommerce_recommendation/Cargo.lock", "cargo_lock_core"),
    ("examples/mini_recommender/Cargo.lock", "cargo_lock_core"),
    ("examples/rust/Cargo.lock", "cargo_lock_core"),
    ("fuzz/Cargo.lock", "cargo_lock_core"),
    ("docs/getting-started.md", "doc_health_snippet"),
    ("docs/reference/api-reference.md", "doc_health_snippet"),
    ("docs/guides/SERVER_SECURITY.md", "doc_health_snippet"),
    ("Dockerfile", "dockerfile_label"),
    ("benchmarks/Dockerfile.optimized", "dockerfile_label"),
    ("benchmarks/Dockerfile.nightly", "dockerfile_label"),
    ("benchmarks/Dockerfile.bench", "dockerfile_label"),
    ("integrations/langchain/src/langchain_velesdb/__init__.py", "py_init_version"),
    ("integrations/llamaindex/src/llamaindex_velesdb/__init__.py", "py_init_version"),
    ("integrations/langgraph/src/langgraph_velesdb/__init__.py", "py_init_version"),
    ("sdks/typescript/README.md", "ts_sdk_banner"),
    ("ROADMAP.md", "roadmap_current"),
    ("docs/guides/CONFIGURATION.md", "doc_guide_version_header"),
    ("docs/guides/GRAPH_PATTERNS.md", "doc_guide_version_header"),
    ("docs/guides/SEARCH_MODES.md", "doc_guide_version_header"),
    ("docs/BENCHMARKS.md", "applies_to_stamp"),
    ("docs/reference/ECOSYSTEM_PARITY.md", "doc_last_updated_version"),
    ("docs/reference/VELESQL_CONFORMANCE_MATRIX.md", "doc_last_updated_version"),
    ("docs/reference/ARCHITECTURE_DIAGRAMS.md", "md_title_version"),
    ("scripts/dx-timing/scenario_rust.sh", "cargo_pin"),
    ("scripts/dx-timing/scenario_server.sh", "cargo_pin"),
    ("docs/guides/INSTALLATION.md", "ghcr_image"),
    ("demos/rag-pdf-demo/src/__init__.py", "py_init_version"),
    ("demos/rag-pdf-demo/src/main.py", "fastapi_app_version"),
    ("examples/wasm-browser-demo/README.md", "wasm_cdn_url"),
    ("docs/guides/INSTALLATION.md", "deb_release_tag"),
    # Found stale at 1.16.0 in the 1.17.0 review (unpoliced current-version
    # markers). VELESQL_SPEC now carries the canonical `Applies to:` footer --
    # note its `**Version**: 3.10.0` is the VelesQL grammar, not the workspace;
    # CHEATSHEET keeps a `**VelesDB version:** X.Y.Z` label.
    ("docs/VELESQL_SPEC.md", "applies_to_stamp"),
    ("docs/reference/VELESQL_CHEATSHEET.md", "md_version_label"),
]


MONTHS = (
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
)


def _stamp_date(line: str, date: "datetime.date") -> str:
    """Rewrite the first date on a stamp line to `date`, preserving the
    stamp's own format (ISO `2026-06-05` or long `May 1, 2026`). Lines
    without a recognizable date come back unchanged."""
    new_line, c = re.subn(r"\d{4}-\d{2}-\d{2}", date.isoformat(), line, count=1)
    if c:
        return new_line
    long_form = f"{MONTHS[date.month - 1]} {date.day}, {date.year}"
    pattern = r"(?:" + "|".join(MONTHS) + r") \d{1,2}, \d{4}"
    new_line, _ = re.subn(pattern, long_form, line, count=1)
    return new_line


def stamp_date_of(line: str) -> "datetime.date | None":
    """The date `_stamp_date` writes on a line, read back; None when there is none, or none that exists."""
    iso = re.search(r"\d{4}-\d{2}-\d{2}", line)
    long_form = re.search(r"(" + "|".join(MONTHS) + r") (\d{1,2}), (\d{4})", line)
    try:
        if iso:
            return datetime.date.fromisoformat(iso.group())
        if long_form:
            return datetime.date(int(long_form.group(3)), MONTHS.index(long_form.group(1)) + 1, int(long_form.group(2)))
    except ValueError:
        return None
    return None


def _date_moved_lines(before: str, after: str, date: "datetime.date") -> str:
    """`after`, each line whose version a dated shape moved from `before` dated `date`.

    A version-only rewrite used to produce stamps claiming a version that did
    not exist on the stamped date; moving both keeps the stamp meaning "doc
    revision at bump time". One policy for both trains: a run at the version
    the line already carries writes nothing, its day included.
    """
    old, new = before.split("\n"), after.split("\n")
    return "\n".join(_stamp_date(line, date) if line != was else line for was, line in zip(old, new))


#: The guard's OWN claim name -> the rewrite rule that repairs it. The
#: detection is the guard's regex, never a marker string of our own:
#: hand-written markers drifted twice while writing this. `velesdb-core = "`
#: misses the table form `velesdb-core = { version = "…" }`, which the
#: guard matches and which survived every bump in docs/GPU_ACCELERATION.md.
#:
#: Every claim the guard compares EXACTLY to the workspace version must be
#: here (pinned by `GuardedClaimParityTests`): measured on 7.0.0, the three
#: below were missing and eleven `6.0.0` stamps survived the bump, one of them
#: in a `workspace 6.0.0` line the guard reads and nobody had automated
#: (now the `workspace_stamp` and `workspace_major` shapes of the table).
#: `velesdb-memory` claims move on their own cadence: `MEMORY_RULE_FOR_CLAIM`.
RULE_FOR_CLAIM = {
    "applies-to-core": "swept_shapes",
    "wasm-cdn-url": "swept_shapes",
    "crate-footer-core": "swept_shapes",
    "workspace-stamp": "swept_shapes",
    "workspace-major": "swept_shapes",
    "last-updated-core": "swept_shapes",
    "md-version-label": "swept_shapes",
    "doc-toml-header": "swept_shapes",
    "doc-guide-version-header": "swept_shapes",
    "md-title-version": "swept_shapes",
    "ts-sdk-banner": "swept_shapes",
    "doc-health-snippet": "swept_shapes",
    "deb-download-tag": "swept_shapes",
    "deb-asset": "swept_shapes",
    "roadmap-current": "swept_shapes",
    "cargo-pin-core": "cargo_dep_pin",
    "published-packages-core": "published_packages_core",
    "prose-core-version": "prose_core_version",
    "install-command-core": "install_command_core",
}

#: The same for the memory train: every claim the guard compares to the
#: version of `crates/velesdb-memory/Cargo.toml` (pinned by
#: `MemoryTrainTests`). A reference the guard reads as history is left alone.
MEMORY_RULE_FOR_CLAIM = {
    "applies-to-memory": "swept_shapes_memory",
    "node-readme-crate": "swept_shapes_memory",
    "node-readme-npm": "swept_shapes_memory",
    "memory-git-tag": "swept_shapes_memory",
    "last-updated-memory": "swept_shapes_memory",
    "crate-footer-memory": "swept_shapes_memory",
    "memory-cadence": "swept_shapes_memory",
    "roadmap-memory-line": "swept_shapes_memory",
    "release-memory-cadence": "swept_shapes_memory",
    "cargo-pin-memory": "cargo_dep_pin_memory",
    "prose-memory-version": "prose_memory_version",
    "install-command-memory": "install_command_memory",
}

#: Formats that rewrite a claim by delegating the detection to the guard.
GUARD_CLAIM_FORMATS = {
    "cargo_dep_pin": "cargo-pin-core",
    "cargo_dep_pin_memory": "cargo-pin-memory",
    "install_command_memory": "install-command-memory",
    "published_packages_core": "published-packages-core",
    "prose_core_version": "prose-core-version",
    "prose_memory_version": "prose-memory-version",
    "install_command_core": "install-command-core",
}

_GUARD = None


def load_guard():
    """`check-doc-freshness.py` as a module, loaded once.

    Loaded rather than reimplemented: a second copy of the claim patterns, or
    of the notion of a "historical" reference, is a second thing that can
    drift from the gate this script exists to satisfy.
    """
    global _GUARD
    if _GUARD is None:
        import importlib.util

        guard_path = REPO_ROOT / "scripts" / "check-doc-freshness.py"
        spec = importlib.util.spec_from_file_location("check_doc_freshness", guard_path)
        if spec is None or spec.loader is None:  # pragma: no cover - defensive
            raise RuntimeError(f"cannot load {guard_path}")
        _GUARD = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(_GUARD)
    return _GUARD


def load_sources():
    """`doc_sources.py`, the sibling module that reads every file the version
    tools read, and their one error boundary."""
    load_guard()  # puts this script's directory on sys.path
    import doc_sources

    return doc_sources


def load_claims():
    """`doc_version_claims.py`, the sibling module that owns the claim shapes
    and the reading of history and floors the guard applies."""
    load_guard()  # puts this script's directory on sys.path
    import doc_version_claims

    return doc_version_claims


def claim_matches(text: str, claim, rel: str = "") -> "list[re.Match[str]]":
    """The matches of `claim` the guard treats as a CURRENT version claim.

    A reference the guard accepts as historical (`since VelesDB 6.0.0`,
    `fixed in velesdb-core 5.2.1`) says what it says on purpose; rewriting it
    would falsify the page. The decision is the guard's own
    (`claim_is_historical`: a stamp shape by its history marker or a floor
    at its version, prose by its sentence), applied to the same match.
    """
    claims = load_claims()
    return [
        m
        for m in claims.claim_matches(claim, text, rel)
        if not claims.claim_is_historical(claim, text, m, rel) and getattr(m, "writable", True)
    ]


def _bump_guarded_claim(text: str, claim_name: str, ver: str, rel: str = "") -> "tuple[str, int]":
    """Move the captured version of every current-version match on the page `rel` to `ver`."""
    claim = next(c for c in load_guard().VERSION_CLAIMS if c.name == claim_name)
    out, pos, n = [], 0, 0
    for m in claim_matches(text, claim, rel):
        start, end = m.span("version")
        out.append(text[pos:start])
        out.append(load_claims().written_version(m.group("version"), ver))
        pos = end
        n += 1
    out.append(text[pos:])
    return "".join(out), n


#: The clause of the ROADMAP.md header (its `roadmap_current` stamp) that
#: names the packages published before the release it covers, up to the end
#: of that sentence.
ROADMAP_CLAUSE_RE = re.compile(r"; the packages published before it are [^\n]*?(?=\.\s|\.?$)")


def _bump_roadmap_current(text: str, ver: str) -> "tuple[str, int]":
    """Move the release the ROADMAP header covers, and nothing it cannot know.

    This script is the only writer of that line: `check-version-stamps.py`
    refuses a PR that edits it. So whatever a bump leaves on it ships. The
    header written for 8.0.0 also named the packages published before it; the
    bump moved the release and kept the clause, and 8.1.0 and 8.2.0 went out
    with predecessors that were not theirs. A bump does not know what was
    published before, so it drops the clause from the sentence it rewrites
    instead of carrying it to a release it was not written for. A run at the
    release the header already covers writes nothing: the clause goes when
    the release it was written for does.
    """
    header = load_claims().current_stamps("roadmap_current", text, "ROADMAP.md")[:1]
    if not header or header[0].group("version") == ver:
        return text, len(header)
    start, end = header[0].span("version")
    line_end = text.find("\n", end)
    line_end = len(text) if line_end < 0 else line_end
    rest = ROADMAP_CLAUSE_RE.sub("", text[end:line_end], count=1)
    return text[:start] + ver + rest + text[line_end:], 1


class _Sub(NamedTuple):
    """One substitution of a rule. The pattern has one group before the
    version and, when something follows it on the match, a second after.
    A stamp shape is no `_Sub`: its rule is `SHAPE_RULES`."""

    pattern: str
    #: Every match, where a page repeats the claim; the first one otherwise.
    every: bool = False


VER = VERSION_RE

#: Format -> the substitutions that move it, their counts summed. Manifests
#: only: a manifest holds one version, no prose, no marker and no floor. A
#: version span of a page a person reads is owned by a shape of
#: `doc_version_claims.STAMP_SHAPES` (`SHAPE_RULES`) or by the install reader.
PATTERN_RULES: "dict[str, tuple[_Sub, ...]]" = {
    "toml": (_Sub(r'(?m)^(\s*version\s*=\s*")' + VER + r'(")'),),
    "json": (_Sub(r'("version"\s*:\s*")' + VER + r'(")'),),
    # npm lockfile carries the package version TWICE: the root `version`
    # and `packages[""].version`. `npm ci` fails if they diverge, and the
    # nested one is a known unpoliced drift trap — bump both. The
    # `node_modules/@wiscale/*` tarball pins are left untouched (own track).
    "npm_lock": (
        _Sub(r'(?m)(^\s*"version"\s*:\s*")' + VER + r'(")'),
        _Sub(r'("":\s*\{(?:[^{}])*?"version":\s*")' + VER + r'(")'),
    ),
    "py_init_version": (_Sub(r'(__version__\s*=\s*")' + VER + r'(")'),),
    # Replace EVERY `LABEL version="..."` — multi-stage Dockerfiles carry one
    # per stage and the runtime-stage label is what `docker inspect` shows.
    "dockerfile_label": (_Sub(r'(?m)^(LABEL\s+version=")[^"]+(")', every=True),),
    "cargo_lock_core": (_Sub(r'(name = "velesdb-core"\nversion = ")' + VER + r'(")'),),
    "pip_common_floor": (_Sub(r'("velesdb-common>=)' + VER + r'(")'),),
    "fastapi_app_version": (_Sub(r'(\bversion\s*=\s*")' + VER + r'(")'),),
    # The memory train's manifests.
    "npm_lock_pkg": (_Sub(r'("":\s*\{(?:[^{}])*?"version":\s*")' + VER + r'(")'),),
    "cargo_lock_memory": (_Sub(r'(name = "velesdb-memory"\nversion = ")' + VER + r'(")'),),
    "cargo_lock_node": (_Sub(r'(name = "velesdb-node"\nversion = ")' + VER + r'(")'),),
}

#: Format -> the shapes of `doc_version_claims.STAMP_SHAPES` it writes: every
#: current line of each (a floor and a line marked as history left), through
#: the shape's own `version` group. Every line in a stamp's shape is a stamp:
#: these rules once rewrote the first match only, and a stale copy under the
#: real stamp was read by no guard and left behind by every release.
SHAPE_RULES: "dict[str, tuple[str, ...]]" = {
    # `Applies to: velesdb-core X.Y.Z`, every copy: a long doc may repeat it
    # per part. Only the version moves: `Last updated:` records when the
    # prose was revised, and a release does not revise the prose.
    "applies_to_stamp": ("applies_to_core",),
    "applies_to_memory_stamp": ("applies_to_memory",),
    "wasm_cdn_url": ("wasm_cdn_url",),
    # Every `"version": "X.Y.Z"` body: a doc often has /health, /ready and
    # /not_ready bodies, and bumping only the first left the rest stale.
    "doc_health_snippet": ("doc_health_snippet",),
    # BOTH the asset name AND the `releases/download/vX.Y.Z/` segment: a
    # name-only bump yields a 404 download URL.
    "deb_release_tag": ("deb_download_tag", "deb_asset"),
    "memory_cadence": ("memory_cadence",),
    "roadmap_memory_line": ("roadmap_memory_line",),
    "release_memory_cadence": ("release_memory_cadence",),
    "md_version_label": ("md_version_label",),
    "doc_toml_header": ("doc_toml_header",),
    "doc_guide_version_header": ("doc_guide_version_header",),
    "md_title_version": ("md_title_version",),
    "ts_sdk_banner": ("ts_sdk_banner",),
    "node_readme_stamp": ("node_readme_crate", "node_readme_npm"),
    "memory_git_tag": ("memory_git_tag",),
    # The version of a `Last updated:` header, its line dated when it moves.
    "doc_last_updated_version": ("last_updated_core",),
    "doc_last_updated_memory_version": ("last_updated_memory",),
    "workspace_stamp": ("workspace_stamp", "workspace_major"),
}


class _Bump(NamedTuple):
    """What a rule that is more than a substitution may read."""

    path: Path
    ver: str
    date: "datetime.date"


def _apply(text: str, sub: _Sub, ver: str) -> "tuple[str, int]":
    pattern = re.compile(sub.pattern)
    repl = r"\g<1>" + ver + (r"\g<2>" if pattern.groups > 1 else "")
    return pattern.subn(repl, text, count=0 if sub.every else 1)


def _write_shapes(text: str, shapes: "tuple", bump: "_Bump") -> "tuple[str, int]":
    """Every current stamp of `shapes` (names in the table, or shapes) on the
    page moved to the release; a line a dated shape moves takes its day."""
    n = 0
    for shape in shapes:
        shape = load_claims().STAMP_SHAPES[shape] if isinstance(shape, str) else shape
        written, count = load_claims().write_stamps(shape, text, bump.ver, bump.path)
        text = _date_moved_lines(text, written, bump.date) if shape.dated else written
        n += count
    return text, n


def _bump_mcp_server_json(text: str, bump: "_Bump") -> "tuple[str, int]":
    """The versions `check-version-sync.py` reads in the registry manifest, and no other key.

    Its root `version` and each `packages[*].version`, written through the
    same parse the reader makes. The file is the form `json.dumps` writes
    (two-space indent, ASCII escapes); one in another form is refused rather
    than reformatted.
    """
    data = load_sources().parse_json(text, bump.path, load_sources().SERVER_JSON)
    if json.dumps(data, indent=2) + "\n" != text:
        raise RuntimeError(f"{bump.path}: not in the form json.dumps(indent=2) writes; the bumper would reformat it")
    owners = [owner for owner in (data, *data.get("packages", [])) if "version" in owner]
    for owner in owners:
        owner["version"] = bump.ver
    return json.dumps(data, indent=2) + "\n", len(owners)


def _bump_crate_footer(text: str, bump: _Bump) -> "tuple[str, int]":
    """`` `<crate> vX.Y.Z` `` where <crate> is the README's directory, as the
    guard reads it: another crate's stamp pasted into this file is left for
    the guard to flag rather than silently rewritten."""
    return _write_shapes(text, (load_claims().crate_footer_of(bump.path.parent.name),), bump)


def _bump_swept_shapes(train: str) -> "Callable[[str, _Bump], tuple[str, int]]":
    """The sweep's rule of the shapes of `train` a page holds: every one on a
    page a person reads, the swept ones on a script or a manifest, as the
    docs freshness guard reads them (`StampShape.swept`)."""
    def rewrite(text: str, bump: _Bump) -> "tuple[str, int]":
        claims = load_claims()
        person = claims.page_kind(bump.path.as_posix()) != claims.SCRIPT
        shapes = tuple(shape for shape in claims.page_shapes(bump.path.as_posix()) if (shape.swept or person) and shape.train == train)
        return _write_shapes(text, shapes, bump)

    return rewrite


def _bump_pins(kind: str, script: bool = False) -> "Callable[[str, _Bump], tuple[str, int]]":
    """The workspace pins of one kind of install command (`image`, `crate`)
    on a page, or in a whole script: the install reader's own spans."""
    def rewrite(text: str, bump: _Bump) -> "tuple[str, int]":
        pins = [pin for pin in load_claims().install_pins(text, script) if pin.kind == kind and pin.train == load_claims().WORKSPACE]
        current = [pin for pin in pins if pin.writable and load_claims().stamp_is_current(text, pin, bump.path)]
        for pin in reversed(current):
            start, end = pin.span("version")
            text = text[:start] + load_claims().written_version(pin.group("version"), bump.ver) + text[end:]
        return text, len(current)

    return rewrite


def _bump_manifest(train: str) -> "Callable[[str, _Bump], tuple[str, int]]":
    """The version of `train` in its manifest, where the one manifest reader
    reads it (`doc_sources.version_span`): its table's `version` key, never
    a dependency's `version` line."""
    def rewrite(text: str, bump: _Bump) -> "tuple[str, int]":
        start, end = load_sources().version_span(text, bump.path, train)
        return text[:start] + bump.ver + text[end:], 1

    return rewrite


def _bump_workspace_manifest(text: str, bump: _Bump) -> "tuple[str, int]":
    """The root manifest at `bump.ver`: its `[workspace.package]` version and
    the pin of the workspace's own path dependency,
    `velesdb-core = { path = "crates/velesdb-core", version = "X.Y.Z" }`, not
    under [workspace.package], once a silent drift trap. Both are read and
    written as TOML (`version_span`, `core_pin_span`): no comment quoting
    the pin, and no other crate's path pin, which a workspace release has
    no business moving."""
    text, n = _bump_manifest(load_claims().WORKSPACE)(text, bump)
    start, end = load_sources().core_pin_span(text, bump.path)
    return text[:start] + bump.ver + text[end:], n + 1


#: Format -> the rule that moves it, for the formats one substitution cannot
#: express: they read the guard, the path of the page, or the bump date.
SPECIAL_RULES: "dict[str, Callable[[str, _Bump], tuple[str, int]]]" = {
    "roadmap_current": lambda text, bump: _bump_roadmap_current(text, bump.ver),
    "crate_footer_stamp": _bump_crate_footer,
    "swept_shapes": _bump_swept_shapes("velesdb-core"),
    "swept_shapes_memory": _bump_swept_shapes("velesdb-memory"),
    # The pinned image of the install guide and the crates the DX timing
    # scripts install: the install reader's pins, marker and floor read.
    "ghcr_image": _bump_pins("image"),
    "cargo_pin": _bump_pins("crate", script=True),
    "mcp_server_json": _bump_mcp_server_json,
    "memory_manifest": _bump_manifest("velesdb-memory"),
    "workspace_manifest": _bump_workspace_manifest,
    "published_packages_core": lambda text, bump: _bump_guarded_claim(text, GUARD_CLAIM_FORMATS["published_packages_core"], bump.ver, bump.path.as_posix()),
    "prose_core_version": lambda text, bump: _bump_guarded_claim(text, GUARD_CLAIM_FORMATS["prose_core_version"], bump.ver, bump.path.as_posix()),
    "prose_memory_version": lambda text, bump: _bump_guarded_claim(text, GUARD_CLAIM_FORMATS["prose_memory_version"], bump.ver, bump.path.as_posix()),
    **{
        fmt: (lambda claim: lambda text, bump: _bump_guarded_claim(text, claim, bump.ver, bump.path.as_posix()))(GUARD_CLAIM_FORMATS[fmt])
        for fmt in ("install_command_core", "install_command_memory", "cargo_dep_pin", "cargo_dep_pin_memory")
    },
}


def _rewrite(text: str, fmt: str, bump: _Bump) -> "tuple[str, int]":
    """The page after the rule of `fmt`, and how many places it moved."""
    if fmt in SPECIAL_RULES:
        return SPECIAL_RULES[fmt](text, bump)
    if fmt in SHAPE_RULES:
        return _write_shapes(text, SHAPE_RULES[fmt], bump)
    if fmt not in PATTERN_RULES:
        raise RuntimeError(f"Unknown format '{fmt}' for {bump.path}")
    n = 0
    for sub in PATTERN_RULES[fmt]:
        text, count = _apply(text, sub, bump.ver)
        n += count
    return text, n


#: The formats the sweep adds to every page the docs freshness guard reads.
SWEPT_FORMATS: "tuple[str, ...]" = tuple(dict.fromkeys(RULE_FOR_CLAIM.values()))
#: The same for the memory train.
MEMORY_SWEPT_FORMATS: "tuple[str, ...]" = tuple(dict.fromkeys(MEMORY_RULE_FOR_CLAIM.values()))

_SYNC = None


def load_version_sync():
    """`check-version-sync.py` as a module, loaded once: its `MEMORY_TARGETS`
    is the target list of the memory train, kept in one place."""
    global _SYNC
    if _SYNC is None:
        import importlib.util

        # Next to this script, whatever root a run is given: the sync check
        # imports its sibling modules from there.
        scripts = str(Path(__file__).resolve().parent)
        if scripts not in sys.path:
            sys.path.insert(0, scripts)
        sync_path = Path(scripts) / "check-version-sync.py"
        spec = importlib.util.spec_from_file_location("check_version_sync_for_bump", sync_path)
        if spec is None or spec.loader is None:  # pragma: no cover - defensive
            raise RuntimeError(f"cannot load {sync_path}")
        _SYNC = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(_SYNC)
    return _SYNC


def workspace_targets() -> "list[tuple[str, str]]":
    """The owning manifest, then every target of the workspace train (`TARGETS`)."""
    return [(load_sources().MANIFESTS[load_claims().WORKSPACE], "workspace_manifest"), *TARGETS]


def memory_targets() -> "list[tuple[str, str]]":
    """The owning manifest, then every line `check-version-sync.py` holds to it."""
    claims = load_claims()
    return [(load_sources().MANIFESTS[claims.MEMORY], "memory_manifest"), *load_version_sync().MEMORY_TARGETS]


#: A CHANGELOG names past releases by design: check-changelog-zones owns it.
CHANGELOG_RE = re.compile(r"(^|/)CHANGELOG\.md$")


def stamp_pages(root: Path) -> "dict[str, str]":
    """The one registry of the pages that carry stamps, each with its kind
    (`doc_version_claims.page_kind`: markdown, html or script; `MANIFEST`
    for a manifest, below): every
    Markdown page git tracks (or would: untracked, not ignored) but a
    CHANGELOG, and every page of a `*TARGETS` table of this script or of
    `check-version-sync.py` that exists. The stamp guard reads every one of
    them (the history marker, a floor or a marked line above the current
    version, the bumpers' idempotence); the sync check reads its targets and
    the bumpers write theirs, each with the kind this registry gives, and the
    docs freshness guard sweeps every one of them but a manifest.

    A manifest a TOML reader owns is of the kind `MANIFEST`, which no claim
    reads (review r17 L1): `doc_sources` reads and writes its version and
    the root manifest's core pin, and a claim's regex there moved a comment
    quoting the pin and wrote the pin a second time."""
    sync = load_version_sync()
    tables = [*workspace_targets(), *memory_targets(), *sync.TARGETS, *sync.MINOR_TARGETS, *sync.MEMORY_TARGETS]
    pages = set(tracked_paths(root, "*.md")) | {rel for rel, _fmt in tables if (root / rel).is_file()}
    kind = {rel: load_claims().MANIFEST for rel in manifest_pages()}
    return {rel: kind.get(rel) or load_claims().page_kind(rel) for rel in sorted(pages) if not CHANGELOG_RE.search(rel) and (root / rel).is_file()}


def manifest_pages() -> "set[str]":
    """The manifests a TOML reader owns (`doc_sources`), as relative paths:
    each train's manifest, the root one with its core pin, and each page the
    memory release writes as one (`memory_manifest`)."""
    owned = {rel for rel, fmt in memory_targets() if fmt == "memory_manifest"}
    return owned | set(load_sources().MANIFESTS.values())


def swept_pages(root: Path) -> "set[str]":
    """The pages under `root`, as relative paths, that the docs freshness guard
    sweeps: every page of the registry (docs round 20 item 37) but a manifest."""
    return {rel for rel, kind in stamp_pages(root).items() if kind != load_claims().MANIFEST}


def _sweep_formats(formats: "tuple[str, ...]", names: "tuple[str, ...]") -> "list[str]":
    """The formats of a sweep on the page known by `names`: the prose ones on a Markdown page only."""
    claims = load_claims()
    prosaic = {claim.name for claim in claims.VERSION_CLAIMS if claim.prose}
    prose = {fmt for fmt, name in GUARD_CLAIM_FORMATS.items() if name in prosaic}
    markdown = claims.page_kind(names[0]) == claims.MARKDOWN
    return [fmt for fmt in formats if markdown or fmt not in prose]


def page_formats(names: "tuple[str, ...]", swept: "set[str]") -> "list[str]":
    """Every format a release applies to the page known by any of `names`.

    Its `workspace_targets()` entries (the root manifest, then `TARGETS`),
    and the formats of the sweep when the guard sweeps it.
    `check-version-stamps.py` reads a page through this function, so a
    rule added here is a line that guard holds, with nothing else to edit.
    """
    listed = [fmt for rel, fmt in workspace_targets() if rel in names]
    return listed + (_sweep_formats(SWEPT_FORMATS, names) if swept.intersection(names) else [])


def memory_page_formats(names: "tuple[str, ...]", swept: "set[str]") -> "list[str]":
    """Every format the memory release applies to the page known by any of `names`."""
    listed = [fmt for rel, fmt in memory_targets() if rel in names]
    return listed + (_sweep_formats(MEMORY_SWEPT_FORMATS, names) if swept.intersection(names) else [])


def release_rewrite(text: str, path: Path, formats: "list[str]", ver: str, date: "datetime.date") -> str:
    """The page at `path` as a release to `ver`, dated `date`, writes it."""
    bump = _Bump(path, ver, date)
    for fmt in formats:
        text, _ = _rewrite(text, fmt, bump)
    return text


def bump_file(path: Path, fmt: str, ver: str, date: "datetime.date") -> int:
    """Apply the format-specific rewrite. Returns number of replacements."""
    text0 = load_sources().read_page(path)
    text, n = _rewrite(text0, fmt, _Bump(path, ver, date))
    load_sources().write_page(path, text)
    return n


def swept_stamp_targets() -> "list[tuple[str, str]]":
    """Every file the version GUARD sweeps, as `applies_to_stamp` targets.

    Not an enumeration. `TARGETS` is a hand-kept list; the guard
    (`check-doc-freshness.py --guard versions`) is a SWEEP over `docs/**/*.md`,
    the root README and every `crates/*/README.md`. A list can never keep up
    with a sweep, and measured, it did not: bumping to 5.0.0 rewrote 66
    locations and left the guard red on **53** more — a strict, required guard,
    on the release commit.

    So the two read the same set. Widening the guard's sweep widens the bump on
    its own, and the release stops depending on someone remembering to append a
    line here.

    The guard module is loaded rather than reimplemented for the same reason: a
    second copy of the sweep is a second thing that can drift.
    """
    return _swept(RULE_FOR_CLAIM, set(workspace_targets()))


def memory_swept_targets() -> "list[tuple[str, str]]":
    """Every file the version guard sweeps, with each memory claim it holds current."""
    return _swept(MEMORY_RULE_FOR_CLAIM, set(memory_targets()))


def _swept(rule_for_claim: "dict[str, str]", enumerated: "set[tuple[str, str]]") -> "list[tuple[str, str]]":
    """(file, rule) for each claim of one train a swept page holds as current.

    Keyed by (file, RULE), never by file alone: one document can carry two
    different claims, and skipping it wholesale because the target list
    already names it under another rule leaves the second claim behind.
    Measured — that is exactly what kept docs/getting-started.md and
    SERVER_REST_TOUR.md red, both already listed under `doc_health_snippet`.
    """
    claims = load_claims()
    swept = []
    for rel, kind in stamp_pages(REPO_ROOT).items():
        text = load_sources().read_page(REPO_ROOT / rel)
        for claim in claims.page_claims(kind):
            rule = rule_for_claim.get(claim.name)
            # Only a file with a CURRENT claim is a target: one holding nothing
            # but historical references would come back as a MISS.
            if rule is not None and claim_matches(text, claim, rel) and (rel, rule) not in enumerated:
                swept.append((rel, rule))
    return sorted(set(swept))


USAGE = "usage: bump_version.py [--memory] X.Y.Z [YYYY-MM-DD]  ({})"


def release_day(now: "datetime.datetime | None" = None) -> datetime.date:
    """The day a release runs on: the UTC day of `now` (the current instant
    when omitted), never the host's local day. The bumpers date with it, and
    check-version-stamps.py bounds a dated line by it."""
    return (now or datetime.datetime.now(datetime.timezone.utc)).astimezone(datetime.timezone.utc).date()


def _arguments(argv: "list[str]") -> "tuple[str, datetime.date]":
    """The version and the bump date of a command line.

    Raises `ValueError` carrying the usage line when it holds neither.
    """
    if len(argv) not in (2, 3) or not re.fullmatch(VERSION_RE, argv[1]):
        # Strict X.Y.Z only: the rewrite patterns target a bare `\d+\.\d+\.\d+`,
        # and a pre-release suffix cannot be matched safely without colliding
        # with trailing `-amd64`/`-blue`-style tokens. Reject rather than mangle.
        raise ValueError(USAGE.format("release versions only, no pre-release suffix"))
    try:
        date = datetime.date.fromisoformat(argv[2]) if len(argv) == 3 else release_day()
    except ValueError:
        raise ValueError(USAGE.format("bump date must be ISO")) from None
    return argv[1], date


def _bump_targets(targets: "list[tuple[str, str]]", ver: str, date: "datetime.date", texts: "dict[Path, str]") -> "list[str]":
    """Every target rewritten in memory, from the text `texts` holds for a
    file (updated in place): the targets that matched nothing, each printed
    as a `MISS`. A rule knows a page by its own path, a link's included (a
    crate README's footer names its directory). Nothing is written: a file a
    rule cannot read stops the release before its first write."""
    misses = []
    for rel, fmt in targets:
        if not (REPO_ROOT / rel).exists():
            print(f"  SKIP {rel} (missing)")
            continue
        path = _canonical(REPO_ROOT / rel)
        texts[path], n = _rewrite(texts[path] if path in texts else load_sources().read_page(path), fmt, _Bump(REPO_ROOT / rel, ver, date))
        if not n:  # MISS = pattern matched nothing; investigate
            print(f"  MISS {rel} [{fmt}]: {n}")
            misses.append(f"{rel} [{fmt}]")
    return misses


def _canonical(path: Path) -> Path:
    """The file `path` names, through any symbolic link, by its path in the
    repository when it is one there: a page and a link to it are one file
    of a release, written once and counted once."""
    real, root = Path(os.path.realpath(path)), Path(os.path.realpath(REPO_ROOT))
    return REPO_ROOT / real.relative_to(root) if real.is_relative_to(root) else real


def _shown(path: Path) -> str:
    """`path` as a release prints it: relative to the repository when it is in it."""
    return path.relative_to(REPO_ROOT).as_posix() if path.is_relative_to(REPO_ROOT) else str(path)


#: A place of a page, as a release counts it: a run of letters, digits and
#: `_.+-` (a version, a date, a word), as `git diff --word-diff` would read it.
PLACE_RE = re.compile(r"[A-Za-z0-9_.+-]+")


def changed_places(old: str, new: str) -> int:
    """How many places `new` changes in `old`, each once: in each run of
    places replaced, removed or added, the larger of the two counts, read
    line by line (a release adds and removes no line)."""
    pairs = zip(old.split("\n"), new.split("\n")) if old.count("\n") == new.count("\n") else [(old, new)]
    return sum(_changed(PLACE_RE.findall(a), PLACE_RE.findall(b)) for a, b in pairs if a != b)


def _changed(old: "list[str]", new: "list[str]") -> int:
    runs = difflib.SequenceMatcher(None, old, new, autojunk=False).get_opcodes()
    return sum(max(i2 - i1, j2 - j1) for tag, i1, i2, j1, j2 in runs if tag != "equal")


def _write(texts: "dict[Path, str]") -> int:
    """Each file whose text a release changed, each line with the end it
    had, printed with the places it changed there (`changed_places`), and
    how many places it changed in all. Each is refused by name, before the
    first is written, when it may not be written. A file it leaves as it is
    prints nothing."""
    sources = load_sources()
    old = {path: sources.read_page(path) for path in texts}
    changed = [path for path, text in texts.items() if old[path] != text]
    for path in changed:
        sources.writable(path)
    moved = 0
    for path in changed:
        sources.write_page(path, texts[path])
        places = changed_places(old[path], texts[path])
        print(f"  OK   {_shown(path)}: {places}")
        moved += places
    return moved


def main() -> int:
    utf8_streams()
    return load_sources().run("bump_version", release)


def release() -> int:
    """The run `main` bounds: the train's manifest read first, every file
    rewritten in memory, then written, so a file the release cannot read,
    or a target that matches nothing, stops it before its first write."""
    memory = sys.argv[1:2] == ["--memory"]
    try:
        ver, date = _arguments([sys.argv[0], *sys.argv[2:]] if memory else sys.argv)
    except ValueError as usage:
        print(usage, file=sys.stderr)
        return 2

    claims = load_claims()
    load_sources().owned_version(REPO_ROOT, claims.MEMORY if memory else claims.WORKSPACE)
    if memory:
        texts: "dict[Path, str]" = {}
        misses = _bump_targets(memory_targets() + memory_swept_targets(), ver, date, texts)
        return _finish(texts, misses, ver, "Next: run check-version-sync.py.")
    targets: "dict[Path, str]" = {}
    misses = _bump_targets(workspace_targets() + swept_stamp_targets(), ver, date, targets)
    return _finish(targets, misses, ver, "Next: regenerate OpenAPI, refresh Cargo.lock, then run check-version-sync.py.")


def _finish(texts: "dict[Path, str]", misses: "list[str]", ver: str, next_step: str) -> int:
    """Write what a run moved and print how many places it changed, each
    once, however many rules read it (`changed_places`: a rerun prints 0);
    a target that matched nothing refuses the release before its first
    write: nothing written, exit 1."""
    if misses:
        print("\nFAIL: pattern matched nothing in existing file(s) — likely format drift; nothing written:")
        for m in misses:
            print(f"  - {m}")
        return 1
    moved = _write(texts)
    print(f"\nBumped {moved} location(s) to {ver}.")
    print(next_step)
    return 0


if __name__ == "__main__":
    sys.exit(main())
