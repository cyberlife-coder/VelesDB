"""The workflow readers of `test_ci_gate_reachability.py`: regex over the
workflow text, standard library only (jobs, steps, `if:` conditions, the
guard registry, what each job runs).

Split out of `test_ci_gate_reachability.py` as a pure move; that module
and the `ci_gate_*_cases.py` modules read them from here.
"""

from __future__ import annotations

import json
import re

from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parent.parent.parent
CI_WORKFLOW = REPO_ROOT / ".github" / "workflows" / "ci.yml"
WORKFLOW_DIR = REPO_ROOT / ".github" / "workflows"
GUARDS_REGISTRY = REPO_ROOT / "scripts" / "guards.json"

# Which scripts count as guards for the exhaustiveness check below. Deliberately
# a name pattern over the filesystem and not a list: a list is the thing that
# was missing, so bootstrapping the fix from another list would reproduce the
# defect one level up. Adding `scripts/check-foo.py` makes this suite red until
# the registry accounts for it.
GUARD_SCRIPT_RE = re.compile(r"^scripts/[^/]*(?:check|verify|gate)[^/]*\.(?:py|sh)$")

# Tokens that turn a finding into a report. Only ever applied to entries whose
# declared mode is `strict` — a `warn` entry declares its own leniency and
# carries an `exit_condition` instead.
DISARM_TOKENS = ("--mode warn", "|| true", "continue-on-error")

# Jobs allowed in `needs` without being read by the chain, and why. Keep this
# as short as it is: each entry is a job whose failure cannot block a merge.
CHAIN_EXEMPT = {
    # External service, skipped on forks and token-less runs. The comment
    # above the chain in ci.yml says the same thing.
    "sonarcloud",
}

JOB_KEY_RE = re.compile(r"^  ([a-z0-9][a-z0-9-]*):$", re.MULTILINE)
CI_SUCCESS_NEEDS_RE = re.compile(r"^  ci-success:$.*?^    needs:\s*\[([^\]]*)\]", re.MULTILINE | re.DOTALL)
CHAIN_RESULT_RE = re.compile(r"needs\.([a-z0-9][a-z0-9-]*)\.result")
# The whole comparison, not just the job name: `== "success"` weakened to
# `!= "cancelled"` reads every result and blocks nothing.
CHAIN_TEST_RE = re.compile(
    r"needs\.([a-z0-9][a-z0-9-]*)\.result\s*\}\}\"\s*(==|!=)\s*\"([a-z]+)\""
)
COMMENT_LINE_RE = re.compile(r"^\s*#", re.MULTILINE)
GUARD_INVOCATION_RE = re.compile(r"^\s*run:\s*(python3?\s+scripts/[^\n]*)$", re.MULTILINE)


def strip_comments(text: str) -> str:
    """Drop whole-line YAML comments, preserving line count.

    Load-bearing: a regex over the raw text finds `needs.X.result` inside a
    COMMENTED-OUT chain line just as happily as in a live one, so commenting
    the line out was a way to disarm the gate with every test still green.
    """
    return "\n".join(
        "" if COMMENT_LINE_RE.match(line) else line for line in text.split("\n")
    )


def job_names(text: str) -> "set[str]":
    """Every top-level job key declared in the workflow."""
    return set(JOB_KEY_RE.findall(text))


def ci_success_needs(text: str) -> "list[str]":
    """The `needs:` list of the final ci-success job, in declaration order."""
    match = CI_SUCCESS_NEEDS_RE.search(strip_comments(text))
    if match is None:
        raise AssertionError("no `ci-success:` job with an inline `needs: [...]` list found")
    return [name.strip() for name in match.group(1).split(",") if name.strip()]


def _chain_text(text: str) -> str:
    stripped = strip_comments(text)
    match = CI_SUCCESS_NEEDS_RE.search(stripped)
    if match is None:  # pragma: no cover - covered by ci_success_needs
        raise AssertionError("no `ci-success:` job found")
    return stripped[match.end():]


def chain_checked_jobs(text: str) -> "set[str]":
    """Jobs whose `.result` the LIVE `[[ ... ]]` chain reads."""
    return set(CHAIN_RESULT_RE.findall(_chain_text(text)))


def chain_comparisons(text: str) -> "list[tuple[str, str, str]]":
    """Every `(job, operator, expected)` triple the chain tests."""
    return CHAIN_TEST_RE.findall(_chain_text(text))


