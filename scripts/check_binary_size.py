#!/usr/bin/env python3
"""Verify release binary sizes stay within the advertised ceilings.

The README advertises a "~14 MB binary" (`velesdb-server`, stripped release).
Until this gate existed, that figure was prose only — nothing measured it, so a
heavy dependency could have silently inflated the binary while the claim went
stale. This script measures each release binary and fails if it exceeds its
ceiling.

A ceiling can go down in any commit. One that goes up needs its reason in the
commit that raises it: look first for a dependency whose default features link
what nobody uses.

Usage:
    python scripts/check_binary_size.py [--target-dir target/release]
"""

from __future__ import annotations

import argparse
import pathlib
import sys

MIB = 1024 * 1024

# (binary file name, ceiling in bytes). `velesdb` is the CLI; `velesdb-server`
# is the "~14 MB binary" the README headline refers to. Keep this prose in step
# with the `binary_size` claim family in docs/reference/promise-contract.json:
# the family propagates the figure across ten documentation surfaces, and this
# file is not one of them, so nothing here fails when it moves.
BINARIES = [
    # 14.92 / 12.55 / 9.94 MiB on the ubuntu x86_64 runner while `aws-lc-rs`
    # was linked beside `ring`, by default features nobody asked for, and a
    # gRPC stack by the rate limiter's. Without them, and with `ring` in place
    # of the system's OpenSSL in `velesdb-migrate`, built on one machine:
    # 13.02 / 10.63 / 7.80 MiB. The runner's builds are about 0.2 MiB larger.
    # The server's ceiling holds the README's "~14 MB"; the others leave 6 %.
    ("velesdb-server", 14 * MIB),
    ("velesdb", 11.5 * MIB),
    ("velesdb-migrate", 8.5 * MIB),
]


def format_row(name: str, size: int, ceiling: int, ok: bool) -> str:
    mark = "ok" if ok else "OVER"
    return (
        f"  [{mark:>4}] {name:<16} {size / MIB:6.2f} MiB "
        f"(ceiling {ceiling / MIB:g} MiB)"
    )


def check(target_dir: pathlib.Path) -> int:
    failed = []
    print(f"Binary size gate — measuring {target_dir}/")
    for name, ceiling in BINARIES:
        path = target_dir / name
        if not path.is_file():
            print(f"  [MISS] {name:<16} not found at {path}")
            failed.append(f"{name}: missing")
            continue
        size = path.stat().st_size
        ok = size <= ceiling
        print(format_row(name, size, ceiling, ok))
        if not ok:
            failed.append(f"{name}: {size / MIB:.2f} MiB > {ceiling / MIB:g} MiB")

    if failed:
        print("\nBinary size gate FAILED:")
        for msg in failed:
            print(f"  - {msg}")
        return 1
    print(f"\nBinary size gate passed ({len(BINARIES)} binaries within ceilings).")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify release binary sizes.")
    parser.add_argument(
        "--target-dir",
        default="target/release",
        help="Directory holding the built release binaries (default: target/release)",
    )
    args = parser.parse_args()
    return check(pathlib.Path(args.target_dir))


if __name__ == "__main__":
    raise SystemExit(main())
