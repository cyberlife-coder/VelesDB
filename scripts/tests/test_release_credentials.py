"""What a job can publish with, and what it can start.

The companion of `test_release_publish_gates`, whose publisher predicate is
structural -- a job that holds a publish credential publishes -- and so is
only as strong as its reading of a credential. This suite pins that reading:

* any reference to a secret other than GITHUB_TOKEN is one, wherever it is
  written: a step, the job, the workflow-level `env` every job inherits, a
  whole `toJSON(secrets)` or a computed `secrets[...]` name;
* `actions: write` is one: it starts any workflow, a publisher included. The
  one workflow that holds it to start the trains, `tag-release.yml`, is held
  structurally: a credential-holding job dispatches nothing but a train, by
  file name, in any spelling (`gh workflow run`, quoted, through a variable
  such as `$GH workflow run`, a POST to a `.../dispatches` endpoint, or
  github-script's `createWorkflowDispatch`). This scan is defense in depth:
  a side publisher started alone is refused by its own check, which asks the
  train's run of that tag (`--train-run`, scripts/check-release-version.py);
  the scan only keeps such a start from being written at all;
* a called workflow asks for no more than its caller grants: GitHub refuses
  the whole call otherwise, so a side publisher would never run;
* "a release workflow" -- whose `workflow_run` follows a release -- is one
  that holds a credential and starts on a release trigger, or a train, or
  the workflow that tags: `CI` is none of them.
"""

from __future__ import annotations

import re
import shlex
import unittest
from unittest import mock

from scripts.tests import test_release_publish_gates as gates
from scripts.tests import test_release_versions as versions

from scripts.tests.test_release_publish_gates import (
    LOCAL_CALL,
    TRAINS,
    WORKFLOW_DIR,
    credentials,
    jobs_of,
    load,
    release_trigger,
    release_workflow_names,
    step_text,
    triggers,
)

# The only workflows a job may start: the trains, by file name. Each side
# publisher is called by its train, behind the train's gate.
DISPATCHABLE = {"release.yml", "release-memory.yml"}
# The command through its line continuations, whatever names the `gh` binary.
WORKFLOW_RUN = re.compile(r"\bworkflow\s+run\b(?P<rest>(?:\\\n|\\.|[^\\\n])*)")
# github-script's REST call: the workflow is a literal file name, or it is refused.
CREATE_DISPATCH = re.compile(r"\bcreateWorkflowDispatch\s*\((?P<args>[^)]*)\)?")
WORKFLOW_ID = re.compile(r"\bworkflow_id\s*:\s*(?P<quote>['\"`])(?P<file>[^'\"`]+)(?P=quote)")
DISPATCHES = re.compile(r"(?P<path>[^\s'\"]*)/dispatches\b")
TRAIN_DISPATCH = re.compile(r"actions/workflows/(?P<file>[^/\s'\"]+)$")
# `gh workflow run` options that take a value; the first other word is the workflow.
VALUE_OPTIONS = {"--ref", "-r", "--field", "-f", "--raw-field", "-F", "--repo", "-R"}
LEVELS = {"none": 0, "read": 1, "write": 2}


def dispatch_problems(text: str) -> "list[str]":
    """Each workflow start in `text` that is not a train named by its file."""
    problems = [problem for match in WORKFLOW_RUN.finditer(text) if (problem := run_problem(match.group("rest")))]
    problems += api_problems(text, DISPATCHES, "path", TRAIN_DISPATCH, "POST {}/dispatches")
    problems += api_problems(text, CREATE_DISPATCH, "args", WORKFLOW_ID, "createWorkflowDispatch({})")
    return problems


def api_problems(text: str, call: re.Pattern, group: str, train: re.Pattern, label: str) -> "list[str]":
    """Each API start in `text` whose target is not a train by file name."""
    problems = []
    for match in call.finditer(text):
        target = train.search(match.group(group))
        if target is None or target.group("file") not in DISPATCHABLE:
            problems.append(f"{label.format(match.group(group))} starts something other than a train")
    return problems


def dispatch_text(job: dict) -> str:
    """What the job's steps execute, with every `with:` input: a github-script
    `script` runs as surely as a `run:` does."""
    steps = job.get("steps") or []
    inputs = [str(value) for step in steps for value in (step.get("with") or {}).values()]
    return "\n".join([step_text(steps), *inputs])


