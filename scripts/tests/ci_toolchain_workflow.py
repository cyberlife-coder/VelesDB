"""The toolchain guard's constants, and its reader of a workflow: the YAML
nodes, steps, jobs and `needs` it reads.

Split out of `test_ci_toolchain_pin.py`, the guard's self-test, as a pure
move; the guard's rule is stated there.
"""

from __future__ import annotations

import re
import tomllib
import yaml

from dataclasses import dataclass, field
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOW_DIR = REPO_ROOT / ".github" / "workflows"
TOOLCHAIN_FILE = REPO_ROOT / "rust-toolchain.toml"

ALLOWED = "nightly"
TOOLCHAIN_ACTION = "dtolnay/rust-toolchain@"
CACHE_ACTION = "actions/cache@"
RUST_CACHE_ACTION = "Swatinem/rust-cache@"
CHECKOUT_ACTION = "actions/checkout@"
RUST_ACTIONS = (TOOLCHAIN_ACTION, RUST_CACHE_ACTION, "PyO3/maturin-action@")
# `repository:` values that check out this repository.
THIS_REPOSITORY = ("", "${{ github.repository }}")
# What a call resolves to with no rust-toolchain.toml of this repository to read,
# or when the guard cannot tell which one governs it; a directory it cannot resolve.
OUTSIDE = "<outside every checkout>"
UNREADABLE = "<unreadable>"
UNKNOWN_DIR = "<unknown directory>"
FOREIGN = "foreign:"
MERGE_TAG = "tag:yaml.org,2002:merge"
PINS_UNEXPLAINED = "pins nightly without a comment `# nightly: <why>`"

