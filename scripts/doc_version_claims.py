"""How a version named in the documentation reads: a stamp, a claim of the
current version, history, or a floor.

A version span of a page has one owner, which reads it and writes it:

* a stamp shape (`STAMP_SHAPES`, and a crate README's own footer): the one
  table of those shapes, each with a named `version` group, which the stamp
  guard, the sync check, the docs freshness guard and both release bumpers
  read. Such a line is current whatever words surround it. It is not
  current only when its version is a floor, by the grammar right at the
  version (`or later`, `+`, `>=`, `at least`), or when the line carries
  `HISTORY_MARKER` (docs round 17 item 18);
* an install pin (`doc_install_pins`), read the same way, against the
  version of its package's train;
* else prose: the claims of `VERSION_CLAIMS` that are no stamp, read with
  the sentence around them, where a qualifier (`introduced in`, `since`)
  makes a version history. A prose claim never reads a span a stamp shape
  or an install pin covers (`owned_spans`): no wording decides a stamp
  (docs round 18 item 24).
"""

from __future__ import annotations

import functools
import re
from typing import Callable, Iterator, NamedTuple

from doc_install_pins import COMMAND_RE, MEMORY, WORKSPACE, in_code, install_pins


class VersionClaim(NamedTuple):
    """One shape of hardcoded version claim found in documentation."""

    name: str
    crate: str
    pattern: "re.Pattern[str]"
    # exact=True  -> the captured X.Y.Z must equal the manifest version.
    # exact=False -> the captured pin may be a prefix (4, 4.0, 4.0.0).
    exact: bool
    description: str = ""
    allow_historical: bool = False
    #: A stamp shape, not prose: history only by `HISTORY_MARKER` on its
    #: line, never by the words around it (`stamp_is_current`).
    stamp: bool = False
    #: Reads the claim's matches on a page (its text, its path) when one
    #: pattern cannot: a stamp shape, an install command read token by
    #: token. `pattern` then locates the candidates only.
    reader: "Callable[[str, str], list] | None" = None
    #: A claim read in the words of a sentence: on a Markdown page only.
    prose: bool = False
    #: Read on a script or a manifest of the registry too, not only on a
    #: page a person reads.
    scripts: bool = True


# Old versions remain useful when the prose makes their historical role
# explicit. A bare old product version has no such protection: readers see it
# as the version this current page describes. Prose only: a stamp is never
# read with it.
HISTORICAL_VERSION_CONTEXT_RE = re.compile(
    r"\b(?:"
    r"before|since|introduced|fixed|resolved|removed|deprecated|legacy|"
    r"up\s+to(?:\s+and\s+including)?|first\s+reproducible\s+run|"
    r"frozen\s+reference|historical|shipped\s+(?:in|on|up\s+to)"
    r")\b",
    re.IGNORECASE,
)

# A floor is the oldest version that works (`Requires velesdb-wasm 8.1.0 or
# later`, `at least VelesDB 8.1.0`), true at every later release: it is not the
# version the page describes, and a release must not rewrite it. Unlike the
# qualifiers above, which may stand anywhere in the sentence, a floor is the
# phrase around the version itself, so `at least two nodes run velesdb-core
# X.Y.Z` stays a current claim. `since X.Y.Z` is read above. One list for the
# guard and for the release bumper, which asks this module. `\0` stands
# for the version in its sentence; the marks of code and bold around it, a
# package scope before it, brackets and `X+` after it are the page's
# formatting. `or higher-level` is no floor.
FLOOR_BEFORE = r"(?:\bat\s+least|>=|≥)[\s`*_]*(?:@[\w-]+/)?\0"
FLOOR_AFTER = r"(?:\+(?![\w.])|\s*\(?or\s+(?:later|newer|above|higher)(?![\w-]))"
MINIMUM_VERSION_RE = re.compile(FLOOR_BEFORE + r"|\0[`*_]*" + FLOOR_AFTER, re.IGNORECASE)
#: The floor of a stamp or a pin: its grammar never crosses a closing
#: backtick, since the code a reader copies ends there (`` `pip install
#: velesdb==X` or later `` pins X; review r11 N2).
STAMP_FLOOR_RE = re.compile(FLOOR_BEFORE + r"|\0[*_]*" + FLOOR_AFTER, re.IGNORECASE)

# Sentence and paragraph boundaries, used to scope the search above. A version
# number is `1.2.3`, never `1. 2. 3`, so a sentence break cannot fall inside
# one: the period must be followed by whitespace.
SENTENCE_BREAK_RE = re.compile(r"(?<=[.!?])\s")
PARAGRAPH_BREAK_RE = re.compile(r"\n[ \t]*\n")

