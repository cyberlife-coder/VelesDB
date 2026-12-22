"""The workflows, Dockerfiles and helpers the toolchain guard's tests read.

Split out of `test_ci_toolchain_pin.py`, the guard's self-test, as a pure
move; the guard's rule is stated there.
"""

from __future__ import annotations

import re
import shlex

from pathlib import Path

from scripts.tests.ci_toolchain_workflow import COMMENT_RE, REPO_ROOT, WORKFLOW_DIR, parse
from scripts.tests.ci_toolchain_walk import findings
from scripts.tests.ci_toolchain_docker import _tracked


INSTALL = "        run: rustup toolchain install --no-self-update --profile minimal\n"
GOOD = """\
jobs:
  py:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
      # a comment between two steps
      - name: Install the toolchain rust-toolchain.toml pins
        if: always()
""" + INSTALL + """\
      - name: Cache Cargo registry
        uses: actions/cache@v6
        with:
          path: |
            ~/.cargo/registry
            ~/.cargo/git
          key: k
      - uses: Swatinem/rust-cache@v2
      - name: Build
        run: |
          # PEP 517 build
          pip install ./crates/velesdb-python --force-reinstall
  fuzz:
    runs-on: ubuntu-latest
    env:
      # nightly: cargo-fuzz instruments with -Zsanitizer.
      RUSTUP_TOOLCHAIN: nightly
    steps:
      # nightly: cargo fuzz needs it; installed here, so rustup never installs it mid-step.
      - uses: dtolnay/rust-toolchain@abc # nightly
        with:
          toolchain: nightly
      - uses: Swatinem/rust-cache@v2
      - run: cargo install cargo-fuzz
      - run: cargo +nightly fuzz run target
  miri:
    runs-on: ubuntu-latest
    steps:
      # nightly: Miri ships with nightly only; the override keeps every call on it.
      - run: |
          rustup toolchain install nightly --component miri
          rustup override set nightly
          cargo miri test
"""
FUZZ_ENV = "    env:\n      # nightly: cargo-fuzz instruments with -Zsanitizer.\n      RUSTUP_TOOLCHAIN: nightly\n"
FUZZ_INSTALL = (
    "      # nightly: cargo fuzz needs it; installed here, so rustup never installs it mid-step.\n"
    "      - uses: dtolnay/rust-toolchain@abc # nightly\n        with:\n          toolchain: nightly\n"
)
FUZZ_CACHE = "      - uses: Swatinem/rust-cache@v2\n      - run: cargo install cargo-fuzz\n"
AFTER_INSTALL = "      - name: Cache Cargo registry\n"

# The review's job whose steps sit at 4 spaces, where a 6-space parser sees none.
EARLY = """\
jobs:
  early:
    runs-on: ubuntu-latest
    steps:
    - uses: actions/checkout@v7
    - run: cargo build
"""
COMPOSITE = """\
name: setup
runs:
  using: composite
  steps:
    - uses: dtolnay/rust-toolchain@stable
    - run: cargo build
      shell: bash
"""
BASE = """\
jobs:
  regression:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
      - uses: actions/checkout@v7
        with:
          ref: develop
          path: base
      - name: Install the toolchain rust-toolchain.toml pins
""" + INSTALL + """\
      - name: Baseline
        working-directory: base
        run: cargo bench
"""
BASE_INSTALL = (
    "      - name: Install the toolchain base/rust-toolchain.toml pins\n        working-directory: base\n" + INSTALL
)
DOCKERFILE_WITHOUT_THE_FILE = """\
FROM rust:bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --bin velesdb-server
FROM debian:bookworm-slim
COPY --from=builder /app/target/release/velesdb-server /usr/local/bin/
"""
DOCKERFILE_FROM_THE_FILE = """\
FROM rust:bookworm AS builder
WORKDIR /app
COPY rust-toolchain.toml ./
RUN rustup toolchain install --no-self-update --profile minimal
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --bin velesdb-server
FROM debian:bookworm-slim
COPY --from=builder /app/target/release/velesdb-server /usr/local/bin/
"""
DOCKERFILE_NIGHTLY = """\
FROM rust:slim-bookworm AS builder
WORKDIR /app
# nightly: -Zbuild-std rebuilds std for this benchmark build.
RUN rustup default nightly && \\
    apt-get update
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build -Zbuild-std --release --bin velesdb-server
"""
# Six ways of choosing a toolchain the round-1 guard let through, each as a step.
PIN_SITES = (
    ("      - run: rustup override add stable\n", "stable"),
    ("      - run: rustup toolchain add 1.86\n", "1.86"),
    ("      - run: RUSTUP_TOOLCHAIN=1.86 cargo build\n", "1.86"),
    ("      - run: echo RUSTUP_TOOLCHAIN=stable >> $GITHUB_ENV\n", "stable"),
    ("      - run: ~/.cargo/bin/cargo +1.86 build\n", "1.86"),
    ("      - uses: PyO3/maturin-action@v1\n        with:\n          rust-toolchain: stable\n", "stable"),
)


