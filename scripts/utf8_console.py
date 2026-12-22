"""One setup of the output streams of the version tools.

The stamp guard, the sync check, the docs freshness guard and the bumper
print refusals that hold `—`, `·` and page paths. Under an ASCII-only
locale (`LC_ALL=C` with Python's UTF-8 overrides off and no
`PYTHONIOENCODING`) a refusal crashed with `UnicodeEncodeError` and its
findings were lost. Each tool's `main` calls `utf8_streams()` first: its
streams write UTF-8, and a character UTF-8 cannot carry (a path's
undecodable byte) is escaped rather than raised.
"""

from __future__ import annotations

import sys
from typing import TextIO


def utf8_streams(*streams: TextIO) -> None:
    """Write `streams` (stdout and stderr by default) as UTF-8, escaping what it cannot encode."""
    for stream in streams or (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            reconfigure(encoding="utf-8", errors="backslashreplace")