#: A version, as every shape and claim names it.
VERSION = r"\d+\.\d+\.\d+"
#: Written on a line in a stamp's shape that names an older release on
#: purpose (a migration note, the last release before an API): the line is
#: history, left by the release and read by no reader. It marks from outside
#: code: inside a code span or a fence it is text a reader copies, so it
#: marks nothing, is refused on a line that holds a stamp, and is a mention
#: on any other. The stamp guard lists the marked lines and refuses a marker
#: on a line that holds the current version (under a label too, but not a
#: pre-release of it, which came before it), or on one that holds no shape
#: of the table.
HISTORY_MARKER = "<!-- veles:history -->"
HISTORY_MARKER_RE = re.compile(re.escape(HISTORY_MARKER))


class StampShape(NamedTuple):
    """A shape whose every line is a stamp of `train`, its version in the named group `version`."""

    name: str
    train: str
    pattern: "re.Pattern[str]"
    description: str
    #: A line in the shape, `{V}` standing for its version.
    example: str
    #: Every shape is read by the docs freshness guard and written by the
    #: release's sweep on every page a person reads (Markdown, HTML) of the
    #: registry; a swept one on its scripts and manifests too (never on a
    #: `MANIFEST`, which no claim reads). One that is
    #: not swept names a page's own structure (a JSON body, a roadmap
    #: header), which in a manifest is another package's version.
    swept: bool = False
    #: Where on a page a match is a stamp, if not everywhere: in code
    #: (`in_code_scope`), or outside it (`outside_code_scope`).
    scope: "Callable[[str, re.Match[str]], bool] | None" = None
    #: A release dates the line (its first date) when it moves the version.
    dated: bool = False
    #: False for a shape that names a prefix of the version (the `vN.x`
    #: major): it agrees with every release it is a prefix of.
    exact: bool = True


#: A `Last updated:` header up to the end of its date (`2026-11-09`,
#: `May 1, 2026`), bold or not.
LAST_UPDATED = r"(?i)last updated\*{0,2}:\*{0,2}[ \t]*(?:\d{4}-\d{2}-\d{2}|[a-z]+[ \t]+\d{1,2},[ \t]*\d{4})[ \t]*"


def stamp_shape(name: str, train: str, regex: str, description: str, example: str, **options: object) -> StampShape:
    """A shape from a pattern where `{V}` stands for the version (`swept`, `scope`, `dated`, `exact` as `StampShape`)."""
    return StampShape(name, train, re.compile(regex.replace("{V}", f"(?P<version>{VERSION})")), description, example, **options)


def in_code_scope(text: str, match: "re.Match[str]") -> bool:
    """A stamp in code only (a fenced block, an inline code span): the scope of the install pins."""
    return in_code(text, match.start("version"))


def outside_code_scope(text: str, match: "re.Match[str]") -> bool:
    """A stamp outside code only: a `# … — vX.Y.Z` line in a fence is a comment, not an H1."""
    return not in_code(text, match.start())


def crate_footer_shape(crate: str, train: str = WORKSPACE) -> StampShape:
    """The `` `<crate> vX.Y.Z` `` footer of a crate README, named by its directory."""
    return stamp_shape(
        "crate_footer_stamp", train, r"`" + re.escape(crate) + r" v{V}`", f"`{crate} vX.Y.Z` footer", f"`{crate} v{{V}}`", swept=True
    )


