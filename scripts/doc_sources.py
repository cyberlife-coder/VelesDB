"""The one reader of the files the version tools read, and their one error boundary.

The stamp guard, the sync check, the docs freshness guard and both release
bumpers read pages, JSON documents and the two manifests that own a
version; the release check, the wizard packager and the memory upgrade
guard read a train's version from its manifest. Each read goes through this module, so a file they cannot read is
one named refusal with its path (`UnreadableSource`): a page that is not
UTF-8, a file that is missing or a directory, a document that is not JSON,
holds another type than its reader expects at a key it reads
(`check_shape`: a list where an object is, a string where a list is) or is
nested deeper than the parser recurses, a manifest that is not TOML, has no
table for its train, inherits the workspace's version or declares none, or
whose version has no release parts (`version = "banana"`), or a file the
system will not open. A train's version is its manifest's table's own
`version` key -- `[workspace.package]` for the workspace, `[package]` for
the memory crate -- read by `tomllib`, never the first `version = "..."`
line of the file, and `version_span` is where a bumper writes it. `run` is
the boundary each tool's entry point goes through: a refusal is printed on
one line, named by the tool and the path, and the tool exits 1, never with
a traceback. A rule that cannot apply to a file it reads (a `RuntimeError`
naming it) is reported the same way.
"""

from __future__ import annotations

import json
import os
import re
import stat
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import Callable

from doc_version_claims import MEMORY, WORKSPACE, UnreadableVersion, release_parts

