"""Every job that publishes waits for its train's one pre-publish gate.

`release-memory.yml`'s `publish-npm` needed only `[validate, build-node]`, so
when the Upgrade Guard failed -- a store written by the previous release did
not survive the new code -- the crate was held back and npm shipped anyway.
`release-mcpb.yml` started on the same tag push, in parallel with the guard,
and published to the MCP registry whatever it said. On the workspace train,
`github-release` read every need through `always()` except `validate-all`, and
`docker-publish.yml` pushed images on the tag in parallel with it.

The rule, one owner per train:

* `release-memory.yml`: `upgrade-guard`;
* `release.yml`: `validate-all`;
* `docker-publish.yml` and `release-mcpb.yml`, called by those trains: their
  release-version check job, so every push waits for its SUCCESS, not merely
  for it to have run.

A publisher is, first, a job that holds a publish credential: a write
permission on contents, packages, id-token, attestations, pages, deployments
or actions (which starts any workflow), any reference to a secret other than
GITHUB_TOKEN -- in a step, the job, or the workflow-level `env` every job
inherits, `toJSON(secrets)` and a computed `secrets[...]` name included --
or an `environment:` (`test_release_credentials` pins that reading). Publish
commands and actions are a second signal only: a marker list never converges,
while nothing publishes without a credential. The limit, in one sentence: a
step that publishes with a credential it obtains at run time without any of
these -- a token fetched from outside GitHub -- is seen only by the markers.
Every workflow declares its permissions, so no job runs on the repository's
default token.

Every job of a train, apart from the declared non-publishing ones, needs the
gate directly or through a job that does; a job whose `if:` uses a status
function (which runs it past a failed need) must itself demand `success` of
the gate or of a need that is gated, as a top-level `&&` term -- and so must
every job a publisher needs on its way to the gate, publishing or not. The
conditions are read by `workflow_conditions`, the reader the schedule-gate
suite shares. The non-publishing list cannot hide a publisher: a job on it
that holds a credential or carries a publish command fails the suite (one
declared job may write to this repository only, with its reason). And no
workflow outside the trains may publish on anything that follows a release: a
tag push, a `create`, `release`, `registry_package`, `repository_dispatch`,
`deployment` or `deployment_status` event, or a `workflow_run` of a release
workflow: a train, the workflow that tags, or one that holds a credential and
starts on one of those events.
"""

from __future__ import annotations

import re
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.workflow_conditions import (
    ConditionError,
    conjuncts,
    demanded_successes,
    load_yaml,
    triggers,
    uses_status_function,
)

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
WORKFLOW_DIR = REPO_ROOT / ".github" / "workflows"

TRAINS = {
    "release-memory.yml": (
        "upgrade-guard",
        {
            "validate", "upgrade-guard", "build-node", "build-daemon-archive", "build-wizard", "build-wizard-source",
            "back-merge",
        },
    ),
    "release.yml": (
        "validate-all",
        # back-merge opens a pull request; summary writes a table.
        {"validate", "validate-all", "build", "package-skills", "back-merge", "summary"},
    ),
    "docker-publish.yml": ("check", {"check"}),
    # Nothing of a side publisher runs past its check, a build included.
    "release-mcpb.yml": ("version", {"version"}),
}
# Declared non-publishing jobs that may write to THIS repository, and why that
# is not a publish. `contents: write` is all they may hold.
REPO_WRITERS = {
    ("release.yml", "back-merge"): (
        "pushes a chore/ branch and opens a pull request into develop; nothing leaves the "
        "repository, and #2748 keeps it off the release jobs so develop never diverges"
    ),
    ("release-memory.yml", "back-merge"): (
        "the same back-merge pull request, opened once the crate is published; nothing leaves the repository"
    ),
}
REPO_WRITE = {"contents: write"}
WRITE_SCOPES = ("contents", "packages", "id-token", "attestations", "pages", "deployments", "actions")
EXPRESSION = re.compile(r"\$\{\{(.*?)\}\}", re.S)
# The `secrets` context, whatever follows it: `.NAME`, `['NAME']`, or anything
# else -- `toJSON(secrets)`, `secrets[format(...)]` -- which names no one secret.
SECRET = re.compile(r"(?<![\w.-])secrets\b(?:\s*\.\s*([A-Za-z_][\w-]*)|\s*\[\s*'([^']*)'\s*\])?", re.I)