#: The one table of stamp shapes: every version span of a page a person
#: reads (Markdown, the HTML demo) that a release writes, with the shape a
#: crate README's footer takes (`page_shapes`). The bumpers' rules of these
#: formats, the sync check's readers and the docs freshness guard's stamp
#: claims are these patterns; none keeps one of its own. A memory tag is a
#: stamp only where a reader is told to fetch it (a `git` command, a release
#: URL): a tag named in prose names a release, and is prose.
STAMP_SHAPES: "dict[str, StampShape]" = {
    shape.name: shape
    for shape in (
        stamp_shape("md_version_label", WORKSPACE, r"\*\*VelesDB version:\*\*[ \t]*{V}", "`**VelesDB version:** X.Y.Z` label", "> **VelesDB version:** {V}"),
        stamp_shape("doc_toml_header", WORKSPACE, r"(?m)^#[ \t]*Version:[ \t]*{V}", "`# Version: X.Y.Z` line", "# Version: {V}"),
        stamp_shape("doc_guide_version_header", WORKSPACE, r"(?m)^\*Version {V}", "`*Version X.Y.Z` banner", "*Version {V}"),
        # The page's H1 only (a BOM before it kept): a `## …(historical —
        # vX.Y.Z)` heading further down is never the title.
        stamp_shape(
            "md_title_version", WORKSPACE, r"(?m)^\ufeff?#[ \t][^\n]*?[—-][ \t]*v{V}",
            "`# ... — vX.Y.Z` title, an H1 outside code", "# Title — v{V}", scope=outside_code_scope,
        ),
        stamp_shape("ts_sdk_banner", WORKSPACE, r"(?m)^\*\*v{V}\*\*", "`**vX.Y.Z**` banner", "**v{V}**"),
        stamp_shape("applies_to_core", WORKSPACE, r"Applies to:[ \t]*velesdb-core[ \t]+{V}", "`Applies to: velesdb-core X.Y.Z` footer", "Applies to: velesdb-core {V}", swept=True),
        stamp_shape("wasm_cdn_url", WORKSPACE, r"(?<=/)@wiscale/velesdb-wasm@{V}(?![\w.+-])", "`.../@wiscale/velesdb-wasm@X.Y.Z` CDN URL, a path after it or none", "https://unpkg.com/@wiscale/velesdb-wasm@{V}/velesdb_wasm.js", swept=True),
        stamp_shape("doc_health_snippet", WORKSPACE, r'"version":[ \t]*"{V}"', '`"version": "X.Y.Z"` response body', '{"status": "ok", "version": "{V}"}'),
        stamp_shape("deb_download_tag", WORKSPACE, r"cyberlife-coder/VelesDB/releases/download/v{V}/", "`releases/download/vX.Y.Z/` URL", "https://github.com/cyberlife-coder/VelesDB/releases/download/v{V}/"),
        stamp_shape("deb_asset", WORKSPACE, r"\bvelesdb-{V}-amd64\.deb\b", "`velesdb-X.Y.Z-amd64.deb` asset", "sudo dpkg -i velesdb-{V}-amd64.deb"),
        stamp_shape("roadmap_current", WORKSPACE, r"\bcovers v{V} \(current\)", "`covers vX.Y.Z (current)` header", "This roadmap covers v{V} (current)."),
        stamp_shape("applies_to_memory", MEMORY, r"Applies to:[ \t]*velesdb-memory[ \t]+{V}", "`Applies to: velesdb-memory X.Y.Z` footer", "Applies to: velesdb-memory {V}", swept=True),
        stamp_shape("node_readme_crate", MEMORY, r"`velesdb-node v{V}`", "`velesdb-node vX.Y.Z` footer", "`velesdb-node v{V}`", swept=True),
        stamp_shape("node_readme_npm", MEMORY, r"npm `@wiscale/velesdb-memory-node@{V}`", "(npm `@wiscale/velesdb-memory-node@X.Y.Z`) footer", "(npm `@wiscale/velesdb-memory-node@{V}`)", swept=True),
        # In code, where a reader is told to fetch the tag: a `git` command
        # that checks it out, switches to it, clones, fetches it or adds a
        # worktree on it (options, `-C dir` and a `\\` continuation between),
        # `gh release download`, `cargo install --git … --tag`, a release,
        # archive or tree URL.
        stamp_shape(
            "memory_git_tag",
            MEMORY,
            r"(?:(?:\bgit\b[^\n`;&|]*?[ \t](?:checkout|switch|clone|fetch|worktree[ \t]+add)\b"
            r"|\bgh[ \t]+release[ \t]+download\b|\bcargo[ \t]+install\b(?=[^\n`;&|]*--tag))"
            r"(?:[^\n`;&|]|\\\r?\n)*?[ \t=/]"
            r"|/(?:releases/(?:tag|download)|archive/refs/tags|tree)/)velesdb-memory-v{V}\b",
            "`velesdb-memory-vX.Y.Z` tag in a fetch command or a release URL, in code",
            "`git checkout velesdb-memory-v{V}`",
            swept=True,
            scope=in_code_scope,
        ),
        stamp_shape(
            "memory_cadence", MEMORY, r"(?m)^\|\s*\*\*`velesdb-memory`\*\*[^\n]*?cadence \(currently {V}\)",
            "`velesdb-memory` row with `cadence (currently X.Y.Z)`", "| **`velesdb-memory`** | own cadence (currently {V}) |",
        ),
        stamp_shape(
            "roadmap_memory_line", MEMORY, r"(?m)^`velesdb-memory` \({V}\) versions and releases on its own",
            "`velesdb-memory` (X.Y.Z) line opening the memory section", "`velesdb-memory` ({V}) versions and releases on its own",
        ),
        stamp_shape(
            "release_memory_cadence", MEMORY, r"(?m)^\|[^\n]*\|[ \t]*velesdb-memory \({V} cadence, via",
            "`velesdb-memory (X.Y.Z cadence, via ...)` row", "| crates.io | velesdb-memory ({V} cadence, via cargo) |",
        ),
        # The version a `Last updated:` header names right after its date,
        # dated by the release that moves it: in the parenthesis that follows
        # the date, `VelesDB vX.Y.Z` where it names one (the conformance
        # matrix's `(v3.9.0 / VelesDB v1.14.2)` opens with the grammar's
        # version), else its opening `vX.Y.Z`; or `— VelesDB vX.Y.Z` after a
        # dash. A version later on the line (`· Applies to: …`, `feature
        # introduced: VelesDB v2.0.0`) is no header. Swept: a page that
        # carries one is read whether or not it is a target.
        stamp_shape(
            "last_updated_core", WORKSPACE,
            LAST_UPDATED + r"(?:\((?:(?=[^\n)]*\bVelesDB[ \t]+v\d)[^\n)]*?\bVelesDB[ \t]+v|v)|[—–-][ \t]*(?:VelesDB[ \t]+)?v){V}",
            "`Last updated: <date> (vX.Y.Z` header", "Last updated: 2026-01-01 (v{V})", dated=True, swept=True,
        ),
        stamp_shape(
            "last_updated_memory", MEMORY, LAST_UPDATED + r"\([^\n)]*?\bvelesdb-memory[ \t]+{V}",
            "`Last updated: <date> (...; velesdb-memory X.Y.Z)` header", "Last updated: 2026-01-01 (v1.0.0; velesdb-memory {V})",
            dated=True, swept=True,
        ),
        # `applies to vN.x (workspace X.Y.Z)`: the workspace version, and the
        # major it names, written at the major of the release; each in any case.
        stamp_shape("workspace_stamp", WORKSPACE, r"(?i)\bworkspace\s+{V}", "`workspace X.Y.Z` doc stamp, in any case", "(workspace {V})", swept=True),
        stamp_shape(
            "workspace_major", WORKSPACE, r"(?i)\bapplies to v(?P<version>\d+)\.x(?=[ \t]*\(workspace\b)",
            "`applies to vN.x (workspace ...)` major", "applies to v{V}.x (workspace 1.0.0)", swept=True, exact=False,
        ),
    )
}