#: The manifest that owns the version of each train, relative to the root.
MANIFESTS = {WORKSPACE: "Cargo.toml", MEMORY: "crates/velesdb-memory/Cargo.toml"}
#: The table of each train's manifest its version is the `version` key of.
TABLES = {WORKSPACE: ("workspace", "package"), MEMORY: ("package",)}
#: Why a train's table cannot inherit its version: the memory crate versions
#: on its own, and the workspace's table is the one every member inherits from.
INHERITED = {
    WORKSPACE: "declares `version.workspace = true` in {table}, the table every member inherits from: "
    "the workspace's own version is written there, as `version = \"X.Y.Z\"`",
    MEMORY: "inherits the workspace version (`version.workspace = true` in {table}); the {train} train needs its own",
}
#: A `version = "..."` line: where a bumper may write a version, once
#: `tomllib` reads a probe written there as the version of the table.
VERSION_LINE_RE = re.compile(r'^[ \t]*version[ \t]*=[ \t]*"([^"\\]*)"', re.MULTILINE)
#: The root manifest's pin of the workspace's own path dependency,
#: `velesdb-core = { path = "crates/velesdb-core", version = "X.Y.Z" }`,
#: which a workspace release moves with the workspace (`cargo_dep_pin`).
CORE_PIN = ("workspace", "dependencies", "velesdb-core", "version")
#: An exact version, as a release writes it: `X.Y.Z`, an optional
#: pre-release and build label, no requirement operator (`=`, `^`, `~`).
EXACT_VERSION_RE = re.compile(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?")
#: A `version = "..."` assignment where it stands, an inline table's too
#: (never `rust-version`).
VERSION_VALUE_RE = re.compile(r'(?<![\w-])version[ \t]*=[ \t]*"([^"\\]*)"')


class UnreadableSource(ValueError):
    """A file a version tool cannot read, named with its path."""

    def __init__(self, path: "Path | str", reason: str) -> None:
        super().__init__(f"{path}: {reason}")


class UnwritableSource(ValueError):
    """A page a bumper cannot write, named with its path."""

    def __init__(self, path: "Path | str", reason: str) -> None:
        super().__init__(f"{path}: {reason}")


def decode(data: bytes, where: "Path | str") -> str:
    """`data` read as UTF-8, the file it came from named when it is not."""
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as error:
        raise UnreadableSource(where, f"is not UTF-8 (byte {error.start}: {error.reason})") from None


#: A line end as a file writes it.
LINE_END_RE = re.compile(r"\r\n|\r|\n")


def _raw(path: Path) -> str:
    """The text of `path`, read as UTF-8, its line ends as they are written."""
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        raise UnreadableSource(path, "it is missing") from None
    except IsADirectoryError:
        raise UnreadableSource(path, "it is a directory") from None
    except OSError as error:
        raise UnreadableSource(path, f"the system will not open it ({error.strerror or error})") from None
    return decode(data, path)


def read_page(path: Path) -> str:
    """The text of `path`, read as UTF-8, each line end (CRLF, CR or LF)
    read as LF, so a rule matches a page whatever its ends: `write_page`
    writes each line back with the end it had."""
    return LINE_END_RE.sub("\n", _raw(path))


def with_line_ends(raw: str, text: str) -> str:
    """`text` (LF ends) with the line ends of `raw`, the file it was read
    from: line for line when it holds as many lines, else the end most of
    `raw`'s lines have."""
    ends = LINE_END_RE.findall(raw)
    lines = text.split("\n")
    if len(ends) != len(lines) - 1:
        ends = [max(("\n", "\r\n", "\r"), key=ends.count)] * (len(lines) - 1)
    return "".join(line + end for line, end in zip(lines, ends + [""]))


def write_page(path: Path, text: str) -> bool:
    """Write `text` (as `read_page` reads a page) to `path`, each line with
    the end it has there, when it differs; whether it was written. The page
    is replaced at once (`_replace`); a release across pages is not, and a
    rerun completes it."""
    raw = _raw(path)
    if LINE_END_RE.sub("\n", raw) == text:
        return False
    _replace(path, with_line_ends(raw, text).encode("utf-8"))
    return True


def writable(path: Path) -> Path:
    """The file `path` names, through a symbolic link, refused by name when
    a release may not replace it, before the release writes anything.

    The policy: a page whose mode grants no write (0444) is read-only, and
    refused even when the runner, root, could write it; a page is replaced
    by a rename in its directory (`_replace`), so the runner must write and
    search that directory; and a page with more than one hard link is
    refused, since the rename would leave its other names on the old text;
    and a page whose owner and group the runner cannot give its replacement
    is refused (`_check_owner`). A page on a read-only filesystem is refused here too, root's included:
    `os.access` answers EROFS for a write there. One case is not seen here:
    an append-only file (`chattr +a`), which only the rename finds, so it is
    refused when its turn comes, as it was."""
    target = Path(os.path.realpath(path))
    links = target.stat().st_nlink
    if not target.stat().st_mode & 0o222 or not os.access(target, os.W_OK):
        raise UnwritableSource(path, "it is read-only")
    if not os.access(target.parent, os.W_OK | os.X_OK):
        raise UnwritableSource(path, f"its directory {target.parent} may not be written")
    if links > 1:
        raise UnwritableSource(path, f"it has {links} hard links, and replacing it would leave the others on the old text")
    _check_owner(path, target)
    return target


def _check_owner(path: Path, target: Path) -> None:
    """`path` refused when its replacement cannot take the owner and group of
    `target`. A page that has the runner's own needs no check; for any other
    the system is asked, with an empty replacement, removed at once."""
    page = target.stat()
    if not hasattr(os, "geteuid") or (page.st_uid, page.st_gid) == (os.geteuid(), os.getegid()):
        return
    Path(_copy_of(path, target, b"")).unlink()


class _OwnerLost(Exception):
    """The replacement of a page cannot take the page's owner and group."""


def _replace(path: Path, data: bytes) -> None:
    """`path` replaced by `data` at once, as `write_bytes` would write it
    (through a symbolic link, the link left a link; never over a read-only
    page): written to a temporary file beside the file it names, synced,
    then renamed over it (`os.replace`). A failed write leaves the page as
    it was and no temporary file; a run killed between the sync and the
    rename leaves the page as it was and a `.<page>.*.tmp` beside it. The
    page keeps its mode, and its owner and group: a file a run creates is
    the runner's, so the replacement is given the page's (`os.chown`), and a
    page whose owner or group the runner cannot give it is refused by name,
    as it was."""
    target = writable(path)
    temporary = _copy_of(path, target, data)
    try:
        os.replace(temporary, target)
    except BaseException as error:
        Path(temporary).unlink(missing_ok=True)
        if isinstance(error, OSError):
            raise UnwritableSource(path, f"the system will not write it ({error.strerror or error})") from None
        raise


def _copy_of(path: Path, target: Path, data: bytes) -> str:
    """The replacement of `target` (`_synced_copy`), its failure a refusal that names `path`."""
    try:
        return _synced_copy(target, data)
    except _OwnerLost as lost:
        raise UnwritableSource(path, f"its owner and group cannot be kept ({lost})") from None
    except OSError as error:
        raise UnwritableSource(path, f"the system will not write it ({error.strerror or error})") from None


def _synced_copy(target: Path, data: bytes) -> str:
    """A temporary file beside `target` holding `data`, synced, with its mode, owner and group."""
    page = target.stat()
    handle, temporary = tempfile.mkstemp(dir=target.parent, prefix=f".{target.name}.", suffix=".tmp")
    try:
        with os.fdopen(handle, "wb") as out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
        os.chmod(temporary, stat.S_IMODE(page.st_mode))
        _keep_owner(temporary, page)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise
    return temporary


def _keep_owner(temporary: str, page: os.stat_result) -> None:
    """`temporary` given the owner and group of `page`, where the system has owners."""
    if not hasattr(os, "chown"):
        return
    try:
        os.chown(temporary, page.st_uid, page.st_gid)
    except OSError as error:
        raise _OwnerLost(error.strerror or str(error)) from None


#: The type each key a version tool reads must hold, by kind of document:
#: a key path (`*` for each item of a list) -> its type, a parent before its
#: children. A key a document does not hold is left to its reader.
SERVER_JSON = {(): dict, ("version",): str, ("packages",): list, ("packages", "*"): dict, ("packages", "*", "version"): str}
PACKAGE_JSON = {(): dict, ("version",): str}
OPENAPI_JSON = {(): dict, ("info",): dict, ("info", "version"): str}
NPM_LOCK_JSON = {(): dict, ("packages",): dict, ("packages", ""): dict, ("packages", "", "version"): str}
#: How a refusal names a JSON type.
JSON_TYPES = ((bool, "a boolean"), (dict, "an object"), (list, "a list"), (str, "a string"), ((int, float), "a number"))


def _json_type(value: object) -> str:
    return next((name for kind, name in JSON_TYPES if isinstance(value, kind)), "null")


def _key(label: str, key: str) -> str:
    """The name of `key` under `label`, as a refusal prints it."""
    if not key.isidentifier():
        return f"{label}[{json.dumps(key)}]"
    return key if label == "the document" else f"{label}.{key}"


def _values(data: object, path: "tuple[str, ...]", label: str = "the document") -> "list[tuple[str, object]]":
    """Each value at `path` in `data`, with its name: `*` stands for each item of a list."""
    if not path:
        return [(label, data)]
    key, rest = path[0], path[1:]
    if key == "*":
        items = list(enumerate(data)) if isinstance(data, list) else []
        return [found for index, item in items for found in _values(item, rest, f"{label}[{index}]")]
    if not isinstance(data, dict) or key not in data:
        return []
    return _values(data[key], rest, _key(label, key))


def check_shape(data: object, shape: "dict[tuple[str, ...], type]", where: "Path | str") -> object:
    """`data`, refused by its path and key when a key holds another type than `shape` expects."""
    for path, expected in shape.items():
        for label, value in _values(data, path):
            if not isinstance(value, expected):
                raise UnreadableSource(where, f"{label} is {_json_type(value)}, not {_json_type(expected())}")
    return data


def parse_json(text: str, where: "Path | str", shape: "dict[tuple[str, ...], type] | None" = None) -> object:
    """The JSON document `text`, the file it came from named when it is not
    one, or when a key holds another type than `shape` expects."""
    try:
        data = json.loads(text)
    except json.JSONDecodeError as error:
        raise UnreadableSource(where, f"is not JSON ({error.msg}, line {error.lineno} column {error.colno})") from None
    except RecursionError:
        raise UnreadableSource(where, "is nested too deep") from None
    return check_shape(data, shape or {}, where)


def read_json(path: Path, shape: "dict[tuple[str, ...], type] | None" = None) -> object:
    """The JSON document at `path`, in the shape `shape` expects."""
    return parse_json(read_page(path), path, shape)


def _manifest(text: str, where: "Path | str") -> dict:
    """The manifest `text`, parsed: one that is not TOML, or nests deeper
    than the parser recurses, is refused by its path."""
    try:
        return tomllib.loads(text)
    except tomllib.TOMLDecodeError as error:
        raise UnreadableSource(where, f"is not TOML ({error})") from None
    except RecursionError:
        raise UnreadableSource(where, "is nested too deep") from None


def _table(data: dict, train: str) -> "dict | None":
    """The table of `train` in a parsed manifest, None when it has none."""
    for key in TABLES[train]:
        data = data.get(key)
        if not isinstance(data, dict):
            return None
    return data


def _table_name(train: str) -> str:
    return "[" + ".".join(TABLES[train]) + "]"


def declared_version(text: str, where: "Path | str", train: str) -> "str | None":
    """The version a manifest's `text` declares for `train`: the `version`
    key of its table, read as TOML; None when it has no such table or the
    table no `version`. A manifest that is not TOML, a version inherited
    from the workspace (`version.workspace = true`), and a version with no
    release parts are refused by name."""
    table = _table(_manifest(text, where), train)
    version = None if table is None else table.get("version")
    if isinstance(version, dict) and "workspace" in version:
        raise UnreadableSource(where, INHERITED[train].format(table=_table_name(train), train=train))
    if version is not None and (not isinstance(version, str) or release_parts(version) is None):
        raise UnreadableSource(where, f"version {version!r} is no version: X.Y.Z, with an optional label")
    return version


def manifest_version(text: str, where: "Path | str", train: str) -> str:
    """The version `train`'s manifest `text` declares, refused by name when
    it has no table for the train or the table declares no version."""
    version = declared_version(text, where, train)
    if version is None and _table(_manifest(text, where), train) is None:
        raise UnreadableSource(where, f"has no {_table_name(train)} section")
    if version is None:
        raise UnreadableSource(where, "declares no version")
    return version


def version_span(text: str, where: "Path | str", train: str) -> "tuple[int, int]":
    """Where in `text` the version of `train` is written: the span of the
    quoted value of a `version = "..."` line that `tomllib` reads as the
    `version` of its table, proved by writing a probe there and parsing the
    manifest again. A line that only looks like it (inside a multi-line
    string, in another table) is passed over, and a version written another
    way (a literal string, a dotted key, an inline table) is refused rather
    than guessed at."""
    span = _written_at(text, VERSION_LINE_RE, manifest_version(text, where, train), (*TABLES[train], "version"))
    if span is None:
        raise UnreadableSource(where, f"its version is not a `version = \"X.Y.Z\"` line of {_table_name(train)}: a bumper cannot write it")
    return span


def core_pin(text: str, where: "Path | str") -> str:
    """The version the root manifest `text` pins the workspace's own path
    dependency at (`CORE_PIN`), read as TOML where `core_pin_span` proves
    a bumper writes it, so every reader refuses, by name, each pin a
    release would refuse, a missing one included."""
    start, end = core_pin_span(text, where)
    return text[start:end]


def core_pin_span(text: str, where: "Path | str") -> "tuple[int, int]":
    """Where in the root manifest `text` its core pin is written, proved as
    `version_span` proves a version: no comment quoting it, no other
    crate's pin. A pin written another way (a literal string) is refused
    rather than guessed at."""
    pin = _pinned(_manifest(text, where), where)
    span = _written_at(text, VERSION_VALUE_RE, pin, CORE_PIN)
    if span is None:
        raise UnreadableSource(where, "its velesdb-core pin is not a `version = \"X.Y.Z\"` of [workspace.dependencies]: a bumper cannot write it")
    return span


#: The pin a workspace release writes, as a refusal names it.
PIN_FORM = '`velesdb-core = { path = "crates/velesdb-core", version = "X.Y.Z" }`'


def _pinned(data: dict, where: "Path | str") -> str:
    """The pin of `velesdb-core` in the parsed root manifest `data`, refused
    by name when there is none (no such dependency in
    [workspace.dependencies], or one without a version), when it is written
    as a bare version, or when it is no exact version (`=8.2.0`, `^8.2`)."""
    dependency = _lookup(data, CORE_PIN[:-1])
    if dependency is not None and not isinstance(dependency, dict):
        raise UnreadableSource(where, f"pins velesdb-core as {dependency!r}, not as {PIN_FORM}: a bumper cannot write it")
    pin = None if dependency is None else dependency.get(CORE_PIN[-1])
    if pin is None:
        raise UnreadableSource(where, f"pins no velesdb-core version in [workspace.dependencies]: a workspace release writes its own version there, as {PIN_FORM}")
    if not (isinstance(pin, str) and EXACT_VERSION_RE.fullmatch(pin)):
        raise UnreadableSource(where, f"its velesdb-core pin {pin!r} is no exact version X.Y.Z: a workspace release writes its own version there")
    return pin


def _lookup(data: object, keys: "tuple[str, ...]") -> object:
    """The value at `keys` of a parsed manifest, None where a key is missing."""
    for key in keys:
        data = data.get(key) if isinstance(data, dict) else None
    return data


def _written_at(text: str, pattern: "re.Pattern[str]", value: str, keys: "tuple[str, ...]") -> "tuple[int, int] | None":
    """The span of the first quoted `value` matched by `pattern` that
    `tomllib` reads at `keys`: a probe written there and the manifest
    parsed again reads the probe at `keys`. None when no match does."""
    probe = "version-span-probe"
    while probe in text:
        probe += "-"
    for match in pattern.finditer(text):
        if match.group(1) == value and _reads_probe(text[: match.start(1)] + probe + text[match.end(1) :], keys, probe):
            return match.span(1)
    return None


def _reads_probe(text: str, keys: "tuple[str, ...]", probe: str) -> bool:
    try:
        return _lookup(tomllib.loads(text), keys) == probe
    except (tomllib.TOMLDecodeError, RecursionError):
        return False


def train_versions(root: Path) -> "dict[str, str]":
    """The version each train's manifest declares: a manifest that is
    missing, a directory, not TOML, without its train's table, inheriting
    the workspace's version or declaring none is refused by name."""
    return {train: owned_version(root, train) for train in MANIFESTS}


def owned_version(root: Path, train: str) -> str:
    """The version the manifest of `train` declares, refused by name when it declares none."""
    path = root / MANIFESTS[train]
    return manifest_version(read_page(path), path, train)


def run(tool: str, main: "Callable[[], int]") -> int:
    """`main()`, with a file it cannot read, or a rule that cannot apply to a
    file it read, turned into one named refusal and exit 1: "cannot read"
    prefixes a path, never a finding."""
    try:
        return main()
    except UnreadableSource as error:
        print(f"{tool}: cannot read {error}", file=sys.stderr)
    except UnwritableSource as error:
        print(f"{tool}: cannot write {error}", file=sys.stderr)
    except (UnreadableVersion, RuntimeError) as error:
        print(f"{tool}: {error}", file=sys.stderr)
    except (UnicodeDecodeError, json.JSONDecodeError, OSError) as error:
        print(f"{tool}: cannot read the tree: {error}", file=sys.stderr)
    return 1