# A rehearsal flag counts only before a shell comment: `cargo publish  # --dry-run`
# publishes.
NOT_DRY = r"(?![^\n#]*--dry-run)"
# Commands and actions that publish something outside this repository's CI.
PUBLISH_MARKERS = re.compile(
    rf"\bcargo publish\b{NOT_DRY}"
    # npm, pnpm and yarn, with any flags between (`npm -w sdk publish`, `yarn npm publish`).
    rf"|\b(?:npm|pnpm|yarn)\b[^\n#;&|]*?\bpublish\b{NOT_DRY}"
    r"|\b(?:uv|poetry|hatch) publish\b"
    r"|\btwine upload\b"
    r"|pypa/gh-action-pypi-publish"
    r"|\bgh release (?:create|upload|edit)\b"
    r"|softprops/action-gh-release"
    r"|mcp-publisher publish"
    r"|imagetools create"
    r"|docker/build-push-action"
    r"|\bdocker (?:image )?push\b"
    r"|\bmaturin (?:upload|publish)\b"
    # maturin-action runs the maturin command named in its `command:` input.
    r"|maturin-action@\S* (?:upload|publish)\b"
    r"|\b(?:crane|oras) (?:push|copy|cp)\b|\bskopeo copy\b"
    r"|actions/deploy-pages@"
    r"|ncipollo/release-action@"
    # The REST call behind `gh release create`: a POST to a releases endpoint
    # (`gh api` posts whenever it is given a field).
    r"|\bgh api\b(?=[^\n]*/releases\b)(?=[^\n]*(?:-X ?POST|--method[ =]POST|\s-[fF]\s))"
)
LOCAL_CALL = re.compile(r"^\./\.github/workflows/(?P<name>[^/]+\.ya?ml)$")
LOCAL_ACTION = re.compile(r"^\./(?P<path>\.github/actions/[^@]+?)/?$")
REMOTE_CALL = re.compile(r"^[^./][^@]*/\.github/workflows/[^@]+@")
# A reusable workflow of another repository cannot be read from here, so it is
# taken to publish unless declared below with the reason it does not.
DECLARED_REMOTE_CALLS: "dict[str, str]" = {}


def load(name: str) -> dict:
    return load_yaml((WORKFLOW_DIR / name).read_text(encoding="utf-8"))


def jobs_of(document: dict) -> dict:
    """The jobs, each with what it runs with: its permissions, else the workflow's,
    and the workflow-level `env` (under `workflow-env`)."""
    granted = document.get("permissions")
    inherited = {"workflow-env": document["env"]} if document.get("env") else {}
    return {
        name: {**job, **inherited} if "permissions" in job or granted is None else {**job, **inherited, "permissions": granted}
        for name, job in document["jobs"].items()
    }


def credentials(job: dict) -> "set[str]":
    """What the job holds that can publish: a write scope, a secret, an environment."""
    found = write_scopes(job.get("permissions")) | secrets_held(job)
    return found | {"environment"} if "environment" in job else found


def write_scopes(granted: object) -> "set[str]":
    if granted == "write-all":
        return {"write-all"}
    if not isinstance(granted, dict):
        return set()
    return {f"{scope}: write" for scope in WRITE_SCOPES if granted.get(scope) == "write"}


def secrets_held(job: dict) -> "set[str]":
    found = {secret_name(match) for text in expressions(job) for match in SECRET.finditer(text)}
    found.discard(None)
    return found | {"secrets: inherit"} if job.get("secrets") == "inherit" else found


def secret_name(match: "re.Match[str]") -> "str | None":
    name = match.group(1) or match.group(2)
    if name is None:
        return "secrets (the whole context, or a computed name)"
    return None if name.upper() == "GITHUB_TOKEN" else f"secrets.{name}"