def _line_of_span(text: str, start: int, end: int) -> "tuple[str, str]":
    """The text of the line around `text[start:end]`, before it and after it."""
    line_start = text.rfind("\n", 0, start) + 1
    line_end = text.find("\n", end)
    return text[line_start:start], text[end : line_end if line_end != -1 else len(text)]


def is_floor(text: str, start: int, end: int) -> bool:
    """Whether the version at `text[start:end]` is stated as a floor, by the grammar right at it."""
    before, after = _line_of_span(text, start, end)
    return STAMP_FLOOR_RE.search(f"{before}\0{after}") is not None


def _markers(text: str, position: int) -> "list[int]":
    """Where the markers of the line holding `position` stand."""
    line_start = text.rfind("\n", 0, position) + 1
    line_end = text.find("\n", position)
    return [m.start() for m in HISTORY_MARKER_RE.finditer(text, line_start, line_end if line_end != -1 else len(text))]


def is_marked_history(text: str, position: int) -> bool:
    """Whether the line holding `position` carries the history marker, outside code."""
    return any(not in_code(text, at) for at in _markers(text, position))


#: The kinds of page that carry stamps. The history marker and the floor
#: grammar are read on a Markdown page only, where a person reads prose
#: around a stamp; on an html or a script page every stamp and pin is
#: current (a stale CDN fallback or `cargo add` there is always a bug).
#: A manifest a TOML reader owns (`doc_sources`: a train's version, the
#: root manifest's core pin) is read by no claim: the registry names it so.
MARKDOWN, HTML, SCRIPT, MANIFEST = "markdown", "html", "script", "manifest"


def page_kind(rel: "str | object") -> str:
    """The kind of the page at `rel`, by its name: a text given with no page is Markdown."""
    name = str(rel).replace("\\", "/").rsplit("/", 1)[-1].lower()
    if not name or name.endswith((".md", ".markdown")):
        return MARKDOWN
    return HTML if name.endswith((".html", ".htm")) else SCRIPT


def stamp_is_current(text: str, match, rel: "str | object" = "") -> bool:
    """Whether a match in a stamp's shape is a current stamp: on a Markdown
    page, neither a floor nor a marked line; on any other page, always."""
    if page_kind(rel) != MARKDOWN:
        return True
    start, end = match.span("version")
    return not is_floor(text, start, end) and not is_marked_history(text, start)


def _pattern(shape: "str | StampShape") -> "re.Pattern[str]":
    return (STAMP_SHAPES[shape] if isinstance(shape, str) else shape).pattern


def shape_matches(shape: "str | StampShape", text: str) -> "list[re.Match[str]]":
    """Every match of a shape on a page, current or not, within the shape's scope."""
    shape = STAMP_SHAPES[shape] if isinstance(shape, str) else shape
    found = shape.pattern.finditer(text)
    return [m for m in found if shape.scope(text, m)] if shape.scope else list(found)


def current_stamps(shape: "str | StampShape", text: str, rel: "str | object" = "") -> "list[re.Match[str]]":
    """Every current line of a shape on the page `rel`: the ones the bumpers write and the readers read."""
    return [m for m in shape_matches(shape, text) if stamp_is_current(text, m, rel)]