def run_problem(rest: str) -> "str | None":
    try:
        words = shlex.split(rest.replace("\\\n", " "), comments=True)
    except ValueError:
        return f"unreadable `gh workflow run{rest}`"
    target = first_operand(words)
    return None if target in DISPATCHABLE else f"`gh workflow run` starts {target!r}, not a train by file name"


def first_operand(words: "list[str]") -> "str | None":
    skip = False
    for word in words:
        if skip:
            skip = False
        elif word in VALUE_OPTIONS:
            skip = True
        elif not word.startswith("-"):
            return word
    return None


def granted(job: dict) -> "dict[str, int]":
    """The job's permissions as levels; `read-all`/`write-all` expanded over the scopes named."""
    given = job.get("permissions")
    if isinstance(given, dict):
        return {scope: LEVELS.get(str(level), 0) for scope, level in given.items()}
    return {"*": {"read-all": 1, "write-all": 2}.get(str(given), 0)}


def excess(caller: "dict[str, int]", called: "dict[str, int]") -> "list[str]":
    """Each scope the called job asks above what its caller grants."""
    def allowed(scope: str) -> int:
        return caller.get(scope, caller.get("*", 0))

    return [f"{scope}: {level}" for scope, level in called.items() if level > allowed(scope)]


class EverySecretIsACredential(unittest.TestCase):
    def test_each_spelling_of_a_secret_counts(self) -> None:
        for job in (
            {"env": {"T": "${{ secrets.NPM_TOKEN }}"}},
            {"env": {"T": "${{ SECRETS.npm_token }}"}},
            {"env": {"ALL": "${{ toJSON(secrets) }}"}},
            {"steps": [{"run": "echo '${{ toJson( secrets ) }}' > s.json"}]},
            {"env": {"T": "${{ secrets[format('{0}_TOKEN', inputs.registry)] }}"}},
            {"env": {"T": "${{ secrets[ 'PYPI_TOKEN' ] }}"}},
            {"with": {"token": "${{ secrets.GITHUB_TOKEN || secrets.FALLBACK }}"}},
            {"uses": "./.github/workflows/x.yml", "secrets": {"t": "${{ secrets.T }}"}},
        ):
            with self.subTest(job=job):
                self.assertTrue(credentials(job))

    def test_the_github_token_and_lookalikes_are_none(self) -> None:
        for job in (
            {"env": {"T": "${{ secrets.GITHUB_TOKEN }}", "U": "${{ secrets['github_token'] }}"}},
            {"env": {"S": "${{ inputs.secrets }}", "V": "${{ vars.secrets_url }}"}},
            {"steps": [{"run": "echo no secrets here; gh secret list"}]},
        ):
            with self.subTest(job=job):
                self.assertEqual(credentials(job), set())

    def test_a_workflow_level_secret_counts_for_every_job(self) -> None:
        document = {
            "env": {"NPM": "${{ secrets.NPM_TOKEN }}"},
            "permissions": {"contents": "read"},
            "jobs": {"a": {"steps": [{"run": "true"}]}, "b": {"permissions": {}, "steps": []}},
        }
        for name, job in jobs_of(document).items():
            with self.subTest(job=name):
                self.assertIn("secrets.NPM_TOKEN", credentials(job))

    def test_actions_write_is_a_credential(self) -> None:
        self.assertEqual(credentials({"permissions": {"actions": "write"}}), {"actions: write"})
        self.assertEqual(credentials({"permissions": {"actions": "read"}}), set())