def expressions(value: object, key: object = None) -> "list[str]":
    """Every expression in `value`: each `${{ }}` body, and each `if:` whole."""
    if isinstance(value, dict):
        return [found for k, v in value.items() for found in expressions(v, k)]
    if isinstance(value, list):
        return [found for item in value for found in expressions(item)]
    text = str(value)
    return [text] if key == "if" else EXPRESSION.findall(text)


def as_list(value: object) -> "list[str]":
    if value is None:
        return []
    return [value] if isinstance(value, str) else list(value)


def publishes(job: dict) -> bool:
    """Whether the job holds a publish credential or carries a publish marker."""
    return bool(credentials(job)) or marked(job)


def marked(job: dict) -> bool:
    """Whether the job, or a job it calls at any depth, carries a publish
    marker -- or, called, holds a credential."""
    reached = [inner for _, inner in walk("", job)]
    return any(own_marker(inner) for inner in reached) or any(credentials(inner) for inner in reached[1:])


def own_marker(job: dict) -> bool:
    return bool(publish_markers(job))


def publish_markers(job: dict) -> "list[str]":
    """The job's own publish commands, as written -- or, for a reusable workflow
    of another repository (unreadable from here), the call itself unless declared."""
    uses = str(job.get("uses", ""))
    if REMOTE_CALL.match(uses):
        target = uses.split("@")[0]
        return [] if target in DECLARED_REMOTE_CALLS else [f"remote call {target}"]
    return [match.group(0) for match in PUBLISH_MARKERS.finditer(step_text(job.get("steps") or []))]


# The only spelling of a call to another repository's workflow the readers
# accept: `owner/repo/.github/workflows/<file>@<ref>`, no `..` or `./`.
REMOTE_CALL_SHAPE = re.compile(r"[\w-][\w.-]*/[\w.-]+/\.github/workflows/[\w-][\w.-]*\.ya?ml@[\w./-]+")


def call_problem(uses: str) -> "str | None":
    """Why a job's `uses:` is a call the walker would not follow: a local call
    is `./.github/workflows/<file>`, a remote one has the shape above."""
    if LOCAL_CALL.fullmatch(uses) or REMOTE_CALL_SHAPE.fullmatch(uses):
        return None
    return f"{uses!r} is neither a local nor a remote call in its one spelling"


def walk(label: str, job: dict, seen: "tuple[str, ...]" = ()):
    """The job and, through each local call, every job it runs, at any depth:
    the one walker every reading of a call uses. A cycle ends at its repeat."""
    yield label, job
    called = LOCAL_CALL.match(str(job.get("uses", "")))
    if called is None or called.group("name") in seen:
        return
    for name, inner in jobs_of(load(called.group("name"))).items():
        yield from walk(f"{label} -> {name}", inner, (*seen, called.group("name")))


def step_text(steps: "list[dict]") -> str:
    """What the steps execute: each `uses:` with its `command:` input, the steps
    of a local composite action, and each `run:` line that is not a comment."""
    lines = []
    for step in steps:
        uses = str(step.get("uses", ""))
        lines.append(f"{uses} {(step.get('with') or {}).get('command', '')}")
        lines.append(composite_text(uses))
        lines.extend(
            line for line in str(step.get("run", "")).splitlines() if not line.strip().startswith("#")
        )
    return "\n".join(lines)


def composite_text(uses: str) -> str:
    """What a local composite action runs; empty for anything else."""
    local = LOCAL_ACTION.match(uses)
    if local is None:
        return ""
    folder = REPO_ROOT / local.group("path")
    found = [folder / name for name in ("action.yml", "action.yaml") if (folder / name).is_file()]
    runs = load_yaml(found[0].read_text(encoding="utf-8")).get("runs", {}) if found else {}
    return step_text(runs.get("steps") or []) if runs.get("using") == "composite" else ""