# Round 3: every way of setting RUSTUP_TOOLCHAIN, each reasoned and never installed.
CHANNELS = {
    "github-env": ("      # nightly: -Zbuild-std rebuilds std\n      - run: echo RUSTUP_TOOLCHAIN=nightly >> $GITHUB_ENV\n"
                   "      - run: cargo build -Zbuild-std\n", 2),
    "export": ("      # nightly: -Zbuild-std rebuilds std\n      - run: |\n          export RUSTUP_TOOLCHAIN=nightly\n"
               "          cargo build -Zbuild-std\n", 1),
    "inline": ("      # nightly: -Zbuild-std rebuilds std\n      - run: RUSTUP_TOOLCHAIN=nightly cargo build -Zbuild-std\n", 1),
    "step-env": ("      # nightly: -Zbuild-std rebuilds std\n      - env:\n          RUSTUP_TOOLCHAIN: nightly\n"
                 "        run: cargo build -Zbuild-std\n", 1),
    "rustup-run": ("      # nightly: -Zbuild-std rebuilds std\n      - run: rustup run nightly cargo build -Zbuild-std\n", 1),
}
DOCKERFILE_ENV_NIGHTLY = """\
FROM rust:slim-bookworm AS builder
WORKDIR /app
# nightly: -Zbuild-std rebuilds std
ENV RUSTUP_TOOLCHAIN=nightly
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build -Zbuild-std --release
"""
ONE_JOB = "jobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n"


def _channel(steps: str) -> list[str]:
    return findings(ONE_JOB + "      - uses: actions/checkout@v7\n" + steps, "1.90")


def _ci_loom_commands() -> list[list[str]]:
    """Each loom `cargo test` quality-deep.yml runs, as tokens, its env first."""
    job = parse((WORKFLOW_DIR / "quality-deep.yml").read_text(encoding="utf-8")).jobs["loom"]
    return [[f"{key}={value}" for key, value in sorted(step.env.items())] + shlex.split(step.run.replace("\\\n", " "))
            for step in job.steps if "--features loom" in step.run]


def _documented_loom_command(path: str) -> list[str]:
    """The loom command a doc tells a reader to run."""
    for line in (REPO_ROOT / path).read_text(encoding="utf-8").splitlines():
        if "cargo test" in line and "--cfg loom" in line:
            return shlex.split(line.split("`")[1] if "`" in line else line.split("//!", 1)[-1])
    raise AssertionError(f"{path} documents no loom command")