def written_version(found: str, version: str) -> str:
    """What a release writes over `found`: `version`, to as many parts as `found` has (`8.2` -> `8.3`)."""
    return ".".join(version.split(".")[: len(found.split("."))])


def write_stamps(shape: "str | StampShape", text: str, version: str, rel: "str | object" = "") -> "tuple[str, int]":
    """The page `rel` with the version of every current stamp of `shape` set to `version`."""
    current = current_stamps(shape, text, rel)
    for m in reversed(current):
        start, end = m.span("version")
        text = text[:start] + written_version(m.group("version"), version) + text[end:]
    return text, len(current)


def page_shapes(rel: str) -> "list[StampShape]":
    """The stamp shapes a page holds: the table's, and a crate README's own
    footer (`crates/<crate>/README.md`, read by the last three parts of its
    path, so an absolute path is read too)."""
    parts = rel.replace("\\", "/").split("/")[-3:]
    shapes = list(STAMP_SHAPES.values())
    if len(parts) == 3 and parts[0] == "crates" and parts[2] == "README.md":
        footer = crate_footer_of(parts[1])
        # The node addon's footer is a shape of the table already.
        if not any(shape.pattern.search(footer.example.replace("{V}", "1.2.3")) for shape in shapes):
            shapes.append(footer)
    return shapes


def crate_footer_of(crate: str) -> StampShape:
    """The footer shape of the README of `crate`, of the train the crate versions with."""
    return crate_footer_shape(crate, MEMORY if crate in ("velesdb-memory", "velesdb-node") else WORKSPACE)


def footer_shape(rel: str) -> "StampShape | None":
    """The crate footer shape of a crate README, or None for any other page."""
    footers = [shape for shape in page_shapes(rel) if shape.name == "crate_footer_stamp"]
    return footers[0] if footers else None


@functools.lru_cache(maxsize=16)
def owned_spans(text: str, rel: str) -> "tuple[tuple[int, int], ...]":
    """The version spans of a page a stamp shape or an install pin owns:
    no prose claim reads them, whatever the sentence around them says."""
    shapes = [m.span("version") for shape in page_shapes(rel) for m in shape_matches(shape, text)]
    return tuple(sorted(shapes + [pin.span("version") for pin in install_pins(text)]))


def _covered(span: "tuple[int, int]", owned: "tuple[tuple[int, int], ...]") -> bool:
    return any(start < span[1] and span[0] < end for start, end in owned)


def _shape_claim(shape: StampShape) -> VersionClaim:
    """The docs freshness guard's claim of a shape: its table pattern, read as a stamp."""
    return VersionClaim(
        shape.name.replace("_", "-"), shape.train, shape.pattern, exact=shape.exact, description=shape.description,
        allow_historical=True, stamp=True, reader=lambda text, _rel: shape_matches(shape, text), scripts=shape.swept,
    )


def _footer_claim(train: str) -> VersionClaim:
    """The claim of a crate README's own footer, on the README of a crate of `train`."""
    def read(text: str, rel: str) -> list:
        footer = footer_shape(rel)
        return shape_matches(footer, text) if footer and footer.train == train else []

    name = "crate-footer-core" if train == WORKSPACE else "crate-footer-memory"
    return VersionClaim(name, train, re.compile(r"`[\w-]+ v(?P<version>\d+\.\d+\.\d+)`"), exact=True,
                        description="`<crate> vX.Y.Z` crate README footer", allow_historical=True, stamp=True, reader=read)


def _pin_claim(name: str, train: str, description: str) -> VersionClaim:
    """An install command that pins a package of `train`: a stamp in its own shape (review r8 N5), read
    as a command (review r9 L-a) on every page the guard sweeps; `doc_install_pins` is the one reader."""
    return VersionClaim(name, train, COMMAND_RE, exact=True, description=description, allow_historical=True, stamp=True,
                        reader=lambda text, rel: [pin for pin in install_pins(text, page_kind(rel) != MARKDOWN) if pin.train == train])