# A call that resolves its toolchain through rust-toolchain.toml or RUSTUP_TOOLCHAIN:
# cargo, rustc or rustdoc, bare or by path, but not `~/.cargo/...`, `cargo-foo`
# or `cargo +<toolchain>`...
PLAIN_CALL = r"(?<![\w.+-])(?:cargo|rustc|rustdoc)(?:\.exe)?(?![\w.-])(?!\s+\+)"
# ...or a build that spawns one.
BUILD_RE = re.compile(
    PLAIN_CALL
    + r"|\bmaturin\s+(?:build|develop)\b"
    + r"|\bwasm-pack\b"
    + r"|\bnapi\s+build\b"
    + r"|\bpip\s+install\b[^\n]*\./crates/"
)
PLUS_RE = re.compile(r"(?<![\w.-])(?:cargo|rustc|rustdoc)(?:\.exe)?\s+\+([^\s\"'`;&|)]+)")
RUSTUP_RE = re.compile(
    r"\brustup(?:\.exe)?\s+(toolchain\s+(?:install|add)|install|update|default|override\s+(?:set|add)|run)\b([^\n;&|]*)"
)
ASSIGN_RE = re.compile(r"\bRUSTUP_TOOLCHAIN\s*=\s*[\"']?([^\s\"'`;&|)]+)")
ASSIGNMENT_WORD_RE = re.compile(r"^[A-Za-z_]\w*=")
DOCKER_ENV_RE = re.compile(r"^\s*ENV\s+RUSTUP_TOOLCHAIN\s+([^\s=]+)")
TOOLCHAIN_KEY_RE = re.compile(r"^(?:[\w-]*toolchain|RUSTUP_TOOLCHAIN)$")
# A Dockerfile heredoc opener; `<<<` is a here-string, not one.
HEREDOC_RE = re.compile(r"(?<!<)<<(?!<)-?\s*(['\"]?)([A-Za-z_]\w*)\1")
ARG_REF_RE = re.compile(r"\$\{(\w+)(?::?-([^}]*))?\}|\$(\w+)")
SEPARATORS = frozenset({"&&", "||", ";", ";;", "|", "&", "(", ")", "{", "}"})
SHELL_KEYWORDS = frozenset({"then", "else", "do", "if", "elif", "while", "until", "!", "time"})
DIRECTORY_COMMANDS = frozenset({"cd", "pushd", "popd"})
INSTALL_VERBS = frozenset({"toolchain install", "toolchain add", "install"})
OVERRIDE_VERBS = frozenset({"override set", "override add"})
# RUST_VERSION as a reference, never inside a longer name such as
# CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS (a cargo resolver setting).
RUST_VERSION_RE = re.compile(r"(?<![\w.$])RUST_VERSION\s*[:=]|\benv\.RUST_VERSION\b|\$\{?RUST_VERSION\b")
TOOLCHAIN_PATHS_RE = re.compile(r"\.rustup\b|\.cargo/bin\b")
VALUE_FLAGS = frozenset({"--profile", "-c", "--component", "-t", "--target"})
NIGHTLY_REASON_RE = re.compile(r"^\s*#\s*nightly:\s*\S")
# What needs nightly, as a reason names it and a job runs it.
# `public-api` joined the list when the public trait surface guard did:
# cargo-public-api reads rustdoc JSON, which is nightly-only, and a tool the
# checker does not know makes its own job's nightly pin read as unexplained
# however carefully the comment is written (#2329).
NIGHTLY_NEED_RE = re.compile(
    r"-Z\s*([A-Za-z][\w-]*)|\b(miri|fuzz|careful|public-api)\b", re.IGNORECASE
)
FROM_VERSION_RE = re.compile(r"^(?:[\w.-]+/)*rust:(\d[\w.-]*)$", re.IGNORECASE)
DOCKERFILE_NAME_RE = re.compile(r"(?:^|/)(?:Dockerfile(?:\.[\w.-]+)?|[\w.-]+\.Dockerfile)$")
DOC_SUFFIXES = frozenset({".md", ".rs", ".toml", ".yml", ".yaml", ".txt", ".py", ".sh", ".ps1"})
LOOM_CLAIM_EXEMPT = {
    "CHANGELOG.md": "history is not rewritten",
    "scripts/tests/test_ci_toolchain_pin.py": "the checker spells the words it looks for",
    "scripts/tests/ci_toolchain_docker.py": "the checker spells the words it looks for",
}
COMMENT_RE = re.compile(r"^\s*#")
REACH = {
    None: "builds the repository with the base image's toolchain, not rust-toolchain.toml's",
    OUTSIDE: "reaches cargo outside every checkout, on the runner's default toolchain",
    UNREADABLE: "reaches cargo where the guard cannot tell which rust-toolchain.toml governs",
}
INSTALL_ELSEWHERE = {
    OUTSIDE: "installs outside every checkout, so not rust-toolchain.toml's toolchain",
    UNREADABLE: "installs where the guard cannot tell which rust-toolchain.toml governs",
}
# `if:` values: `success()` is what a step without one runs under; an install under
# `always()` runs whenever any later step of the job can. A call whose `if:` holds a
# status function other than `success()` can run after an earlier step failed, and so
# after an install with no `if:` was skipped.
UNCONDITIONAL = ""
ALWAYS = "always()"
RUNS_AFTER_FAILURE_RE = re.compile(r"\b(?:always|failure|cancelled)\(\)")
# The runtime backstop: rustup refuses to install a toolchain a call needs.
AUTO_INSTALL = "RUSTUP_AUTO_INSTALL"
AUTO_INSTALL_OFF = "0"
AUTO_INSTALL_MENTION_RE = re.compile(re.escape(AUTO_INSTALL) + r"|\brustup(?:\.exe)?\s+set\s+auto-install\b")
AUTO_INSTALL_PAST_TOP_LEVEL = f"names {AUTO_INSTALL} past the top-level env key"
EXPRESSION_RE = re.compile(r"^\$\{\{\s*(.*?)\s*\}\}$")
# A repository script a step runs: `<interpreter> [options] <path>`, or `<path>` itself.
INTERPRETER_RE = re.compile(r"^(?:bash|sh|zsh|pwsh|node|python(?:3(?:\.\d+)?)?)(?:\.exe)?$")
INLINE_CODE_FLAGS = frozenset({"-c", "-e", "--eval", "-p", "--print", "-Command", "-"})
MODULE_FLAG = "-m"
SCRIPT_SUFFIX = r"\.(?:sh|bash|py|ps1|mjs|cjs|js)"
SCRIPT_SUFFIX_RE = re.compile(SCRIPT_SUFFIX + "$")
# What a script's text must not name for it to count as no build: every tool that
# resolves rust-toolchain.toml or installs a toolchain. Read over the whole text,
# comments and strings included, so a mention counts as a call until a reason below
# says otherwise.
SCRIPT_TOOL_RE = re.compile(
    r"(?<![\w./-])(?:cargo|rustc|rustdoc|rustup|maturin|wasm-pack|cross)(?:\.exe)?(?![\w/-])(?!\.(?:toml|lock)\b)"
)
# Another script a script's text names, followed whether it calls it or only mentions it.
SCRIPT_NAME_RE = re.compile(r"[\w./-]*[\w-]" + SCRIPT_SUFFIX + r"(?![\w.-])")
# A module a Python script imports by name: `import a, b as c` or `from a import ...`.
PYTHON_IMPORT_RE = re.compile(r"^[ \t]*(?:from[ \t]+(\w+)[ \t]+import\b|import[ \t]+([\w \t,]+))", re.MULTILINE)
# Scripts whose text names a tool (or a script that does) without running it. Each
# entry is checked to still name one, so it cannot outlive its reason.
SCRIPTS_THAT_ONLY_NAME_A_TOOL = {
    "scripts/check-version-sync.py": "runs no command: it names the cargo registry in a docstring and reads "
                                     "version pins out of the dx-timing scenarios it names",
    "scripts/doc_version_claims.py": "runs no command: it reads install commands (`cargo install --git … --tag`) "
                                     "out of pages as data, the version tools' one claim reader",
    "scripts/doc_install_pins.py": "runs no command: it reads install pins (`cargo add`, `cargo install`) out of "
                                   "pages as data",
    "scripts/bump_version.py": "runs no command: it rewrites files, and names the release's next steps "
                               "(`cargo test …` for the OpenAPI snapshot) in its docstring and output",
    "scripts/check-promise-contract.py": "names `cargo bench` as a documentary claim it skips; the executable "
                                         "claims it runs name no tool, which a test holds",
    "scripts/bench-memory-extraction.py": "runs no Rust tool: it names `cargo build` in the rebuild hint of a "
                                          "daemon error, and `cross` is a variable and a word of prose",
    "scripts/check-ai-attribution.py": "runs git only; it names the refusal-vector test in its help text",
    "scripts/package_wizard.py": "runs PyInstaller, tar and the bundled wizard's `--version` only; it names "
                                 "velesdb_install_wizard.py, whose wizard_binary.py `cargo install` fallback runs "
                                 "under `--apply` alone",
    "scripts/check-doc-contract.sh": "runs grep only; it names run-production-gates.sh in its header comment",
    "scripts/check-mcp-doc-contract.py": "runs `git ls-files` only; the scripts it names are files it reads",
    "integrations/agent-hooks/test/hooks.test.sh": "names cargo in comments and in a hook payload it feeds as data",
    "integrations/agent-hooks/claude-code/hooks/lib/freshness.sh": "names `cargo install` in a comment saying the hook "
                                                                   "never runs it",
}