class OnlyTheTrainsAreStarted(unittest.TestCase):
    def test_no_credential_holding_job_starts_anything_but_a_train(self) -> None:
        starts = 0
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            for name, job in jobs_of(load(path.name)).items():
                if not credentials(job):
                    continue
                text = dispatch_text(job)
                starts += sum(len(p.findall(text)) for p in (WORKFLOW_RUN, DISPATCHES, CREATE_DISPATCH))
                with self.subTest(workflow=path.name, job=name):
                    self.assertEqual(dispatch_problems(text), [])
        self.assertGreater(starts, 0, "tag-release starts the trains: a reader that sees none is blind")

    def test_a_script_input_is_read_like_a_run(self) -> None:
        job = {"steps": [{"uses": "actions/github-script@0", "with": {"script": (
            "await github.rest.actions.createWorkflowDispatch({owner: 'o', repo: 'r', workflow_id: 'docker-publish.yml', ref: 'v1'})"
        )}}]}
        self.assertTrue(dispatch_problems(dispatch_text(job)))

    def test_tag_release_holds_the_credential_it_dispatches_with(self) -> None:
        jobs = jobs_of(load("tag-release.yml"))
        self.assertTrue(any("actions: write" in credentials(job) for job in jobs.values()))

    def test_the_trains_by_file_name_pass(self) -> None:
        for text in (
            'gh workflow run release-memory.yml \\\n  --ref "$TAG" \\\n  --field version="$VERSION"',
            'gh workflow run --ref "$TAG" release.yml -f version=1',
            'gh api -X POST "repos/$GITHUB_REPOSITORY/actions/workflows/release.yml/dispatches" -f ref="$TAG"',
            "github.rest.actions.createWorkflowDispatch({owner, repo, workflow_id: 'release-memory.yml', ref: tag})",
        ):
            with self.subTest(text=text):
                self.assertEqual(dispatch_problems(text), [])

    def test_every_other_spelling_is_refused(self) -> None:
        for text in (
            'gh workflow run release-mcpb.yml --ref "$TAG" --field version="$VERSION"',
            'gh workflow run "Publish MCPB to MCP Registry" --ref "$TAG"',
            "gh workflow run 'docker-publish.yml' -f version=8.2.0",
            'gh workflow run "$WORKFLOW"',
            "gh workflow run 123456",
            'gh api -X POST "repos/$GITHUB_REPOSITORY/actions/workflows/release-mcpb.yml/dispatches" -f ref="$TAG"',
            "gh api repos/o/r/actions/workflows/98765/dispatches -f ref=v1",
            'gh api repos/o/r/dispatches -f event_type=released',
            'curl -X POST "https://api.github.com/repos/o/r/actions/workflows/docker-publish.yml/dispatches"',
            "gh workflow run 'unterminated",
            '$GH workflow run release-mcpb.yml --ref "$TAG"',
            '"$gh_bin" workflow run docker-publish.yml',
            "await github.rest.actions.createWorkflowDispatch({owner, repo, workflow_id: 'release-mcpb.yml', ref})",
            "github.rest.actions.createWorkflowDispatch({ ...context.repo, workflow_id: name, ref })",
        ):
            with self.subTest(text=text):
                self.assertTrue(dispatch_problems(text))


class CalledWorkflowsAskNoMoreThanTheCallerGrants(unittest.TestCase):
    def test_each_local_call_fits_its_caller_s_permissions(self) -> None:
        calls = 0
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            for name, job in jobs_of(load(path.name)).items():
                called = LOCAL_CALL.match(str(job.get("uses", "")))
                if called is None:
                    continue
                calls += 1
                for inner, inner_job in jobs_of(load(called.group("name"))).items():
                    with self.subTest(caller=f"{path.name}:{name}", called=f"{called.group('name')}:{inner}"):
                        self.assertEqual(excess(granted(job), granted(inner_job)), [])
        self.assertGreaterEqual(calls, 3)

    def test_a_scope_above_the_caller_s_is_found(self) -> None:
        caller = granted({"permissions": {"contents": "write", "id-token": "write"}})
        self.assertEqual(excess(caller, granted({"permissions": {"contents": "read", "actions": "read"}})), ["actions: 1"])
        self.assertEqual(excess(caller, granted({"permissions": {"contents": "write"}})), [])
        self.assertEqual(excess(granted({"permissions": "read-all"}), granted({"permissions": {"packages": "write"}})), ["packages: 2"])


NESTED = {
    "outer.yml": {"permissions": {"contents": "read"}, "jobs": {
        "call": {"permissions": {"contents": "read", "id-token": "write"}, "uses": "./.github/workflows/inner.yml"},
    }},
    "inner.yml": {"permissions": {"contents": "read"}, "jobs": {
        "call": {"permissions": {"contents": "read", "id-token": "write"}, "uses": "./.github/workflows/innermost.yml"},
    }},
    "innermost.yml": {"permissions": {"contents": "read", "id-token": "write"}, "jobs": {
        "pub": {"steps": [{"run": "npm publish --provenance --access public"}]},
    }},
}


