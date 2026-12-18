"""The paths git lists, named as the file system names them.

The stamp guard and the docs freshness guard list pages through git. Read
as text, a name git does not print as ASCII comes back quoted
(`"docs/caf\303\251.md"`, unless `core.quotePath` is off), or decoded as
UTF-8 and then refused by the file system under an ASCII-only locale: the
stamp guard stopped on a `UnicodeEncodeError` (review r10 N1). Here git
prints each name NUL-separated (`-z`, unquoted), and each is decoded as the
file system decodes a name (`os.fsdecode`): under any locale it opens, is
handed back to git, and prints through `utf8_console`.
"""

from __future__ import annotations

import os
import subprocess
from pathlib import Path


def git_fields(root: Path, *args: str) -> "list[str]":
    """The NUL-separated fields `git -C root <args>` prints (the caller passes
    `-z`), each decoded as a file name; a failed run raises CalledProcessError."""
    out = subprocess.run(["git", "-C", str(root), *args], capture_output=True, check=True).stdout
    fields = [os.fsdecode(field) for field in out.split(b"\0")]
    return fields[:-1] if fields and not fields[-1] else fields