def chain_failure_branch(text: str) -> str:
    """The `|| { … }` tail of the chain — what runs when a job is not green."""
    chain = _chain_text(text)
    # Narrowed to the `run:` body first. Everything after ci-success's
    # `needs:` is in scope here, its `if:` included, and a job condition may
    # legitimately contain `||` — the retarget guard does. Scanning from the
    # shell block keeps this on the chain's own tail while still seeing a
    # branch neutered to something brace-less like `|| true`.
    # Anchored on the chain's own step. `ci-success` gained a second `run:`
    # ahead of it (#2232's mirror), whose body legitimately contains `||` —
    # taking the first `run:` in the job returned that instead, and this test
    # then asserted `exit 1` against the wrong shell block.
    step_at = chain.find("- name: Check results")
    if step_at == -1:
        raise AssertionError("the ci-success job has no `Check results` step")
    run_at = chain.find("run:", step_at)
    if run_at == -1:
        raise AssertionError("the ci-success `Check results` step has no `run:` chain")
    body = chain[run_at:]
    marker = body.find("||")
    if marker == -1:
        raise AssertionError("the ci-success chain has no `|| …` failure branch")
    return body[marker:body.find("\n", marker)]


def job_block(text: str, job: str) -> str:
    """The YAML block of one job, up to the next top-level job key."""
    start = text.find(f"\n  {job}:\n")
    if start == -1:
        raise AssertionError(f"no `{job}:` job found")
    rest = text[start + 1:]
    following = JOB_KEY_RE.search(rest[len(job) + 4:])
    return rest if following is None else rest[: len(job) + 4 + following.start()]


def guard_invocations(text: str, script: str) -> "list[str]":
    """Every `run:` line invoking ``script``."""
    return [line for line in GUARD_INVOCATION_RE.findall(text) if script in line]


# A gate scoped to "the files this PR changed" resolves that list with
# `git diff <base>..<head>`. On a pull request `actions/checkout` fetches only
# the merge commit unless told otherwise, so the base commit is simply absent
# and the diff errors out — inside `mapfile < <(...)`, where the failure is
# invisible and the list comes back empty. The gate then reports "no changed
# files to validate" and exits 0 on every pull request. That is the shape this
# module exists to refuse: a guard that runs, reports success, and reads
# nothing.
BASE_SHA_DIFF_RE = re.compile(r"git diff [^\n|]*\$(?:\{)?BASE_SHA")
CHECKOUT_RE = re.compile(r"uses:\s*actions/checkout@")
FETCH_DEPTH_RE = re.compile(r"^\s*fetch-depth:\s*0\s*$", re.MULTILINE)


BASE_REACHABLE_RE = re.compile(r"git cat-file -e \"\$BASE_SHA\^\{commit\}\"")


def asserts_base_is_reachable(block: str) -> bool:
    """Whether a job proves the base commit exists before diffing against it.

    `fetch-depth: 0` is the fix; this is the alarm for every other way the
    base can go missing (a force-push that orphans it, a rewritten base
    branch). Without it the diff fails into an empty list and the step
    reports "nothing changed".
    """
    return bool(BASE_REACHABLE_RE.search(block))


def jobs_diffing_against_base(text: str) -> "set[str]":
    """Jobs whose steps resolve a file list from a base-vs-head `git diff`."""
    stripped = strip_comments(text)
    return {
        job
        for job in job_names(stripped)
        if BASE_SHA_DIFF_RE.search(job_block(stripped, job))
    }


MAPFILE_OPEN_RE = re.compile(r"^\s*mapfile -t \w+ < <\(\s*$")


def guard_input_listings(block: str) -> "list[str]":
    """The `git diff --name-only` lines that FEED a guard a list of paths.

    Only these must exclude deletions: their paths are handed to a script
    that opens them. A `git diff | grep -q` path FILTER must NOT exclude
    deletions — removing a file is a change the filtered job still needs to
    react to, so filtering deletions out there would make a deletion-only
    pull request skip the job.
    """
    lines = block.split("\n")
    listings, inside = [], False
    for line in lines:
        if MAPFILE_OPEN_RE.match(line):
            inside = True
            continue
        if inside:
            if line.strip().startswith(")"):
                inside = False
            elif "git diff --name-only" in line:
                listings.append(line)
    return listings