VERSION_CLAIMS: "tuple[VersionClaim, ...]" = (
    *(_shape_claim(shape) for shape in STAMP_SHAPES.values()),
    _footer_claim(WORKSPACE),
    _footer_claim(MEMORY),
    VersionClaim(
        "cargo-pin-core",
        "velesdb-core",
        re.compile(
            # Every crate that versions with the workspace: the Tauri tutorial
            # pinned tauri-plugin-velesdb 4.3.0 beside velesdb-core 8.0.0, two
            # majors apart, and its sample could not compile.
            r'(?:velesdb-(?:core|server|cli|migrate|mobile)|tauri-plugin-velesdb)'
            r'\s*=\s*(?:\{[^}\n]*?version\s*=\s*)?"[\^~=]?(?P<version>\d+(?:\.\d+){0,2})"'
        ),
        exact=False,
        description="Cargo dependency pin `velesdb-core = \"...\"` (or a sibling workspace crate) in a doc snippet",
    ),
    VersionClaim(
        "cargo-pin-memory",
        "velesdb-memory",
        re.compile(
            r'velesdb-memory\s*=\s*(?:\{[^}\n]*?version\s*=\s*)?"[\^~=]?(?P<version>\d+(?:\.\d+){0,2})"'
        ),
        exact=False,
        description="Cargo dependency pin `velesdb-memory = \"...\"` in a doc snippet",
    ),
    VersionClaim(
        "published-packages-core",
        "velesdb-core",
        re.compile(r"\bpublished\s+v(?P<version>\d+\.\d+\.\d+)\s+packages?\b", re.IGNORECASE),
        exact=True,
        description="published VelesDB package version in prose",
        prose=True,
    ),
    VersionClaim(
        "prose-core-version",
        "velesdb-core",
        re.compile(
            r"\b(?:VelesDB|velesdb-(?:core|server|cli|wasm|python|migrate|mobile|sdk)|tauri-plugin-velesdb)"
            # A closing backtick and a table cell border may sit between the
            # name and its version: `velesdb-core` | 5.0.0 survived 8.0.0 in
            # the server README because the version was one cell over.
            r"`?\s*(?:\|\s*)?(?:@|v\s*)?(?P<version>\d+\.\d+\.\d+)\b",
            re.IGNORECASE,
        ),
        exact=True,
        description="current VelesDB product version in prose",
        allow_historical=True,
        prose=True,
    ),
    VersionClaim(
        "prose-memory-version",
        "velesdb-memory",
        re.compile(
            r"\b(?:velesdb-memory(?:-node)?|velesdb-node)"
            r"\s*(?:@|v\s*)?(?P<version>\d+\.\d+\.\d+)\b",
            re.IGNORECASE,
        ),
        exact=True,
        description="current velesdb-memory product version in prose",
        allow_historical=True,
        prose=True,
    ),
    _pin_claim("install-command-core", WORKSPACE, "install command pinning a workspace package"),
    _pin_claim("install-command-memory", MEMORY, "install command pinning a memory-train package"),
)


def page_claims(kind: str, stamps_only: bool = False) -> "list[VersionClaim]":
    """The claims read on a page of `kind`: every stamp shape and pin of both
    trains on every page a person reads (a shape that is not swept stays off
    scripts and manifests), and the prose claims on a Markdown page (unless
    `stamps_only`); none on a manifest a TOML reader owns (`MANIFEST`)."""
    return [claim for claim in VERSION_CLAIMS if _reads(claim, kind, stamps_only)]


def _reads(claim: VersionClaim, kind: str, stamps_only: bool) -> bool:
    if kind == MANIFEST:
        return False
    if claim.prose:
        return kind == MARKDOWN and not stamps_only
    return claim.scripts or kind != SCRIPT


#: A version as the readers take it: its release parts (`X.Y.Z`, or the
#: `X.Y` / `X` a dependency pin or a container tag names), then a PEP 440
#: label in any case (`.postN`, `.devN`, `aN`, `bN`, `rcN`, `+local`;
#: `.POST1` normalizes to `.post1`) or a semver one (`-rc.1`, `+build`).
RELEASE_RE = re.compile(
    r"(?i)(?P<release>\d+(?:\.\d+){0,2})"
    r"(?:(?:\.?(?:post|dev|a|b|rc)\d+)*(?:\+[\w.]+)?|-[0-9A-Za-z.-]+(?:\+[0-9A-Za-z.-]+)?)"
)


#: A label that makes a version a pre-release of its release parts, which
#: sorts below them: a PEP 440 `aN`, `bN` or `rcN`, a `.devN` before any
#: `.postN`, or a semver `-…` (`8.2.0rc1`, `8.2.0.dev1`, `8.2.0-rc.1`).
PRE_RELEASE_RE = re.compile(r"(?i)(?:-|\.?(?:a|b|rc|dev)\d)")


class UnreadableVersion(ValueError):
    """A value a reader took that has no release parts: refused by name."""


def release_parts(version: str) -> "tuple[int, ...] | None":
    """The release parts of a version (`8.1.0.post1` -> (8, 1, 0)), or None when it has none."""
    m = RELEASE_RE.fullmatch(version)
    return tuple(int(part) for part in m.group("release").split(".")) if m else None


def release_order(version: str) -> "tuple[tuple[int, ...], int]":
    """Where `version` sorts among the releases: its release parts, then 0
    for a pre-release of them (below the release) and 1 for the release
    itself under any other label (`.postN`, `+local`). Two pre-releases of
    one release are not ordered between themselves."""
    m = RELEASE_RE.fullmatch(version)
    pre = m is not None and PRE_RELEASE_RE.match(version, m.end("release")) is not None
    return _parts(version), 0 if pre else 1