def ancestors(jobs: dict, name: str) -> "set[str]":
    """Every job `name` needs, directly or transitively."""
    seen: "set[str]" = set()
    stack = as_list(jobs[name].get("needs"))
    while stack:
        need = stack.pop()
        if need not in seen:
            seen.add(need)
            stack.extend(as_list(jobs[need].get("needs")))
    return seen


def gated(jobs: dict, name: str, gate: str) -> bool:
    """Whether `name` can run only once `gate` has succeeded.

    Without a status function the runner adds `success()`, so one gated need
    is enough. With one, a failed need no longer skips the job: only the
    needs its condition demands `success` of, as a top-level `&&` term, carry
    the gate. Anything the condition reader cannot vouch for is not gated.
    """
    if name == gate:
        return True
    job = jobs[name]
    needs = as_list(job.get("needs"))
    condition = str(job.get("if", ""))
    try:
        if uses_status_function(condition):
            needs = [need for need in needs if need in demanded_successes(conjuncts(condition))]
    except ConditionError:
        return False
    return any(gated(jobs, need, gate) for need in needs)


def release_workflow_names() -> "set[str]":
    """The `name:` of each train, of the workflow that tags, and of every workflow
    that holds a credential and starts on a release trigger."""
    names = {load(workflow)["name"] for workflow in (*TRAINS, "tag-release.yml")}
    for path in sorted(WORKFLOW_DIR.glob("*.yml")):
        document = load(path.name)
        holds = any(credentials(job) for job in jobs_of(document).values())
        if holds and release_trigger(triggers(document), set()):
            names.add(document["name"])
    return names


def release_trigger(on: dict, releases: "set[str]") -> "str | None":
    """The trigger that starts a workflow after a release, if it has one."""
    for event in ("release", "create", "registry_package", "repository_dispatch", "deployment", "deployment_status"):
        if event in on:
            return event
    if "push" in on and pushes_tags(on["push"] or {}):
        return "push.tags"
    watched = set(as_list((on.get("workflow_run") or {}).get("workflows")))
    return "workflow_run" if watched & releases else None


def pushes_tags(push: dict) -> bool:
    # A push filtered on branches only never runs for a tag; with no ref
    # filter at all (paths are not read for a tag) it runs for every tag.
    if push.get("tags") or push.get("tags-ignore"):
        return True
    return not (push.get("branches") or push.get("branches-ignore"))


def gate_problems(
    jobs: dict, gate: str, not_publishing: "set[str]", writers: "frozenset[str]" = frozenset()
) -> "list[str]":
    """Why a train's jobs can publish past its gate; empty when they cannot."""
    problems = (job_problem(jobs, name, gate, not_publishing, writers) for name in jobs)
    return [f"{name}: {problem}" for name, problem in zip(jobs, problems) if problem]


def job_problem(
    jobs: dict, name: str, gate: str, not_publishing: "set[str]", writers: "frozenset[str]"
) -> "str | None":
    job = jobs[name]
    if name in not_publishing:
        return declared_problem(job, REPO_WRITE if name in writers else set())
    if gated(jobs, name, gate):
        return None
    if gate not in ancestors(jobs, name):
        return f"does not need `{gate}`, directly or transitively"
    return f"a status function runs it, or a job it needs, past a failed `{gate}`"


def declared_problem(job: dict, allowed: "set[str]") -> "str | None":
    """Why a job declared non-publishing is one after all."""
    held = credentials(job) - allowed
    if held:
        return f"declared non-publishing, but it holds {sorted(held)}"
    return "declared non-publishing, but it publishes" if marked(job) else None


def writers_of(workflow: str) -> "frozenset[str]":
    return frozenset(job for train, job in REPO_WRITERS if train == workflow)