def checkout_is_full_history(block: str) -> bool:
    """Whether a job's `actions/checkout` asks for the full history.

    `fetch-depth: 0` is the only value that guarantees the base commit is
    present; any positive depth is a gamble on how far the branch has moved.
    """
    if not CHECKOUT_RE.search(block):
        # No checkout at all: nothing to diff against either way.
        return False
    return bool(FETCH_DEPTH_RE.search(block))


def load_guard_registry() -> dict:
    """``scripts/guards.json`` — the declared set of repository guards."""
    return json.loads(GUARDS_REGISTRY.read_text(encoding="utf-8"))


def discovered_guard_scripts() -> "set[str]":
    """Guard-shaped scripts present on disk, repo-relative.

    The filesystem, not the registry, answers "what guards exist". That is what
    makes the registry unable to shrink quietly: dropping an entry leaves the
    script on disk, and the script still has to be accounted for.
    """
    found = set()
    for path in sorted((REPO_ROOT / "scripts").glob("*")):
        rel = f"scripts/{path.name}"
        if path.is_file() and GUARD_SCRIPT_RE.match(rel):
            found.add(rel)
    return found


#: A repo-relative script path as a workflow spells it.
WORKFLOW_SCRIPT_RE = re.compile(r"(?<![\w./-])(scripts/[\w./-]+\.(?:py|sh|ps1))")


def scripts_invoked_by_workflows() -> "dict[str, list[str]]":
    """Every `scripts/…` path any workflow runs, to `file:line` sites.

    The mirror of :func:`discovered_guard_scripts`, and the half that closes
    the class. That one asks the filesystem "which files LOOK like guards?",
    through a name pattern (:44) — and a name pattern is forever guessable.
    Measured: `scripts/compare_perf.py` exits 1 on a performance regression,
    runs in the required `perf-smoke` job, and matched no pattern, so the
    registry never knew it existed.

    Lines inside the `on:` block are skipped: a `paths:` filter NAMES scripts
    it never runs, and reading those would demand registry entries for files
    the workflow only watches.
    """
    found: "dict[str, list[str]]" = {}
    for workflow in sorted(WORKFLOW_DIR.glob("*.yml")):
        inside_triggers = False
        for number, line in enumerate(
            workflow.read_text(encoding="utf-8").splitlines(), start=1
        ):
            if COMMENT_LINE_RE.match(line):
                continue
            if re.match(r"^on:", line):
                inside_triggers = True
                continue
            if inside_triggers:
                if re.match(r"^[a-z]", line):
                    inside_triggers = False
                else:
                    continue
            for match in WORKFLOW_SCRIPT_RE.finditer(line):
                found.setdefault(match.group(1), []).append(
                    f"{workflow.name}:{number}"
                )
    return found


def script_mentions_in_job(workflow_text: str, job: str, script: str) -> "list[str]":
    """Live (comment-stripped) lines of ``job`` that name ``script``.

    Not GUARD_INVOCATION_RE: that one only matches a single-line
    ``run: python3 scripts/…``, and two required guards are invoked from inside
    a multi-line ``run: |`` block (ci.yml:271 and :296). A guard whose
    invocation shape the regex cannot see would have looked unwired.
    """
    block = strip_comments(job_block(workflow_text, job))
    return [line.strip() for line in block.split("\n") if script in line]


# A guard's `run:` line can be disarmed without any of DISARM_TOKENS appearing:
# put the guard on the left of a pipe. GitHub's default shell for `run:` is
# `bash -e {0}` — no `pipefail` — so a pipeline's exit status is the LAST
# command's, and `check_binary_size.py | tee report.txt` reports tee's 0. The
# Binary Size Gate ran that way, as a required check through `CI Success`, and
# printed `Binary size gate FAILED` under a green check on #2193.
#
# Two things hid it. The pipe sat on a backslash continuation, so no single
# line held both the script and the `|`; and DISARM_TOKENS is a substring test
# over one line at a time. Hence the join below: the check is on the LOGICAL
# command, not the source line.
#
# A guard on the RIGHT of a pipe is fine — the pipeline's status is then its
# own — which is why only the text after the script name is examined.
SET_PIPEFAIL_RE = re.compile(r"\bset\s+-\S*o\s+pipefail\b")
# An explicit `shell: bash` makes GitHub run the step under
# `bash --noprofile --norc -eo pipefail {0}`, which is safe. The default
# (no `shell:` key) is the unsafe one.
EXPLICIT_BASH_SHELL_RE = re.compile(r"^\s*shell:\s*bash\s*$", re.MULTILINE)
# A single `|`, not the `||` of a boolean OR.
SINGLE_PIPE_RE = re.compile(r"(?<!\|)\|(?!\|)")
STEP_START_RE = re.compile(r"^ {6}- ", re.MULTILINE)