def _parts(version: str) -> "tuple[int, ...]":
    parts = release_parts(version)
    if parts is None:
        raise UnreadableVersion(
            f"{version!r} is no version: X.Y.Z (or X.Y), with an optional .postN, .devN, rcN, +local or -pre label"
        )
    return parts


def version_above(found: str, current: str) -> bool:
    """Whether `found` is after `current`, on the release parts `found` names (`8.3` is after `8.2.0`, `8.2.0.post1` is not)."""
    parts = _parts(found)
    return parts > _parts(current)[: len(parts)]


def pin_agrees(pin: str, actual: str) -> bool:
    """A dependency pin may be shorter than the manifest version but must not
    contradict it: `4` and `4.0` agree with `4.0.0`, `3.2` does not."""
    pin_parts, actual_parts = _parts(pin), _parts(actual)
    return pin == ".".join(map(str, pin_parts)) and actual_parts[: len(pin_parts)] == pin_parts


def _sentence_bounds(text: str, match: "re.Match[str]") -> "tuple[int, int]":
    """Where the prose a historical qualifier may live in starts and ends, for one match.

    Scoped to the sentence around the match, not to the physical line. Prose
    wraps: `supported since velesdb-memory` can end one line and `0.14.1` open
    the next, and a line-scoped window reads that second line alone, finds no
    qualifier, and calls a correctly-framed reference stale. Bounded by the
    enclosing paragraph so a qualifier in a neighbouring one never leaks in.
    """
    para_start = 0
    for brk in PARAGRAPH_BREAK_RE.finditer(text, 0, match.start()):
        para_start = brk.end()
    para_break = PARAGRAPH_BREAK_RE.search(text, match.end())
    para_end = para_break.start() if para_break else len(text)

    start = para_start
    for boundary in SENTENCE_BREAK_RE.finditer(text, para_start, match.start()):
        start = boundary.end()
    boundary = SENTENCE_BREAK_RE.search(text, match.end(), para_end)
    return start, boundary.start() if boundary else para_end


def is_historical_version_reference(text: str, match: "re.Match[str]") -> bool:
    """Whether its sentence frames a version as historical, or the phrase right around it as a floor."""
    start, end = _sentence_bounds(text, match)
    return bool(HISTORICAL_VERSION_CONTEXT_RE.search(text[start:end])) or is_minimum_version_reference(text, match)


def is_minimum_version_reference(text: str, match: "re.Match[str]") -> bool:
    """Whether the phrase right around a version, in its sentence, states it as a floor."""
    start, end = _sentence_bounds(text, match)
    return MINIMUM_VERSION_RE.search(f"{text[start : match.start()]}\0{text[match.end() : end]}") is not None


def claim_matches(claim: VersionClaim, text: str, rel: str = "") -> list:
    """Every match of a claim on the page `rel`, current or not: its reader's,
    or its pattern's outside the spans a stamp shape or an install pin owns."""
    if claim.reader:
        return claim.reader(text, rel)
    owned = owned_spans(text, rel)
    return [m for m in claim.pattern.finditer(text) if not _covered(m.span("version"), owned)]


def claim_is_historical(claim: VersionClaim, text: str, match, rel: str = "") -> bool:
    """Whether a claim's match names its version as history or a floor: a
    stamp shape by `stamp_is_current` (the marker or the floor grammar,
    never a word around it); any other claim by the marker on its line of
    a Markdown page, then, for one that admits history in words, by its sentence."""
    if claim.stamp:
        return claim.allow_historical and not stamp_is_current(text, match, rel)
    if page_kind(rel) == MARKDOWN and is_marked_history(text, match.start("version")):
        return True
    return claim.allow_historical and is_historical_version_reference(text, match)


def false_claim(claim: VersionClaim, text: str, match: "re.Match[str]", actual: str, rel: str = "") -> bool:
    """Whether `match` is a current claim the manifest does not hold, or a
    history or floor above the current version: a release that has not run
    introduced nothing, and a minimum no release up to now meets is false."""
    found = match.group("version")
    if found == actual if claim.exact and getattr(match, "exact", True) else pin_agrees(found, actual):
        return False
    if not claim_is_historical(claim, text, match, rel):
        return True
    try:
        return version_above(found, actual)
    except UnreadableVersion:
        return True


def _stamps(text: str, rel: str) -> "list[tuple[str, object]]":
    """Every stamp of a page, current or not: (train, the match of a shape or a pin)."""
    return [(shape.train, m) for shape in page_shapes(rel) for m in shape_matches(shape, text)] + [
        (pin.train, pin) for pin in install_pins(text, script=page_kind(rel) != MARKDOWN)
    ]


def _order_refusal(found: str, current: "str | None", what: str, train: str) -> "str | None":
    """Why a floor or a marked line is refused on its version: above the current one, or no version at all."""
    try:
        above = current is not None and version_above(found, current)
    except UnreadableVersion as unreadable:
        return str(unreadable)
    return f"{found} is {what} above the current {train} version {current}: it names a release that has not run" if above else None