def _unquote(value: str) -> str:
    value = re.sub(r"\s+#.*$", "", value).strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
        value = value[1:-1]
    return value


def toolchain_file() -> tuple[str, frozenset[str]]:
    table = tomllib.loads(TOOLCHAIN_FILE.read_text(encoding="utf-8"))["toolchain"]
    return str(table["channel"]), frozenset(table.get("components", ()))


# --- YAML, read by PyYAML -----------------------------------------------------


def _load(text: str) -> tuple[yaml.Node | None, list[str]]:
    try:
        return yaml.compose(text, Loader=yaml.SafeLoader), []
    except yaml.YAMLError as error:
        return None, [f"the workflow is not valid YAML: {' '.join(str(error).split())}"]


def _pairs(node: yaml.Node | None) -> dict[str, tuple[yaml.Node, yaml.Node]]:
    """A mapping node's scalar keys to (key, value) nodes, merge keys resolved; {} for anything else."""
    if not isinstance(node, yaml.MappingNode):
        return {}
    merged: dict[str, tuple[yaml.Node, yaml.Node]] = {}
    own: dict[str, tuple[yaml.Node, yaml.Node]] = {}
    for key, value in node.value:
        if key.tag == MERGE_TAG:
            for source in value.value if isinstance(value, yaml.SequenceNode) else [value]:
                for name, pair in _pairs(source).items():
                    merged.setdefault(name, pair)
        elif isinstance(key, yaml.ScalarNode):
            own[key.value] = (key, value)
    return {**merged, **own}