def step_blocks(job_block_text: str) -> "list[str]":
    """Each step of a job block, as raw text.

    Steps, not the whole job: `set -o pipefail` in one step says nothing about
    the next, and a job-wide search would read one step's protection as cover
    for another's.
    """
    starts = [m.start() for m in STEP_START_RE.finditer(job_block_text)]
    bounds = starts + [len(job_block_text)]
    return [job_block_text[bounds[i] : bounds[i + 1]] for i in range(len(starts))]


def join_continuations(text: str) -> str:
    """Fold `\\`-continued shell lines into the single command they are."""
    return re.sub(r"\\\n\s*", " ", text)


def invocations_piped_away(workflow_text: str, job: str, script: str) -> "list[str]":
    """Commands in ``job`` that run ``script`` into a pipe that eats its status.

    A step that sets `pipefail`, or asks for `shell: bash` and gets it from
    GitHub, is not reported: there the pipeline fails when the guard does.
    """
    piped = []
    block = strip_comments(job_block(workflow_text, job))
    for step in step_blocks(block):
        if script not in step:
            continue
        if SET_PIPEFAIL_RE.search(step) or EXPLICIT_BASH_SHELL_RE.search(step):
            continue
        for command in join_continuations(step).split("\n"):
            if script not in command:
                continue
            _, _, after = command.partition(script)
            if SINGLE_PIPE_RE.search(after):
                piped.append(command.strip())
    return piped


# A guard can also be disarmed by never having a repository to read. Steps and
# their `actions/checkout` are conditioned independently, so a checkout guarded
# by `if: github.event_name == 'pull_request'` alongside an unconditional step
# that runs `scripts/…` means that step executes with nothing on disk. It does
# not fail loudly as a guard: python exits 2 on "can't open file", which is a
# crash, not a refusal.
#
# That shipped: pr-governance.yml's tracked-content scan carried no condition
# while its checkout carried one, so every `push` run of ci.yml on main and
# develop was red from the moment the step was added — unnoticed, because the
# required checks all run on `pull_request`, the one event where the checkout
# did happen.
CHECKOUT_STEP_RE = re.compile(r"uses:\s*actions/checkout@")
SCRIPT_INVOCATION_RE = re.compile(r"\bscripts/[\w./-]+\.(?:py|sh)\b")
STEP_IF_RE = re.compile(r"^ {8}if:\s*(.+)$", re.MULTILINE)


def step_condition(step_block: str) -> str:
    """A step's own `if:` expression, or "" when it is unconditional."""
    match = STEP_IF_RE.search(step_block)
    return match.group(1).strip() if match else ""


def runs_only_with(condition: str, guard: str) -> bool:
    """True when a step under ``condition`` cannot run where ``guard`` is false.

    That is the guard itself, or the guard and-ed with more: one leg of a
    matrix (`<guard> && (matrix.leg == 'server')`) runs on fewer events than
    the checkout, never on more. The expression is not parsed: an `||`
    anywhere in it is refused, inside a group too, and the guard must come
    first.
    """
    if condition == guard:
        return True
    narrowed = condition.startswith(f"{guard} && ") and condition[len(guard) + 4 :].strip()
    return bool(narrowed) and "||" not in condition


def first_other_guard(condition: str, checkouts: "list[str]") -> str:
    """The condition of the first conditioned checkout a step can run without, or ""."""
    for checkout in checkouts:
        guard = step_condition(checkout)
        if guard and not runs_only_with(condition, guard):
            return guard
    return ""