def _line_number(text: str, position: int) -> int:
    return text.count("\n", 0, position) + 1


def _above_refusals(text: str, stamps: "list[tuple[str, object]]", versions: "dict[str, str | None]") -> "list[tuple[int, str]]":
    """A refusal for each floor or history line above the current version of its train (review r11 L2)."""
    found = []
    for train, m in stamps:
        if stamp_is_current(text, m):
            continue
        what = "a floor" if is_floor(text, *m.span("version")) else "marked as history"
        why = _order_refusal(m.group("version"), versions.get(train), what, train)
        if why:
            found.append((_line_number(text, m.start("version")), why))
    return found


def _marker_refusals(number: int, held: "list[tuple[str, str]]", versions: "dict[str, str | None]") -> "list[str]":
    """Why the marker on line `number`, over the stamps `held` there, is refused, if it is."""
    if not held:
        return [f"{number}: the history marker holds no stamp shape, pin or version claim; remove it"]
    return [
        f"{number}: the history marker marks {_as_current(version, current)} as history; "
        "a line at the current version is a stamp"
        for version, current in sorted({(version, versions.get(train)) for train, version in held if _is_current(version, versions.get(train))})
    ]


def _is_current(version: str, current: "str | None") -> bool:
    """Whether `version` is the current release under a label (`8.2.0.post1`
    and `8.2.0+cpu` are 8.2.0), not a pre-release of it, which sorts below it
    and is history (`8.2.0-rc.1`, `8.2.0rc1`, `8.2.0.dev1`): full release
    ordering, `release_order`."""
    if current is None or release_parts(version) is None or release_parts(version) != release_parts(current):
        return False
    return release_order(version) >= release_order(current)


def _as_current(version: str, current: str) -> str:
    return f"the current version {version}" if version == current else f"{version}, the release of the current version {current},"


def _code_marker_refusals(number: int, held: "list[tuple[str, str]]") -> "list[str]":
    """The refusal of a marker that stands in code on a line holding a stamp: a reader would copy it."""
    return [f"{number}: the history marker stands inside code, where a reader copies it; write it after the code"] if held else []


def _foreign_marker(number: int, kind: str) -> str:
    """The refusal of a marker on a page that is not Markdown."""
    return (
        f"{number}: `{HISTORY_MARKER}` is a Markdown marker; on {'an' if kind == HTML else 'a'} {kind} page every "
        "stamp and pin is current: remove the marker and run the bumper of its train"
    )


def _marked_lines(text: str) -> "Iterator[tuple[int, int, int, bool]]":
    """Each line carrying the marker: its number, span, and whether a marker on it stands outside code."""
    start = 0
    for number, line in enumerate(text.split("\n"), start=1):
        markers = [start + m.start() for m in HISTORY_MARKER_RE.finditer(line)]
        if markers:
            yield number, start, start + len(line), any(not in_code(text, where) for where in markers)
        start += len(line) + 1


def history_marks(text: str, rel: str, versions: "dict[str, str | None]") -> "tuple[list[int], list[str]]":
    """The lines of a page that carry `HISTORY_MARKER` outside code, and a
    refusal (`<line>: <why>`) for each marker that holds no stamp shape,
    marks a stamp at the current version of its train as history, or stands
    in code on a line that holds a stamp, and for each floor or history
    above the current version of its train. On a page that is not Markdown
    the marker is refused by name: every stamp there is current."""
    if page_kind(rel) != MARKDOWN:
        return [], [_foreign_marker(number, page_kind(rel)) for number, *_ in _marked_lines(text)]
    return _markdown_marks(text, rel, versions)


def _versions_at(text: str, rel: str, stamps: "list[tuple[str, object]]") -> "list[tuple[str, int, str]]":
    """(train, offset, version) of each stamp of a page and of each version a claim in words names."""
    worded = [(claim.crate, m) for claim in VERSION_CLAIMS if not claim.stamp for m in claim_matches(claim, text, rel)]
    return [(train, m.start("version"), m.group("version")) for train, m in stamps + worded]


def _markdown_marks(text: str, rel: str, versions: "dict[str, str | None]") -> "tuple[list[int], list[str]]":
    """`history_marks` on a Markdown page, where the marker is read."""
    stamps = _stamps(text, rel)
    at = _versions_at(text, rel, stamps)
    marked, refusals = [], []
    for number, start, end, outside in _marked_lines(text):
        held = [(train, version) for train, where, version in at if start <= where <= end]
        if outside:
            marked.append(number)
            refusals += _marker_refusals(number, held, versions)
        else:
            refusals += _code_marker_refusals(number, held)
    refusals += [f"{number}: {why}" for number, why in sorted(_above_refusals(text, stamps, versions))]
    return marked, refusals