CHECKOUT = "      - uses: actions/checkout@v7\n"
INSTALL_STEP = "      - run: rustup toolchain install --no-self-update --profile minimal\n"
DOCKER_HEAD = "FROM rust:bookworm AS builder\nWORKDIR /app\n"
# Round 4, finding 1: a reasoned nightly, set through a form the hand parser read as empty.
YAML_FORMS = {
    "flow mapping on the next line": ("      # nightly: -Zbuild-std rebuilds std\n      - env:\n          { RUSTUP_TOOLCHAIN: nightly }\n"
                                      "        run: cargo build -Zbuild-std\n"),
    "alias": ("        env: &nightly\n          # nightly: -Zbuild-std rebuilds std\n          RUSTUP_TOOLCHAIN: nightly\n"
              "      - env: *nightly\n        run: cargo build -Zbuild-std\n"),
    "quoted key": ("      # nightly: -Zbuild-std rebuilds std\n      - env:\n          \"RUSTUP_TOOLCHAIN\": nightly\n"
                   "        run: cargo build -Zbuild-std\n"),
}
UNEXPLAINED = "pins nightly without a comment `# nightly: <why>`"
# Round 4, finding 4: a reason naming what only a key or a step name says.
NEEDS_CASES = {
    "job keyed miri": ("jobs:\n  miri:\n    runs-on: ubuntu-latest\n    env:\n      # nightly: miri\n      RUSTUP_TOOLCHAIN: nightly\n"
                       "    steps:\n      - uses: dtolnay/rust-toolchain@abc\n        with:\n          # nightly: miri\n"
                       "          toolchain: nightly\n      - run: cargo build\n",
                       [f"line 6 {UNEXPLAINED}", f"line 11 {UNEXPLAINED}"]),
    "step named miri": ("jobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      # nightly: miri\n      - name: Run miri\n"
                        "        uses: dtolnay/rust-toolchain@abc\n        with:\n          toolchain: nightly\n"
                        "      - run: cargo +nightly test\n",
                        [f"line 9 {UNEXPLAINED}"]),
}
# Round 4, finding 5: after a `cd` the guard cannot resolve, no file governs the call.
CD_FORMS = {
    'cd "/tmp"': ('      - run: |\n          cd "/tmp"\n          cargo build\n', []),
    "&& cd /tmp": ("      - run: true && cd /tmp && cargo build\n", []),
    "pushd /tmp": ("      - run: |\n          pushd /tmp\n          cargo build\n", []),
    "cd /tmp;cargo build": ("      - run: cd /tmp;cargo build\n", []),
    'cd "$HOME"': ('      - run: |\n          cd "$HOME"\n          cargo build\n',
                   ["j: step 2 changes to a directory the guard cannot resolve: '$HOME'"]),
}
# A documented loom command: a line that starts, past a comment marker or a
# `Run with:` label, with optional VAR=value words and then `cargo test`.
DOC_COMMAND_RE = re.compile(r"^\s*(?://[!/]?\s*|##\s+Run with:\s*`)?((?:[A-Z_]+=(?:\"[^\"]*\"|'[^']*'|[^\s\"']\S*)\s+)*cargo test\b.*)$")
# The guards' Python dependencies now come from one file rather than from a
# pin repeated in each job's `pip install`. Matching the file is what keeps the
# assertion below honest: a job that installs nothing still fails.
GUARD_REQUIREMENTS_RE = re.compile(
    r"pip\s+install\b[^\n]*-r\s+(\S*requirements-guards\.txt)", re.IGNORECASE
)
PYYAML_PIN_RE = re.compile(r"^\s*pyyaml==([\w.]+)\s*$", re.IGNORECASE | re.MULTILINE)
RUNS_THIS_GUARD_RE = re.compile(r"test_ci_toolchain_pin|unittest\s+discover\s+-s\s+scripts/tests")


def _documented_loom_commands() -> list[tuple[str, int, list[str]]]:
    """Every loom `cargo test` a tracked doc tells a reader to run, as tokens."""
    found = []
    for name in _tracked(REPO_ROOT):
        if Path(name).suffix not in (".md", ".rs", ".toml") or name.startswith("scripts/tests/"):
            continue
        for number, line in enumerate((REPO_ROOT / name).read_text(encoding="utf-8").splitlines(), 1):
            match = DOC_COMMAND_RE.match(line)
            if match and "loom" in match.group(1):
                found.append((name, number, shlex.split(match.group(1).split("`")[0])))
    return found


def _variant(old: str, new: str, text: str = GOOD) -> list[str]:
    if old not in text:
        raise ValueError(f"not in the reference workflow: {old!r}")
    return findings(text.replace(old, new), "1.90")


def _add_step(snippet: str) -> list[str]:
    return _variant(AFTER_INSTALL, snippet + AFTER_INSTALL)


def _has(found: list[str], fragment: str) -> bool:
    return any(fragment in finding for finding in found)


def _items_under_steps(lines: list[str]) -> int:
    """The `- ` items of the first `steps:` block in `lines`, at whatever indentation."""
    count, item_depth, inside = 0, None, False
    for line in lines:
        depth = len(line) - len(line.lstrip(" "))
        if not inside:
            inside = re.match(r"^\s*steps:\s*$", line) is not None
            continue
        if item_depth is None:
            item_depth = depth
        if depth < item_depth or (depth == item_depth and not line.lstrip().startswith("- ")):
            break
        count += depth == item_depth
    return count


def _job_heads(lines: list[str]) -> list[int]:
    """Where each job's key sits, two spaces in, after `jobs:`."""
    start = lines.index("jobs:")
    return [i for i, line in enumerate(lines) if i > start and re.match(r"^  [A-Za-z0-9_-]+:\s*$", line)]


def _written_steps(text: str) -> dict[str, int]:
    """Each job's `- ` items under `steps:`, counted without the guard's parser."""
    lines = [line for line in text.splitlines() if line.strip() and not COMMENT_RE.match(line)]
    if "jobs:" not in lines:
        return {"runs": _items_under_steps(lines)}
    heads = _job_heads(lines)
    ends = heads[1:] + [len(lines)]
    return {lines[h].strip()[:-1]: _items_under_steps(lines[h:e]) for h, e in zip(heads, ends)}