def steps_running_scripts_without_checkout(
    workflow_text: str, job: str
) -> "list[tuple[str, str, str]]":
    """Steps of ``job`` that can run a scripts/ path with no repository present.

    Reported as (step name, step condition, checkout condition). A step is
    reported when the checkout is conditioned and the step is neither
    conditioned identically nor by that condition and-ed with more
    (`runs_only_with`): it then has at least one event on which it runs and
    the checkout does not.
    """
    block = strip_comments(job_block(workflow_text, job))
    steps = step_blocks(block)
    checkouts = [s for s in steps if CHECKOUT_STEP_RE.search(s)]
    offenders = []
    for step in steps:
        if CHECKOUT_STEP_RE.search(step) or not SCRIPT_INVOCATION_RE.search(step):
            continue
        condition = step_condition(step)
        guard = first_other_guard(condition, checkouts)
        if guard:
            offenders.append((step.split("\n")[0].strip(), condition, guard))
    return offenders


def inline_step_blocks(workflow_text: str, job: str, steps: "list[str]") -> "dict[str, str]":
    """The live YAML of each named step of ``job``, keyed by step name.

    A guard need not be a script: pr-governance.yml writes Git Flow, branch
    freshness and the AI-attribution check as steps. They were real guards that
    the registry could not even name, because every wiring test looked for a
    `run:` line mentioning a path under scripts/. Missing steps are simply
    absent from the mapping, which is what makes their removal detectable.
    """
    block = strip_comments(job_block(workflow_text, job))
    found = {}
    for step in steps:
        start = block.find(f"- name: {step}\n")
        if start == -1:
            continue
        rest = block[start:]
        following = re.search(r"^      - name: ", rest[1:], re.MULTILINE)
        found[step] = rest if following is None else rest[: 1 + following.start()]
    return found


def step_attributes(step_block: str) -> str:
    """A step's own YAML keys, without the shell body of its `run:`.

    Where a step can be disarmed. Scanning the whole block instead would read
    the shell too, and `ident=$(git log … | grep -iE … || true)` is a `grep`
    that found nothing, not a guard that gave up — DISARM_TOKENS applied to the
    body flagged it, which is a false positive on a line doing its job.
    """
    return "\n".join(
        line
        for line in step_block.split("\n")
        if re.match(r"^ {8}[A-Za-z][\w-]*:", line)
    )


def trigger_block(text: str, trigger: str) -> str:
    """The `on:` sub-block of one trigger, up to the next trigger or top key."""
    on_match = re.search(r"^on:$", strip_comments(text), re.MULTILINE)
    if on_match is None:
        raise AssertionError("no top-level `on:` block found")
    rest = strip_comments(text)[on_match.end():]
    end = re.search(r"^[a-z]", rest, re.MULTILINE)
    on_block = rest[: end.start()] if end else rest
    start = re.search(rf"^  {re.escape(trigger)}:", on_block, re.MULTILINE)
    if start is None:
        raise AssertionError(f"ci.yml has no `{trigger}:` trigger")
    tail = on_block[start.end():]
    following = re.search(r"^  [a-z_]+:", tail, re.MULTILINE)
    return tail[: following.start()] if following else tail


def called_workflow(ci_text: str, job: str) -> "str | None":
    """The workflow a ci.yml job delegates to via ``uses: ./…``, if any."""
    match = re.search(
        r"^\s*uses:\s*\./(\.github/workflows/[\w.-]+)\s*$",
        strip_comments(job_block(ci_text, job)),
        re.MULTILINE,
    )
    return match.group(1) if match else None


def required_ci_jobs() -> "set[str]":
    """ci.yml jobs whose failure actually fails the one required check.

    Both halves are needed: `needs` makes the job run, the chain makes its
    failure count. CHAIN_EXEMPT jobs are in `needs` and deliberately unread,
    so they are NOT required.
    """
    text = CI_WORKFLOW.read_text(encoding="utf-8")
    return set(ci_success_needs(text)) & chain_checked_jobs(text)


SYNTHETIC = """\
jobs:
  lint:
    name: Lint
  openapi-drift:
    name: OpenAPI Drift Check
  mcp-doc-contract:
    name: MCP Doc Contract
  ci-success:
    name: CI Success
    needs: [lint, openapi-drift, mcp-doc-contract]
    if: always()
    steps:
      - name: Check results
        run: |
          [[ "${{ needs.lint.result }}" == "success" ]] && \\
          [[ "${{ needs.openapi-drift.result }}" == "success" ]] && \\
          [[ "${{ needs.mcp-doc-contract.result }}" == "success" ]] && \\
          echo "ok" || { echo "ko"; exit 1; }
"""
