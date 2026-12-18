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
  file name, in any spelling (`gh workflow run`, quoted, or a POST to a
  `.../dispatches` endpoint);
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
# The command through its line continuations.
WORKFLOW_RUN = re.compile(r"\bgh\s+workflow\s+run\b(?P<rest>(?:\\\n|\\.|[^\\\n])*)")
DISPATCHES = re.compile(r"(?P<path>[^\s'\"]*)/dispatches\b")
TRAIN_DISPATCH = re.compile(r"actions/workflows/(?P<file>[^/\s'\"]+)$")
# `gh workflow run` options that take a value; the first other word is the workflow.
VALUE_OPTIONS = {"--ref", "-r", "--field", "-f", "--raw-field", "-F", "--repo", "-R"}
LEVELS = {"none": 0, "read": 1, "write": 2}


def dispatch_problems(text: str) -> "list[str]":
    """Each workflow start in `text` that is not a train named by its file."""
    problems = [problem for match in WORKFLOW_RUN.finditer(text) if (problem := run_problem(match.group("rest")))]
    for match in DISPATCHES.finditer(text):
        target = TRAIN_DISPATCH.search(match.group("path"))
        if target is None or target.group("file") not in DISPATCHABLE:
            problems.append(f"POST {match.group('path')}/dispatches starts something other than a train")
    return problems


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
                text = step_text(job.get("steps") or [])
                starts += len(WORKFLOW_RUN.findall(text)) + len(DISPATCHES.findall(text))
                with self.subTest(workflow=path.name, job=name):
                    self.assertEqual(dispatch_problems(text), [])
        self.assertGreater(starts, 0, "tag-release starts the trains: a reader that sees none is blind")

    def test_tag_release_holds_the_credential_it_dispatches_with(self) -> None:
        jobs = jobs_of(load("tag-release.yml"))
        self.assertTrue(any("actions: write" in credentials(job) for job in jobs.values()))

    def test_the_trains_by_file_name_pass(self) -> None:
        for text in (
            'gh workflow run release-memory.yml \\\n  --ref "$TAG" \\\n  --field version="$VERSION"',
            'gh workflow run --ref "$TAG" release.yml -f version=1',
            'gh api -X POST "repos/$GITHUB_REPOSITORY/actions/workflows/release.yml/dispatches" -f ref="$TAG"',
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