class TrainsPublishOnlyPastTheirGate(unittest.TestCase):
    def test_every_publishing_job_waits_for_the_gate(self) -> None:
        for workflow, (gate, not_publishing) in TRAINS.items():
            with self.subTest(workflow=workflow):
                jobs = jobs_of(load(workflow))
                self.assertIn(gate, jobs)
                self.assertEqual(not_publishing - set(jobs), set(), "a declared job no longer exists")
                self.assertEqual(gate_problems(jobs, gate, not_publishing, writers_of(workflow)), [])

    def test_every_workflow_declares_its_permissions(self) -> None:
        # Undeclared, a job runs on the repository's default token, which may
        # write: the credential predicate above could not see it.
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            document = load(path.name)
            if "permissions" in document:
                continue
            for name, job in document["jobs"].items():
                with self.subTest(workflow=path.name, job=name):
                    self.assertIn("permissions", job)

    def test_each_repository_writer_is_declared_non_publishing(self) -> None:
        for (workflow, job), reason in REPO_WRITERS.items():
            with self.subTest(workflow=workflow, job=job):
                self.assertIn(job, TRAINS[workflow][1])
                self.assertTrue(reason)

    def test_the_trains_do_publish(self) -> None:
        # The phenomenon first: a marker list that matched nothing would make
        # every check above vacuous.
        expected = {
            "release-memory.yml": {"publish-crate", "publish-npm", "publish-mcpb", "publish-release-notes"},
            "release.yml": {"publish-crates", "publish-npm", "publish-docker", "github-release"},
            "docker-publish.yml": {"build-push", "merge-manifest"},
            "release-mcpb.yml": {"release-and-publish"},
        }
        for workflow, names in expected.items():
            jobs = jobs_of(load(workflow))
            for name in names:
                with self.subTest(workflow=workflow, job=name):
                    self.assertTrue(credentials(jobs[name]), "no credential: the predicate sees nothing")
                    self.assertTrue(marked(jobs[name]), "no marker")

    def test_no_other_workflow_publishes_after_a_release(self) -> None:
        releases = release_workflow_names()
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            if path.name in TRAINS:
                continue
            document = load(path.name)
            trigger = release_trigger(triggers(document), releases)
            if trigger is None:
                continue
            with self.subTest(workflow=path.name, trigger=trigger):
                self.assertFalse(
                    any(publishes(job) for job in jobs_of(document).values()),
                    f"publishes on `{trigger}`, outside both trains' gates",
                )

    def test_the_side_publishers_are_called_by_a_train_only(self) -> None:
        for workflow, caller, job in (
            ("release-mcpb.yml", "release-memory.yml", "publish-mcpb"),
            ("docker-publish.yml", "release.yml", "publish-docker"),
        ):
            with self.subTest(workflow=workflow):
                self.assertEqual(set(triggers(load(workflow))), {"workflow_call", "workflow_dispatch"})
                self.assertEqual(load(caller)["jobs"][job]["uses"], f"./.github/workflows/{workflow}")


