"""How a version named in the documentation reads: a claim of the current
version, history, or a floor.

The claim shapes the docs freshness guard (`check-doc-freshness.py --guard
versions`) polices, and the one reading of "historical" and "floor" that the
guard, the release bumper (`bump_version.py`) and the sync check
(`check-version-sync.py`) share. Kept apart from the guard's file walking so
each reads as one thing.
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
    #: A stamp shape, not prose: history only by its own line
    #: (`is_historical_stamp`), never by the sentence around it.
    stamp: bool = False
    #: Reads the claim's matches when one pattern cannot (an install command
    #: read token by token); `pattern` then locates the candidates only.
    reader: "Callable[[str], list] | None" = None


# Old versions remain useful when the prose makes their historical role
# explicit. A bare old product version has no such protection: readers see it
# as the version this current page describes.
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


VERSION_CLAIMS: "tuple[VersionClaim, ...]" = (
    VersionClaim(
        "applies-to-core",
        "velesdb-core",
        re.compile(r"Applies to:\s*velesdb-core\s+(\d+\.\d+\.\d+)"),
        exact=True,
        description="`Applies to: velesdb-core X.Y.Z` doc stamp",
    ),
    VersionClaim(
        "applies-to-memory",
        "velesdb-memory",
        re.compile(r"Applies to:\s*velesdb-memory\s+(\d+\.\d+\.\d+)"),
        exact=True,
        description="`Applies to: velesdb-memory X.Y.Z` doc stamp",
    ),
    VersionClaim(
        "workspace-version-stamp",
        "velesdb-core",
        re.compile(r"workspace\s+(\d+\.\d+\.\d+)"),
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
            r'\s*=\s*(?:\{[^}\n]*?version\s*=\s*)?"[\^~=]?(\d+(?:\.\d+){0,2})"'
        ),
        exact=False,
        description="Cargo dependency pin `velesdb-core = \"...\"` (or a sibling workspace crate) in a doc snippet",
    ),
    VersionClaim(
        "cargo-pin-memory",
        "velesdb-memory",
        re.compile(
            r'velesdb-memory\s*=\s*(?:\{[^}\n]*?version\s*=\s*)?"[\^~=]?(\d+(?:\.\d+){0,2})"'
        ),
        exact=False,
        description="Cargo dependency pin `velesdb-memory = \"...\"` in a doc snippet",
    ),
    VersionClaim(
        "memory-git-tag",
        "velesdb-memory",
        re.compile(r"velesdb-memory-v(\d+\.\d+\.\d+)"),
        exact=True,
        description="`velesdb-memory-vX.Y.Z` git tag reference",
        allow_historical=True,
        stamp=True,
    ),
    VersionClaim(
        "published-packages-core",
        "velesdb-core",
        re.compile(r"\bpublished\s+v(\d+\.\d+\.\d+)\s+packages?\b", re.IGNORECASE),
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
            r"`?\s*(?:\|\s*)?(?:@|v\s*)?(\d+\.\d+\.\d+)\b",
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
            r"\s*(?:@|v\s*)?(\d+\.\d+\.\d+)\b",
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


def _line_around(text: str, match: "re.Match[str]") -> "tuple[str, str]":
    """The text of the version's line before and after its version (group 1)."""
    start = text.rfind("\n", 0, match.start(1)) + 1
    end = text.find("\n", match.end(1))
    return text[start : match.start(1)], text[match.end(1) : end if end != -1 else len(text)]


def is_historical_stamp(text: str, match: "re.Match[str]") -> bool:
    """Whether a match in a stamp's shape names its version as history or as a floor.

    The one owner of that question for every stamp shape: the bumper's rules
    that rewrite every current line of a shape, the sync check's readers,
    the stamp guard that holds what the bumper writes, and the docs
    freshness guard's stamp claims. A stamp is a line, not prose, so only its
    own line is read: a qualifier written on it before the version
    (`(historical — v1.14.0)`, `since velesdb-memory-v0.8.0`), or a floor
    around the version (`8.1.0 or later`). A sentence beside a stamp leaves
    it a stamp, and a stale copy is a stamp whatever its neighbours say
    (review r9 M1, M2).
    """
    before, after = _line_around(text, match)
    return bool(HISTORICAL_VERSION_CONTEXT_RE.search(before)) or MINIMUM_VERSION_RE.search(f"{before}\0{after}") is not None


def claim_is_historical(claim: VersionClaim, text: str, match: "re.Match[str]") -> bool:
    """Whether a claim's match names its version as history or a floor: by its
    line for a stamp shape, by its sentence for prose; never for a claim
    that admits no history."""
    if not claim.allow_historical:
        return False
    return (is_historical_stamp if claim.stamp else is_historical_version_reference)(text, match)


def false_claim(claim: VersionClaim, text: str, match: "re.Match[str]", actual: str) -> bool:
    """Whether `match` is a current claim the manifest does not hold, or a
    history or floor above the current version: a release that has not run
    introduced nothing, and a minimum no release up to now meets is false."""
    found = match.group(1)
    if found == actual if claim.exact else pin_agrees(found, actual):
        return False
    if not claim_is_historical(claim, text, match):
        return True
    parts = [int(part) for part in found.split(".")]
    return parts > [int(part) for part in actual.split(".")][: len(parts)]
