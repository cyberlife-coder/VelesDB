#!/usr/bin/env python3
"""A break of the next major release passes only when it is recorded.

While `next-release` in Cargo.toml declares a major version, `develop` holds
breaks that `cargo-semver-checks` must let through. Told that the release is
major, the tool runs no check at all ("0 checks: 0 pass, 245 skip"), so a break
made by mistake would pass with the deliberate ones. It is told `minor`
instead, and each break it reports must be a line of
`scripts/semver-breaks.txt`. A line it no longer reports is refused too: the
list says what the release breaks.

Exit 0 = the breaks are those recorded, 1 = they differ, 2 = the check could
not run, which is not a pass.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

#: The number of checks the tool ran.
CHECKED_RE = re.compile(r"^\s*Checked \[[^]]*\] (?P<count>\d+) checks:", re.MULTILINE)
#: The head of one lint's failures.
LINT_RE = re.compile(r"^--- failure (?P<lint>\w+):")
#: Where an item is: a path of the machine that ran the tool.
PLACE_RE = re.compile(r",?\s*(?:previously )?in (?:file )?\S+:\d+\s*$")


def read_report(root: Path, package: str, baseline_rev: str | None) -> str:
    """What cargo-semver-checks says of `package`, as a minor release."""
    command = ["cargo", "semver-checks", "check-release", "-p", package, "--release-type", "minor"]
    if baseline_rev:
        command += ["--baseline-rev", baseline_rev]
    result = subprocess.run(
        command, cwd=root, capture_output=True, text=True, check=False
    )
    return f"{result.stderr}\n{result.stdout}"


def breaks_in(report: str) -> set[str]:
    """Every break of `report`, as `lint: item`, without the item's place.

    Raises ValueError for a report that checked nothing, or that names a lint
    as failed and no item: neither says that there is no break.
    """
    checked = CHECKED_RE.search(report)
    if checked is None or int(checked["count"]) == 0:
        raise ValueError("cargo-semver-checks ran no check:\n" + report[-2000:])
    found: set[str] = set()
    for section in re.split(r"^(?=--- failure )", report, flags=re.MULTILINE)[1:]:
        lint = LINT_RE.match(section)
        items = _items(section)
        if lint is None or not items:
            raise ValueError("unreadable failure:\n" + section[:2000])
        found.update(f"{lint['lint']}: {item}" for item in items)
    return found


def _items(section: str) -> list[str]:
    """The items under the `Failed in:` of one lint."""
    _, _, listed = section.partition("\nFailed in:\n")
    items = []
    for line in listed.splitlines():
        if not line.startswith("  ") or not line.strip():
            break
        items.append(PLACE_RE.sub("", line.strip()))
    return items


def recorded_in(text: str) -> set[str]:
    """The breaks of the committed list, without its comments."""
    lines = (line.strip() for line in text.splitlines())
    return {line for line in lines if line and not line.startswith("#")}


def write_list(path: Path, text: str, breaks: set[str]) -> None:
    """Records `breaks`, under the comments that open the list."""
    head = []
    for line in text.splitlines():
        if not line.startswith("#"):
            break
        head.append(line)
    path.write_text("\n".join([*head, *sorted(breaks)]) + "\n", encoding="utf-8")


def compare(breaks: set[str], recorded: set[str], name: str) -> int:
    """Prints how the two differ; 0 when they do not."""
    for item in sorted(breaks - recorded):
        print(f"NOT RECORDED: {item}")
    for item in sorted(recorded - breaks):
        print(f"RECORDED, AND NO LONGER A BREAK: {item}")
    if breaks != recorded:
        print(
            f"FAILED: the breaks of the next major release are not those of {name}. "
            "Revert the change, or give it a BREAKING entry in the CHANGELOG and "
            "re-run with --write.",
            file=sys.stderr,
        )
        return 1
    print(f"PASSED: {len(breaks)} break(s), each recorded in {name}.")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--package", default="velesdb-core")
    parser.add_argument("--recorded", default="scripts/semver-breaks.txt", help="relative to --root")
    parser.add_argument("--baseline-rev", help="compare with this revision instead of crates.io")
    parser.add_argument("--report-file", help="read the tool's output here instead of running it")
    parser.add_argument("--write", action="store_true", help="record the current breaks")
    args = parser.parse_args(argv)
    root = Path(args.root).resolve()
    path = root / args.recorded
    try:
        text = path.read_text(encoding="utf-8")
        if args.report_file:
            report = Path(args.report_file).read_text(encoding="utf-8")
        else:
            report = read_report(root, args.package, args.baseline_rev)
        breaks = breaks_in(report)
    except (ValueError, OSError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2
    if args.write:
        write_list(path, text, breaks)
        print(f"WROTE {args.recorded}: {len(breaks)} break(s).")
        return 0
    return compare(breaks, recorded_in(text), args.recorded)


if __name__ == "__main__":
    raise SystemExit(main())