class GateProblemsRefusesEachShape(unittest.TestCase):
    """The checker, against the mutants it exists for."""

    GATE = "guard"
    JOBS = {
        "validate": {"steps": []},
        "guard": {"needs": "validate", "steps": []},
        "build": {"needs": "validate", "steps": []},
        "publish": {"needs": ["build", "guard"], "steps": [{"run": "npm publish"}]},
        "verify": {
            "needs": ["publish"],
            "if": "always() && needs.publish.result == 'success'",
            "steps": [],
        },
    }
    NOT_PUBLISHING = {"validate", "guard", "build"}

    def problems(self, **changes: dict) -> "list[str]":
        jobs = {name: dict(job) for name, job in self.JOBS.items()}
        for name, change in changes.items():
            jobs[name].update(change)
        return gate_problems(jobs, self.GATE, self.NOT_PUBLISHING)

    def test_a_well_gated_train_passes(self) -> None:
        self.assertEqual(self.problems(), [])

    def test_a_publisher_without_the_gate_is_refused(self) -> None:
        # The publish-npm shape: needs only the build.
        self.assertTrue(self.problems(publish={"needs": ["build"]}))

    def test_a_status_function_past_the_gate_is_refused(self) -> None:
        # The github-release shape: always(), the gate needed but never read.
        self.assertTrue(self.problems(publish={"if": "always() && needs.build.result == 'success'"}))

    def test_a_status_function_that_reads_the_gate_passes(self) -> None:
        self.assertEqual(
            self.problems(publish={"if": "always() && needs.guard.result == 'success'"}), []
        )

    def test_a_publisher_hidden_in_the_non_publishing_list_is_refused(self) -> None:
        self.assertTrue(self.problems(build={"steps": [{"run": "cargo publish -p x"}]}))

    def test_a_publish_named_in_a_shell_comment_is_not_a_publish(self) -> None:
        self.assertEqual(self.problems(build={"steps": [{"run": "# then npm publish\necho ok"}]}), [])

    def test_a_dry_run_is_not_a_publish(self) -> None:
        self.assertEqual(self.problems(build={"steps": [{"run": "cargo publish --dry-run -p x"}]}), [])

    def test_a_success_demand_inside_an_or_is_refused(self) -> None:
        # m5: the demand is there, but an `||` beside it accepts a failure too.
        demand = "(needs.guard.result == 'success' || needs.guard.result == 'failure')"
        self.assertTrue(self.problems(publish={"if": f"always() && {demand}"}))

    def test_a_top_level_or_after_the_demand_is_refused(self) -> None:
        # m6: `a && b || c` binds as `(a && b) || c`; `c` alone runs it.
        self.assertTrue(
            self.problems(publish={"if": "always() && needs.guard.result == 'success' || inputs.force"})
        )

    def test_a_status_function_on_a_job_the_publisher_needs_is_refused(self) -> None:
        # m17b: the build needs the gate but runs past it, and the publisher
        # needs only the build.
        self.assertTrue(
            self.problems(
                build={"needs": ["validate", "guard"], "if": "always() && needs.validate.result == 'success'"},
                publish={"needs": ["build"]},
            )
        )

    def test_a_build_that_demands_the_gate_carries_it_to_the_publisher(self) -> None:
        self.assertEqual(
            self.problems(
                build={"needs": ["validate", "guard"], "if": "always() && needs.guard.result == 'success'"},
                publish={"needs": ["build"]},
            ),
            [],
        )

    def test_a_parenthesis_inside_a_string_neither_hides_nor_breaks_the_demand(self) -> None:
        demand = "needs.guard.result == 'success'"
        self.assertEqual(
            self.problems(publish={"if": f"always() && {demand} && !contains(github.ref, ')')"}), []
        )
        self.assertTrue(
            self.problems(publish={"if": f"always() && (github.ref == '(') || ({demand} == ')')"})
        )

    def test_a_status_function_named_in_a_string_is_not_one(self) -> None:
        # Without a status function a failed need skips the job: the gate is
        # read through `needs` alone.
        self.assertEqual(self.problems(publish={"if": "!contains(github.ref, 'always()')"}), [])

    def test_maturin_and_docker_pushes_are_publishes(self) -> None:
        for step in (
            {"run": "docker push ghcr.io/x/y:1"},
            {"run": "maturin upload dist/*"},
            {"run": "maturin publish"},
            {"uses": "PyO3/maturin-action@v1", "with": {"command": "upload", "args": "dist/*"}},
            {"uses": "PyO3/maturin-action@v1", "with": {"command": "publish"}},
        ):
            with self.subTest(step=step):
                self.assertTrue(self.problems(build={"steps": [step]}))
        built = {"uses": "PyO3/maturin-action@v1", "with": {"command": "sdist"}}
        self.assertEqual(self.problems(build={"steps": [built]}), [])

    def test_every_registry_and_release_writer_is_a_publish(self) -> None:
        for step in (
            {"uses": "actions/deploy-pages@v4"},
            {"run": "pnpm publish --no-git-checks"},
            {"run": "pnpm -r publish"},
            {"run": "yarn publish"},
            {"run": "yarn npm publish"},
            {"run": "npm --workspace sdk publish"},
            {"run": "npm -w sdk publish"},
            {"run": "uv publish"},
            {"run": "poetry publish --build"},
            {"run": "hatch publish"},
            {"run": "crane push img.tar ghcr.io/x/y:1"},
            {"run": "skopeo copy oci:img docker://ghcr.io/x/y:1"},
            {"run": "oras push ghcr.io/x/y:1 a.tar"},
            {"uses": "ncipollo/release-action@v1"},
            {"run": "gh api repos/o/r/releases -X POST -f tag_name=v1"},
            {"run": "gh api --method POST repos/o/r/releases"},
            {"run": "gh api repos/o/r/releases -f tag_name=v1"},
            # A trailing comment is not an argument.
            {"run": "cargo publish -p x  # --dry-run"},
            {"run": "npm publish # --dry-run later"},
        ):
            with self.subTest(step=step):
                self.assertTrue(self.problems(build={"steps": [step]}))

    def test_reads_and_rehearsals_are_not_publishes(self) -> None:
        for step in (
            {"run": "gh api repos/o/r/releases/latest --jq .tag_name"},
            {"run": "npm publish --dry-run"},
            {"run": "pnpm publish --dry-run"},
            {"run": "cargo publish --dry-run -p x # then for real"},
        ):
            with self.subTest(step=step):
                self.assertEqual(self.problems(build={"steps": [step]}), [])

    def test_a_publish_inside_a_local_composite_action_is_found(self) -> None:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        action = root / ".github" / "actions" / "pub"
        action.mkdir(parents=True)
        (action / "action.yml").write_text(
            "name: pub\nruns:\n  using: composite\n  steps:\n"
            "    - shell: bash\n      run: npm publish\n",
            encoding="utf-8",
        )
        with mock.patch(f"{__name__}.REPO_ROOT", root):
            self.assertTrue(self.problems(build={"steps": [{"uses": "./.github/actions/pub"}]}))

    def test_a_credential_makes_a_publisher_without_any_marker(self) -> None:
        for credential in (
            {"environment": "npm"},
            {"permissions": {"contents": "write"}},
            {"permissions": {"id-token": "write"}},
            {"permissions": {"pages": "write"}},
            {"permissions": "write-all"},
            {"env": {"TOKEN": "${{ secrets.NPM_TOKEN }}"}},
            {"steps": [{"run": "./publish.sh", "env": {"T": "${{ secrets['PYPI_TOKEN'] }}"}}]},
            {"uses": "./.github/workflows/x.yml", "secrets": "inherit"},
        ):
            with self.subTest(credential=credential):
                # No marker anywhere: the declared non-publishing build holds it.
                self.assertTrue(self.problems(build=credential))

    def test_a_read_only_job_or_the_github_token_is_no_credential(self) -> None:
        for job in (
            {"permissions": {"contents": "read", "checks": "read"}},
            {"permissions": {}},
            {"env": {"GH_TOKEN": "${{ secrets.GITHUB_TOKEN }}"}},
            {"env": {"GH_TOKEN": "${{ github.token }}"}},
        ):
            with self.subTest(job=job):
                self.assertEqual(self.problems(build=job), [])

    def test_a_repository_writer_may_hold_contents_write_only(self) -> None:
        jobs = {name: dict(job) for name, job in self.JOBS.items()}
        jobs["build"]["permissions"] = {"contents": "write", "pull-requests": "write"}
        self.assertEqual(gate_problems(jobs, self.GATE, self.NOT_PUBLISHING, frozenset({"build"})), [])
        self.assertTrue(gate_problems(jobs, self.GATE, self.NOT_PUBLISHING))
        jobs["build"]["permissions"] = {"contents": "write", "packages": "write"}
        self.assertTrue(gate_problems(jobs, self.GATE, self.NOT_PUBLISHING, frozenset({"build"})))

    def test_a_remote_reusable_workflow_counts_as_a_publisher(self) -> None:
        # Its steps cannot be read from here: unless declared, it is assumed to publish.
        remote = {"uses": "other/repo/.github/workflows/release.yml@v1"}
        self.assertTrue(self.problems(build=remote))