class OneWalkerReachesEveryDepth(unittest.TestCase):
    """A local call is followed to every depth, by the one walker that both the
    publisher reading and the pre-release declarations use."""

    def walk_with(self, documents: dict):
        return mock.patch.object(gates, "load", side_effect=lambda name: documents[name])

    def test_every_job_of_a_nested_call_is_reached(self) -> None:
        with self.walk_with(NESTED):
            labels = [label for label, _ in gates.walk("top", {"uses": "./.github/workflows/outer.yml"})]
        self.assertEqual(labels, ["top", "top -> call", "top -> call -> call", "top -> call -> call -> pub"])

    def test_a_cycle_ends(self) -> None:
        loop = {"a.yml": {"jobs": {"j": {"uses": "./.github/workflows/a.yml"}}}}
        with self.walk_with(loop):
            self.assertEqual(len(list(gates.walk("top", {"uses": "./.github/workflows/a.yml"}))), 2)

    def test_the_innermost_publisher_is_seen_from_the_top(self) -> None:
        with self.walk_with(NESTED):
            self.assertTrue(gates.marked({"uses": "./.github/workflows/outer.yml"}))
            jobs = dict(versions.declared_jobs_of("top", {"uses": "./.github/workflows/outer.yml"}))
        self.assertIn("npm publish", versions.publish_markers(jobs["top -> call -> call -> pub"]))
        self.assertIn("id-token: write", credentials(jobs["top -> call -> call -> pub"]))


    def test_a_skip_two_calls_below_a_gate_is_found(self) -> None:
        wrapped = {
            "zz-wrap.yml": {"jobs": {"wrap": {"uses": "./.github/workflows/zz-guard.yml"}}},
            "zz-guard.yml": {"jobs": {"replay": {"if": "github.event_name == 'pull_request'", "steps": [{"run": "x"}]}}},
        }
        with self.walk_with(wrapped):
            problems = gates.gate_integrity_problems({"guard": {"uses": "./.github/workflows/zz-wrap.yml"}}, "guard")
        self.assertEqual(problems, ["guard -> wrap -> replay: `if`"])

    def test_the_memory_gate_is_the_guard_workflow(self) -> None:
        # The gate integrity reading follows this call; pin that it is one.
        self.assertEqual(load("release-memory.yml")["jobs"]["upgrade-guard"]["uses"], "./.github/workflows/memory-upgrade-guard.yml")

    def test_a_remote_call_is_one_marker_for_every_reader(self) -> None:
        job = {"uses": "other/repo/.github/workflows/pub.yml@0123456789abcdef0123456789abcdef01234567", "permissions": {"packages": "write"}}
        self.assertTrue(gates.own_marker(job))
        self.assertEqual(gates.publish_markers(job), ["remote call other/repo/.github/workflows/pub.yml"])
        self.assertIs(gates.own_marker({"steps": [{"run": "echo hi"}]}), False)

    def test_every_call_has_a_shape_the_walker_reads(self) -> None:
        # A path the walker cannot follow is a call no reading sees.
        for uses in ("./.github/workflows/../workflows/x.yml", "./.github/workflows/./x.yml",
                     ".github/workflows/x.yml", "./.github/workflows/sub/x.yml",
                     "other/repo/.github/workflows/../x.yml@0123", "other/repo/.github/workflows/x.yml"):
            with self.subTest(uses=uses):
                self.assertIsNotNone(gates.call_problem(uses))
        for uses in ("./.github/workflows/docker-publish.yml", "other/repo/.github/workflows/pub.yml@0123abc"):
            with self.subTest(uses=uses):
                self.assertIsNone(gates.call_problem(uses))
        for path in sorted(gates.WORKFLOW_DIR.glob("*.yml")):
            for name, job in gates.load(path.name)["jobs"].items():
                if "uses" in job:
                    with self.subTest(workflow=path.name, job=name):
                        self.assertIsNone(gates.call_problem(str(job["uses"])))


class AReleaseWorkflowPublishesOnARelease(unittest.TestCase):
    def test_ci_is_no_release_and_cla_follows_none(self) -> None:
        names = release_workflow_names()
        self.assertNotIn(load("ci.yml")["name"], names)
        self.assertIsNone(release_trigger(triggers(load("cla.yml")), names))

    def test_the_trains_and_the_tagger_are(self) -> None:
        names = release_workflow_names()
        for workflow in (*TRAINS, "tag-release.yml"):
            with self.subTest(workflow=workflow):
                self.assertIn(load(workflow)["name"], names)

    def test_a_deployment_follows_a_release(self) -> None:
        for event in ("deployment", "deployment_status"):
            with self.subTest(event=event):
                self.assertEqual(release_trigger({event: None}, set()), event)


if __name__ == "__main__":
    unittest.main()
