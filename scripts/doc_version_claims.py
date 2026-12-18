"""How a version named in the documentation reads: a stamp, a claim of the
current version, history, or a floor.

Two kinds of line hold a version, and they are read apart:

* A line in a stamp's shape (`STAMP_SHAPES`): the one table of those shapes,
  each with a named `version` group, which the stamp guard, the sync check,
  the docs freshness guard and both release bumpers read. Such a line is
  current whatever words surround it. It is not current only when its
  version is a floor, by the grammar right at the version (`or later`, `+`,
  `>=`, `at least`), or when the line carries `HISTORY_MARKER`. No word
  around a stamp is read as history (docs round 17 item 18).
* Prose: the claims of `VERSION_CLAIMS` that are no stamp, read with the
  sentence around them, where a qualifier (`introduced in`, `since`) makes
  a version history.
"""

from __future__ import annotations

import re
from typing import Callable, NamedTuple

from doc_install_pins import COMMAND_RE, install_pins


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
    #: Reads the claim's matches when one pattern cannot (an install command
    #: read token by token); `pattern` then locates the candidates only.
    reader: "Callable[[str], list] | None" = None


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
MINIMUM_VERSION_RE = re.compile(
    r"(?:\bat\s+least|>=|≥)[\s`*_]*(?:@[\w-]+/)?\0"
    r"|\0[`*_]*(?:\+(?![\w.])|\s*\(?or\s+(?:later|newer|above|higher)(?![\w-]))",
    re.IGNORECASE,
)

# Sentence and paragraph boundaries, used to scope the search above. A version
# number is `1.2.3`, never `1. 2. 3`, so a sentence break cannot fall inside
# one: the period must be followed by whitespace.
SENTENCE_BREAK_RE = re.compile(r"(?<=[.!?])\s")
PARAGRAPH_BREAK_RE = re.compile(r"\n[ \t]*\n")

#: A version, as every shape and claim names it.
VERSION = r"\d+\.\d+\.\d+"
#: The trains: the manifest each one's version is read from.
WORKSPACE, MEMORY = "velesdb-core", "velesdb-memory"
#: Written on a line in a stamp's shape that names an older release on
#: purpose (a migration note, the last release before an API): the line is
#: history, left by the release and read by no reader. The stamp guard
#: counts these lines and refuses one on a line that holds the current
#: version, or on one that holds no shape of the table.
HISTORY_MARKER = "<!-- veles:history -->"
#: The marker, not a page's mention of it in an inline code span.
HISTORY_MARKER_RE = re.compile(r"(?<!`)" + re.escape(HISTORY_MARKER) + r"(?!`)")


class StampShape(NamedTuple):
    """A shape whose every line is a stamp of `train`, its version in the named group `version`."""

    name: str
    train: str
    pattern: "re.Pattern[str]"
    description: str


def stamp_shape(name: str, train: str, regex: str, description: str) -> StampShape:
    """A shape from a pattern where `{V}` stands for the version."""
    return StampShape(name, train, re.compile(regex.replace("{V}", f"(?P<version>{VERSION})")), description)


def crate_footer_shape(crate: str, train: str = WORKSPACE) -> StampShape:
    """The `` `<crate> vX.Y.Z` `` footer of a crate README, named by its directory."""
    return stamp_shape("crate_footer_stamp", train, r"`" + re.escape(crate) + r" v{V}`", f"`{crate} vX.Y.Z` footer")