class EveryTriggerThatFollowsARelease(unittest.TestCase):
    """`release_trigger`, against each way a workflow can start after a release."""

    RELEASES = {"Release"}

    def trigger(self, on: dict) -> "str | None":
        return release_trigger(on, self.RELEASES)

    def test_each_trigger_is_found(self) -> None:
        for on in (
            {"push": {"tags": ["v*"]}},
            {"push": {"tags-ignore": ["nightly"]}},
            {"push": None},
            {"push": {"paths": ["src/**"]}},
            {"release": {"types": ["published"]}},
            {"release": None},
            {"workflow_run": {"workflows": ["Release"], "types": ["completed"]}},
            # A tag created by any means, a push or the API.
            {"create": None},
            {"registry_package": {"types": ["published"]}},
            {"repository_dispatch": None},
        ):
            with self.subTest(on=on):
                self.assertIsNotNone(self.trigger(on))

    def test_the_scalar_and_list_forms_of_on_are_read(self) -> None:
        for document in ({True: "release"}, {True: "push"}, {True: "create"}, {True: ["pull_request", "release"]}):
            with self.subTest(document=document):
                self.assertIsNotNone(self.trigger(triggers(document)))

    def test_branch_pushes_and_other_workflows_are_not_releases(self) -> None:
        for on in (
            {"push": {"branches": ["develop"]}},
            {"push": {"branches-ignore": ["main"]}},
            {"workflow_run": {"workflows": ["CI"]}},
            {"pull_request": None, "schedule": [{"cron": "0 0 * * *"}]},
        ):
            with self.subTest(on=on):
                self.assertIsNone(self.trigger(on))

    def test_the_release_workflows_are_found_by_name(self) -> None:
        names = release_workflow_names()
        for workflow in (*TRAINS, "tag-release.yml", "release-mcpb.yml", "docker-publish.yml"):
            with self.subTest(workflow=workflow):
                self.assertIn(load(workflow)["name"], names)