def _value(pairs: dict[str, tuple[yaml.Node, yaml.Node]], name: str) -> yaml.Node | None:
    pair = pairs.get(name)
    return pair[1] if pair else None


def _scalar(node: yaml.Node | None) -> str | None:
    return node.value if isinstance(node, yaml.ScalarNode) else None


def _string(pairs: dict, name: str, where: str, problems: list[str]) -> str:
    node = _value(pairs, name)
    if node is None:
        return ""
    text = _scalar(node)
    if text is None:
        problems.append(f"{where} writes `{name}` as something other than a string, which the guard cannot read")
        return ""
    return text


def _strings(pairs: dict, name: str, where: str, problems: list[str]) -> dict[str, str]:
    """`env` or `with`: a mapping of strings; anything else is a problem."""
    node = _value(pairs, name)
    if node is None:
        return {}
    if not isinstance(node, yaml.MappingNode):
        problems.append(f"{where} writes `{name}` as something other than a mapping, which the guard cannot read")
        return {}
    return {key: text for key, (_, value) in _pairs(node).items() if (text := _scalar(value)) is not None}


def _directory(pairs: dict, where: str, problems: list[str]) -> str:
    """`defaults.run.working-directory` of a workflow or a job."""
    return _string(_pairs(_value(_pairs(_value(pairs, "defaults")), "run")), "working-directory", where, problems)


@dataclass
class Step:
    uses: str = ""
    run: str = ""
    run_line: int = 0  # 0-based line where the run text starts
    inputs: dict[str, str] = field(default_factory=dict)
    env: dict[str, str] = field(default_factory=dict)
    directory: str = ""
    condition: str = UNCONDITIONAL  # the step's `if:`, normalised
    first: int = 0  # 0-based line of the step's first code line
    last: int = 0  # bound: the next step's first line, or the job's end


@dataclass
class Job:
    env: dict[str, str]
    steps: list[Step]
    directory: str = ""
    first: int = 0
    last: int = 0
    problems: list[str] = field(default_factory=list)


@dataclass
class Workflow:
    env: dict[str, str]
    jobs: dict[str, Job]
    directory: str = ""
    problems: list[str] = field(default_factory=list)
    raw: list[str] = field(default_factory=list)
    root: yaml.Node | None = None


def _step(node: yaml.Node, where: str, problems: list[str]) -> Step:
    pairs = _pairs(node)
    if not isinstance(node, yaml.MappingNode):
        problems.append(f"{where} is not a mapping, which the guard cannot read")
    run = _value(pairs, "run")
    return Step(
        uses=_string(pairs, "uses", where, problems),
        run=_string(pairs, "run", where, problems),
        run_line=run.start_mark.line + (run.style in ("|", ">")) if run is not None else node.start_mark.line,
        inputs=_strings(pairs, "with", where, problems),
        env=_strings(pairs, "env", where, problems),
        directory=_string(pairs, "working-directory", where, problems),
        condition=_condition(_string(pairs, "if", where, problems)),
        first=node.start_mark.line,
    )


def _condition(text: str) -> str:
    """An `if:` as written, `${{ }}` and spacing dropped; `success()` is no condition."""
    text = " ".join(text.split())
    text = match.group(1) if (match := EXPRESSION_RE.match(text)) else text
    return UNCONDITIONAL if text == "success()" else text