#: The one table of stamp shapes. The bumper's rules of these formats, the
#: sync check's readers and the docs freshness guard's memory tag claim are
#: these patterns; none keeps one of its own. A memory tag is a stamp only
#: where a reader is told to fetch it (a `git` command, a release URL): a
#: tag named in prose names a release, and is prose.
STAMP_SHAPES: "dict[str, StampShape]" = {
    shape.name: shape
    for shape in (
        stamp_shape("md_version_label", WORKSPACE, r"\*\*VelesDB version:\*\*[ \t]*{V}", "`**VelesDB version:** X.Y.Z` label"),
        stamp_shape("doc_toml_header", WORKSPACE, r"(?m)^#[ \t]*Version:[ \t]*{V}", "`# Version: X.Y.Z` line"),
        stamp_shape("doc_guide_version_header", WORKSPACE, r"(?m)^\*Version {V}", "`*Version X.Y.Z` banner"),
        # The page's H1 only (a BOM before it kept): a `## …(historical —
        # vX.Y.Z)` heading further down is never the title.
        stamp_shape("md_title_version", WORKSPACE, r"(?m)^\ufeff?#[ \t][^\n]*?[—-][ \t]*v{V}", "`# ... — vX.Y.Z` title"),
        stamp_shape("ts_sdk_banner", WORKSPACE, r"(?m)^\*\*v{V}\*\*", "`**vX.Y.Z**` banner"),
        stamp_shape("node_readme_crate", MEMORY, r"`velesdb-node v{V}`", "`velesdb-node vX.Y.Z` footer"),
        stamp_shape("node_readme_npm", MEMORY, r"@wiscale/velesdb-memory-node@{V}", "`@wiscale/velesdb-memory-node@X.Y.Z` footer"),
        stamp_shape(
            "memory_git_tag",
            MEMORY,
            r"(?:\bgit[ \t]+(?:checkout|switch)[ \t]+(?:--detach[ \t]+)?"
            r"|\bgit[ \t]+clone\b[^\n`]*?(?:--branch|-b)(?:[ \t]+|=)"
            r"|/releases/(?:tag|download)/)velesdb-memory-v{V}\b",
            "`velesdb-memory-vX.Y.Z` tag in a git command or a release URL",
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
    return MINIMUM_VERSION_RE.search(f"{before}\0{after}") is not None


def is_marked_history(text: str, position: int) -> bool:
    """Whether the line holding `position` carries the history marker."""
    before, after = _line_of_span(text, position, position)
    return HISTORY_MARKER_RE.search(before + after) is not None


def stamp_is_current(text: str, match) -> bool:
    """Whether a match in a stamp's shape is a current stamp: neither a floor nor a marked line."""
    start, end = match.span("version")
    return not is_floor(text, start, end) and not is_marked_history(text, start)


def _pattern(shape: "str | StampShape") -> "re.Pattern[str]":
    return (STAMP_SHAPES[shape] if isinstance(shape, str) else shape).pattern


def current_stamps(shape: "str | StampShape", text: str) -> "list[re.Match[str]]":
    """Every current line of a shape on a page: the ones the bumpers write and the readers read."""
    return [m for m in _pattern(shape).finditer(text) if stamp_is_current(text, m)]


def write_stamps(shape: "str | StampShape", text: str, version: str) -> "tuple[str, int]":
    """The page with the version of every current stamp of `shape` set to `version`."""
    current = current_stamps(shape, text)
    for m in reversed(current):
        start, end = m.span("version")
        text = text[:start] + version + text[end:]
    return text, len(current)


VERSION_CLAIMS: "tuple[VersionClaim, ...]" = (
    VersionClaim(
        "applies-to-core",
        "velesdb-core",
        re.compile(r"Applies to:\s*velesdb-core\s+(?P<version>\d+\.\d+\.\d+)"),
        exact=True,
        description="`Applies to: velesdb-core X.Y.Z` doc stamp",
    ),
    VersionClaim(
        "applies-to-memory",
        "velesdb-memory",
        re.compile(r"Applies to:\s*velesdb-memory\s+(?P<version>\d+\.\d+\.\d+)"),
        exact=True,
        description="`Applies to: velesdb-memory X.Y.Z` doc stamp",
    ),
    VersionClaim(
        "workspace-version-stamp",
        "velesdb-core",
        re.compile(r"workspace\s+(?P<version>\d+\.\d+\.\d+)"),
        exact=True,
        description="`workspace X.Y.Z` doc stamp",
    ),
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
        "memory-git-tag",
        "velesdb-memory",
        STAMP_SHAPES["memory_git_tag"].pattern,
        exact=True,
        description=STAMP_SHAPES["memory_git_tag"].description,
        allow_historical=True,
        stamp=True,
    ),
    VersionClaim(
        "published-packages-core",
        "velesdb-core",
        re.compile(r"\bpublished\s+v(?P<version>\d+\.\d+\.\d+)\s+packages?\b", re.IGNORECASE),
        exact=True,
        description="published VelesDB package version in prose",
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
    ),
    VersionClaim(
        "install-command-core",
        "velesdb-core",
        # An install command that pins a workspace package is a stamp in its
        # own shape (review r8 N5), read as a command (review r9 L-a): every
        # requirement, image and crate version it pins, on every page
        # `scanned_doc_files` sweeps. `doc_install_pins` is the one reader.
        COMMAND_RE,
        exact=True,
        description="install command pinning a workspace package",
        allow_historical=True,
        stamp=True,
        reader=install_pins,
    ),
)


def pin_agrees(pin: str, actual: str) -> bool:
    """A dependency pin may be shorter than the manifest version but must not
    contradict it: `4` and `4.0` agree with `4.0.0`, `3.2` does not."""
    pin_parts = pin.split(".")
    actual_parts = actual.split(".")
    if len(pin_parts) > len(actual_parts):
        return False
    return actual_parts[: len(pin_parts)] == pin_parts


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


def claim_matches(claim: VersionClaim, text: str) -> list:
    """Every match of a claim on a page, current or not: its reader's, or its pattern's."""
    return claim.reader(text) if claim.reader else list(claim.pattern.finditer(text))


def claim_is_historical(claim: VersionClaim, text: str, match) -> bool:
    """Whether a claim's match names its version as history or a floor: a
    stamp shape by `stamp_is_current` (the marker or the floor grammar,
    never a word around it), prose by its sentence; never for a claim that
    admits no history."""
    if not claim.allow_historical:
        return False
    if claim.stamp:
        return not stamp_is_current(text, match)
    return is_historical_version_reference(text, match)


def false_claim(claim: VersionClaim, text: str, match: "re.Match[str]", actual: str) -> bool:
    """Whether `match` is a current claim the manifest does not hold, or a
    history or floor above the current version: a release that has not run
    introduced nothing, and a minimum no release up to now meets is false."""
    found = match.group("version")
    if found == actual if claim.exact else pin_agrees(found, actual):
        return False
    if not claim_is_historical(claim, text, match):
        return True
    parts = [int(part) for part in found.split(".")]
    return parts > [int(part) for part in actual.split(".")][: len(parts)]


def page_shapes(rel: str) -> "list[StampShape]":
    """The stamp shapes a page holds: the table's, and a crate README's own footer."""
    parts = rel.split("/")
    shapes = list(STAMP_SHAPES.values())
    if len(parts) == 3 and parts[0] == "crates" and parts[2] == "README.md":
        shapes.append(crate_footer_shape(parts[1], MEMORY if parts[1] in ("velesdb-memory", "velesdb-node") else WORKSPACE))
    return shapes


def _stamps(text: str, rel: str) -> "list[tuple[str, int, str]]":
    """Every match of a stamp shape on a page, current or not: (train, where its version is, the version)."""
    found = [(shape.train, m.start("version"), m.group("version")) for shape in page_shapes(rel) for m in shape.pattern.finditer(text)]
    return found + [(WORKSPACE, pin.start("version"), pin.group("version")) for pin in install_pins(text)]


def _marker_refusals(number: int, held: "list[tuple[str, str]]", versions: "dict[str, str | None]") -> "list[str]":
    """Why the marker on line `number`, over the stamps `held` there, is refused, if it is."""
    if not held:
        return [f"{number}: the history marker holds no stamp shape; remove it"]
    return [
        f"{number}: the history marker marks the current version {version} as history; "
        "a line at the current version is a stamp"
        for version in sorted({version for train, version in held if versions.get(train) == version})
    ]


def history_marks(text: str, rel: str, versions: "dict[str, str | None]") -> "tuple[int, list[str]]":
    """How many lines of a page carry `HISTORY_MARKER`, and a refusal
    (`<line>: <why>`) for each marker that holds no stamp shape or marks a
    stamp at the current version of its train as history."""
    stamps, marked, refusals, start = _stamps(text, rel), 0, [], 0
    for number, line in enumerate(text.split("\n"), start=1):
        end = start + len(line)
        if HISTORY_MARKER_RE.search(line):
            marked += 1
            held = [(train, version) for train, at, version in stamps if start <= at <= end]
            refusals += _marker_refusals(number, held, versions)
        start = end + 1
    return marked, refusals