TOLERANCE_KEYS = ("if", "continue-on-error")


def gate_integrity_problems(jobs: dict, gate: str) -> "list[str]":
    """Why the gate job, or a job it calls at any depth (`walk`), may not run in full."""
    return [problem for label, job in walk(gate, jobs[gate]) for problem in tolerance(label, job)]


def tolerance(name: str, job: dict) -> "list[str]":
    """Each `if:` or `continue-on-error` on the job and on its steps."""
    found = [f"{name}: `{key}`" for key in TOLERANCE_KEYS if key in job]
    for step in job.get("steps") or []:
        label = step.get("name") or step.get("uses")
        found += [f"{name} / {label}: `{key}`" for key in TOLERANCE_KEYS if key in step]
    return found


class TheGatesThemselvesAlwaysRun(unittest.TestCase):
    """A gate that can be skipped, or fail without failing, gates nothing.

    A job skipped by its `if:` is `skipped` and a called workflow whose jobs all
    skipped is `success` to its caller; a step with `continue-on-error` fails
    without failing its job.
    """

    def test_the_train_gates_carry_no_skip_and_no_tolerance(self) -> None:
        for workflow, (gate, _) in TRAINS.items():
            with self.subTest(workflow=workflow):
                self.assertEqual(gate_integrity_problems(jobs_of(load(workflow)), gate), [])

    def test_the_guard_workflow_is_read_through_the_call(self) -> None:
        jobs = {"guard": {"uses": "./.github/workflows/memory-upgrade-guard.yml"}}
        self.assertEqual(gate_integrity_problems(jobs, "guard"), [])
        self.assertEqual(
            gate_integrity_problems({"guard": {"if": "github.event_name == 'pull_request'", "steps": []}}, "guard"),
            ["guard: `if`"],
        )
        self.assertEqual(
            gate_integrity_problems(
                {"guard": {"steps": [{"name": "Replay", "run": "x", "continue-on-error": True}]}}, "guard"
            ),
            ["guard / Replay: `continue-on-error`"],
        )


if __name__ == "__main__":
    unittest.main()