def _job(name: str, key: yaml.Node, node: yaml.Node, end: int) -> Job:
    problems: list[str] = []
    pairs = _pairs(node)
    steps_node = _value(pairs, "steps")
    if steps_node is not None and not isinstance(steps_node, yaml.SequenceNode):
        problems.append(f"{name}: `steps` is not a list, which the guard cannot read")
    items = steps_node.value if isinstance(steps_node, yaml.SequenceNode) else []
    steps = [_step(item, f"{name}: step {index}", problems) for index, item in enumerate(items)]
    for step, bound in zip(steps, [step.first for step in steps[1:]] + [end]):
        step.last = bound
    return Job(env=_strings(pairs, "env", f"{name}: job", problems), steps=steps,
               directory=_directory(pairs, f"{name}: job", problems), first=key.start_mark.line, last=end, problems=problems)


def parse(text: str) -> Workflow:
    root, problems = _load(text)
    raw = text.splitlines()
    top = _pairs(root)
    if root is not None and not isinstance(root, yaml.MappingNode):
        problems.append("the workflow is not a mapping, which the guard cannot read")
    workflow = Workflow(env=_strings(top, "env", "workflow", problems), jobs={},
                        directory=_directory(top, "workflow", problems), problems=problems, raw=raw, root=root)
    jobs = list(_pairs(_value(top, "jobs")).items())
    if not jobs and _value(top, "runs") is not None:  # a composite action: one job, `runs.steps`, no checkout of its own
        jobs = [("runs", top["runs"])]
    heads = [key.start_mark.line for _, (key, _) in jobs] + [len(raw)]
    for index, (name, (key, value)) in enumerate(jobs):
        workflow.jobs[name] = _job(name, key, value, heads[index + 1])
    return workflow


def _children(node: yaml.Node, owner: yaml.Node | None) -> list[tuple[yaml.Node, yaml.Node | None]]:
    if isinstance(node, yaml.MappingNode):
        return [(value, key) for key, value in node.value]
    if isinstance(node, yaml.SequenceNode):
        return [(item, owner) for item in node.value]
    return []


def _nodes(root: yaml.Node | None) -> list[tuple[yaml.Node, yaml.Node | None]]:
    """Every value node of the document with the key it sits under, each once (an alias shares its node)."""
    seen, stack, out = set(), [(root, None)], []
    while stack:
        node, owner = stack.pop()
        if node is None or id(node) in seen:
            continue
        seen.add(id(node))
        out.append((node, owner))
        stack += _children(node, owner)
    return out


def _mapping_pairs(root: yaml.Node | None) -> list[tuple[yaml.Node, yaml.Node, yaml.Node | None]]:
    """Every (key, value, parent key) of the document, in order."""
    pairs = [(key, value, owner) for node, owner in _nodes(root) if isinstance(node, yaml.MappingNode) for key, value in node.value]
    return sorted(pairs, key=lambda triple: triple[0].start_mark.index)


def _value_scalars(root: yaml.Node | None) -> list[tuple[yaml.ScalarNode, yaml.Node | None]]:
    """Every scalar value or list item of the document in order, with the key it sits under."""
    return sorted(((node, owner) for node, owner in _nodes(root) if isinstance(node, yaml.ScalarNode)),
                  key=lambda pair: pair[0].start_mark.index)


def _scalar_lines(node: yaml.ScalarNode) -> list[tuple[int, str]]:
    """(0-based line, text) of a scalar's lines, shell comment lines left out."""
    first = node.start_mark.line + (node.style in ("|", ">"))
    return [(first + i, text) for i, text in enumerate(node.value.splitlines()) if not text.lstrip().startswith("#")]


# --- nightly reasons ------------------------------------------------------------


def _needs(text: str) -> set[str]:
    """What a text says needs nightly: `-Z` flags, miri, cargo fuzz, cargo careful."""
    return {f"-z{m.group(1).lower()}" if m.group(1) else m.group(2).lower() for m in NIGHTLY_NEED_RE.finditer(text)}


def _job_needs(job: Job, workflow: Workflow) -> set[str]:
    """What a job runs on nightly, read from its `run:` values and `*FLAGS` variables only."""
    runs = [line for step in job.steps for line in step.run.splitlines() if not line.lstrip().startswith("#")]
    envs = (workflow.env, job.env, *(step.env for step in job.steps))
    flags = [value for env in envs for key, value in env.items() if key.endswith("FLAGS")]
    return _needs("\n".join(runs + flags))
