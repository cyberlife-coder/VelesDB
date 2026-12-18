"""What a release publishes, and under which version.

The companion of `test_release_publish_gates`, which pins *whether* a job may
publish (past its train's gate); this suite pins *what* it publishes:

* every publisher that takes a version runs `scripts/check-release-version.py`
  before any push, and a publish is queued, never cancelled midway;
* that check is the one producer of the version every push consumes: its
  job exports only what the check step wrote (on a pass only), no other job
  reads the unchecked input, and every push reads a checked output -- so a
  refusal swallowed by its caller leaves nothing to push;
* a train's job that holds a credential runs for a final release only, unless
  it is declared able to serve a pre-release, with its reason; a side
  publisher dispatched alone publishes only what its train published on that
  commit;
* the check is the last step of its job, which nothing skips or tolerates:
  REL-06 and the packaging dry-run hold before a version is declared;
* every version a publisher names is the check's: an expression, or a shell
  variable, that names a version, a tag or a ref reads
  `needs.<check>.outputs.*` and nothing else, and the check's command line is
  read as the shell reads it, so a flag in a comment is no flag;
* docker-publish tags the image with the version `validate` checked, never
  with the ref, and `latest` follows that check's decision;
* a called workflow shares its caller's run: its artifact downloads name what
  they take, and no workflow tests for an event name it can never see.
"""

from __future__ import annotations

import re
import shlex
import unittest

from scripts.tests.test_release_publish_gates import (
    LOCAL_CALL,
    PUBLISH_MARKERS,
    REPO_WRITERS,
    WORKFLOW_DIR,
    ancestors,
    credentials,
    expressions,
    jobs_of,
    load,
    publishes,
    step_text,
    tolerance,
    triggers,
)
from scripts.tests.workflow_conditions import ConditionError, conjuncts


# Every publisher that takes a version, and the train whose manifest it is.
VERSION_TAKERS = {
    "release.yml": "workspace",
    "release-memory.yml": "memory",
    "docker-publish.yml": "workspace",
    "release-mcpb.yml": "memory",
}
CHECK_SCRIPT = "scripts/check-release-version.py"
# Each taker's check: (job, step id). The job exports what that step wrote.
CHECK_JOBS = {
    "release.yml": ("validate", "release-version"),
    "release-memory.yml": ("validate", "release-version"),
    "docker-publish.yml": ("check", "check"),
    "release-mcpb.yml": ("version", "v"),
}
CHECKED = ("version", "tag", "is_prerelease", "latest")
UNCHECKED = re.compile(r"\b(?:github\.event\.)?inputs\.version\b", re.I)
FINAL_ONLY = "needs.validate.outputs.is_prerelease == 'false'"
TRAIN_FILES = ("release.yml", "release-memory.yml")
# The jobs of a train that hold a credential and still run for a pre-release:
# the credentials each may hold (its called workflow's jobs included), the
# publish commands it may carry, and why. Every other credential holder of a
# train carries FINAL_ONLY as a top-level `if:` term: a new one is final-only
# until declared, and a declared one gains nothing undeclared.
GITHUB_RELEASE = r"softprops/action-gh-release|gh release (?:create|upload|edit)\b"
PRERELEASE_CAPABLE = {
    ("release.yml", "publish-docker"): (
        frozenset({"packages: write", "id-token: write", "attestations: write"}),
        r"docker/build-push-action|imagetools create",
        "an rc image is tagged with its own version only; `latest` follows the check, false for a pre-release",
    ),
    ("release.yml", "github-release"): (
        frozenset({"contents: write"}), GITHUB_RELEASE,
        "creates the GitHub release with `prerelease:` from the check",
    ),
    ("release.yml", "back-merge"): (
        frozenset({"contents: write"}), r"(?!)",
        "opens the main-into-develop pull request, which carries no version; nothing leaves the repository",
    ),
    ("release-memory.yml", "publish-release-notes"): (
        frozenset({"contents: write"}), GITHUB_RELEASE,
        "creates the GitHub release with `--prerelease` from the check, so the release notes exist for an rc",
    ),
}
# A context reference in an expression: `github.ref_name`, `inputs['version']`,
# `toJSON(inputs)` (a whole context, no member).
CONTEXT = re.compile(
    r"(?<![\w.-])(?P<context>github|inputs|env|vars|needs|steps|jobs|matrix|strategy|runner)\b"
    r"(?P<members>(?:\s*\.\s*[\w-]+|\s*\[[^\]]*\])*)",
    re.I,
)
NAMES_A_VERSION = re.compile(r"version|ref|tag|sha", re.I)
# A shell variable whose name has one of these words: `$VERSION`, `$TAG`,
# `$GITHUB_REF_NAME`, `${PKG_VERSION}`.
VERSION_WORDS = {"version", "tag", "tags", "ref", "refs"}
EXPRESSION_BODY = re.compile(r"\$\{\{(.*)\}\}", re.S)
SHELL_READ = re.compile(r"\$\{?!?(?P<name>[A-Za-z_]\w*)")


def check_steps(workflow: str) -> "list[tuple[str, dict]]":
    """Each (job, step) of `workflow` that runs the release-version check."""
    return [
        (name, step)
        for name, job in load(workflow)["jobs"].items()
        for step in job.get("steps") or []
        if check_command(str(step.get("run", "")))
    ]


def check_command(run: str) -> "list[str]":
    """The check's arguments as the shell reads them: continuations joined,
    comments dropped -- a flag named in a comment is no flag. Empty when the
    step does not run the check."""
    for line in run.replace("\\\n", " ").splitlines():
        try:
            argv = shlex.split(line, comments=True)
        except ValueError:
            continue
        if argv[:2] == ["python3", CHECK_SCRIPT]:
            return argv[2:]
    return []


def check_train(run: str) -> "str | None":
    argv = check_command(run)
    return argv[argv.index("--train") + 1] if "--train" in argv[:-1] else None


def runs_check(job: dict, train: str) -> bool:
    return any(check_train(str(step.get("run", ""))) == train for step in job.get("steps") or [])


class EveryVersionIsCheckedBeforeAnyPush(unittest.TestCase):
    """`scripts/check-release-version.py` runs before any publish of a given version."""

    def test_every_publishing_job_needs_the_check(self) -> None:
        for workflow, train in VERSION_TAKERS.items():
            jobs = jobs_of(load(workflow))
            checkers = {name for name, job in jobs.items() if runs_check(job, train)}
            with self.subTest(workflow=workflow):
                self.assertTrue(checkers, "no job runs the release-version check")
            for name, job in jobs.items():
                if not publishes(job):
                    continue
                with self.subTest(workflow=workflow, job=name):
                    self.assertTrue(checkers & ancestors(jobs, name), "publishes before the version is checked")

    def test_no_inline_version_comparison_is_left(self) -> None:
        for workflow in VERSION_TAKERS:
            with self.subTest(workflow=workflow):
                text = (WORKFLOW_DIR / workflow).read_text(encoding="utf-8")
                self.assertNotRegex(text, r"WORKSPACE_VERSION|CRATE_VERSION")

    def test_a_publish_is_queued_never_cancelled(self) -> None:
        # Each has its own group, so the rule is never satisfied by absence.
        for workflow in VERSION_TAKERS:
            document = load(workflow)
            with self.subTest(workflow=workflow):
                self.assertIsInstance(document.get("concurrency"), dict, "no concurrency group")
            blocks = [document.get("concurrency")] + [job.get("concurrency") for job in document["jobs"].values()]
            for block in blocks:
                if isinstance(block, dict):
                    with self.subTest(workflow=workflow, group=block.get("group")):
                        self.assertIn(block.get("cancel-in-progress", False), (False, "false"))

    def test_every_check_step_reads_the_tags_and_cannot_be_swallowed(self) -> None:
        # The tags tie the version to a commit; `-euo pipefail` makes a failed
        # `git ls-remote` fail the step; an `||` would turn a refusal green.
        for workflow in VERSION_TAKERS:
            steps = check_steps(workflow)
            with self.subTest(workflow=workflow):
                self.assertTrue(steps)
            for job, step in steps:
                with self.subTest(workflow=workflow, job=job):
                    run = step["run"]
                    self.assertIn("--tags-file", check_command(run))
                    self.assertIn("set -euo pipefail", run)
                    self.assertNotIn("||", run)
                    self.assertNotIn("continue-on-error", step)
                    # The script writes the outputs, on a pass only; the step adds none.
                    self.assertNotIn("GITHUB_OUTPUT", run)

    def test_the_workspace_latest_follows_the_check(self) -> None:
        # Pinned by expression, from the output to the step that computed it.
        for workflow, job, step_id in (("release.yml", "validate", "release-version"), ("docker-publish.yml", "check", "check")):
            with self.subTest(workflow=workflow):
                found = load(workflow)["jobs"][job]
                self.assertEqual(found["outputs"]["latest"], f"${{{{ steps.{step_id}.outputs.latest }}}}")
                (step,) = [s for s in found["steps"] if s.get("id") == step_id]
                self.assertIn("--tags-file", check_command(step["run"]))
        steps = load("release.yml")["jobs"]["github-release"]["steps"]
        (create,) = [s for s in steps if str(s.get("uses", "")).startswith("softprops/action-gh-release@")]
        self.assertEqual(create["with"].get("make_latest"), "${{ needs.validate.outputs.latest }}")


def checked_term(check: str) -> re.Pattern:
    """A top-level `if:` term that is true only when the check passed."""
    return re.compile(rf"needs\.{re.escape(check)}\.outputs\.(?:version != ''|is_prerelease == 'false')", re.I)


def reads_checked_output(job: dict, check: str) -> bool:
    """Whether the job runs only on a version the check wrote."""
    if LOCAL_CALL.match(str(job.get("uses", ""))):
        # The called workflow's own check refuses an empty version.
        return (job.get("with") or {}).get("version") == f"${{{{ needs.{check}.outputs.version }}}}"
    try:
        terms = conjuncts(job["if"]) if "if" in job else []
    except ConditionError:
        return False
    return any(checked_term(check).fullmatch(term) for term in terms)


class TheCheckIsTheOneProducerOfTheVersion(unittest.TestCase):
    def test_the_check_job_exports_only_what_the_check_wrote(self) -> None:
        for workflow, (job, step_id) in CHECK_JOBS.items():
            outputs = load(workflow)["jobs"][job]["outputs"]
            with self.subTest(workflow=workflow):
                self.assertIn("version", outputs)
            for key, value in outputs.items():
                with self.subTest(workflow=workflow, output=key):
                    self.assertIn(key, CHECKED)
                    self.assertEqual(value, f"${{{{ steps.{step_id}.outputs.{key} }}}}")

    def test_no_other_job_reads_the_unchecked_version(self) -> None:
        for workflow, (check, _) in CHECK_JOBS.items():
            for name, job in load(workflow)["jobs"].items():
                if name == check:
                    continue
                with self.subTest(workflow=workflow, job=name):
                    self.assertEqual([e for e in expressions(job) if UNCHECKED.search(e)], [])

    def test_every_push_reads_a_checked_output(self) -> None:
        for workflow, (check, _) in CHECK_JOBS.items():
            for name, job in jobs_of(load(workflow)).items():
                if name == check or (workflow, name) in REPO_WRITERS or not publishes(job):
                    continue
                with self.subTest(workflow=workflow, job=name):
                    self.assertTrue(reads_checked_output(job, check), job.get("if"))

    def test_no_workflow_names_the_commit_for_the_check(self) -> None:
        # `--head` is a test seam: a workflow's check reads `git rev-parse HEAD`.
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            for name, job in load(path.name)["jobs"].items():
                for step in job.get("steps") or []:
                    run = str(step.get("run", ""))
                    if "check-release-version.py" in run:
                        with self.subTest(workflow=path.name, job=name):
                            self.assertNotIn("--head", run)


def top_terms(job: dict) -> "list[str]":
    """The job's top-level `if:` terms, lowercased; none when it cannot be read."""
    try:
        return [term.lower() for term in conjuncts(job["if"])] if "if" in job else []
    except ConditionError:
        return []


def declared_jobs(workflow: str, name: str) -> "list[tuple[str, dict]]":
    """The declared job and, when it calls a workflow, each job of that workflow."""
    job = jobs_of(load(workflow))[name]
    called = LOCAL_CALL.match(str(job.get("uses", "")))
    inner = jobs_of(load(called.group("name"))).items() if called else []
    return [(name, job), *((f"{name} -> {inner_name}", inner_job) for inner_name, inner_job in inner)]


def publish_markers(job: dict) -> "list[str]":
    """Each publish command or action the job's steps carry, as written."""
    return [match.group(0) for match in PUBLISH_MARKERS.finditer(step_text(job.get("steps") or []))]


class NoCredentialServesAPreReleaseUndeclared(unittest.TestCase):
    """The rule is inverted: final-only is the default for every credential."""

    def test_every_credential_holder_of_a_train_is_for_a_final_release(self) -> None:
        for workflow in TRAIN_FILES:
            check, _ = CHECK_JOBS[workflow]
            for name, job in jobs_of(load(workflow)).items():
                if name == check or (workflow, name) in PRERELEASE_CAPABLE or not credentials(job):
                    continue
                with self.subTest(workflow=workflow, job=name):
                    self.assertIn(FINAL_ONLY, top_terms(job), job.get("if"))

    def test_every_declared_job_exists_holds_a_credential_and_has_a_reason(self) -> None:
        for (workflow, name), (holds, _, reason) in PRERELEASE_CAPABLE.items():
            with self.subTest(workflow=workflow, job=name):
                self.assertIn(workflow, TRAIN_FILES)
                self.assertTrue(credentials(jobs_of(load(workflow))[name]), "declared, yet holds no credential")
                self.assertTrue(holds)
                self.assertGreater(len(reason.split()), 5)

    def test_a_declared_job_holds_and_publishes_only_what_it_declares(self) -> None:
        # Declared for a pre-release is no licence for anything else: a secret
        # or a registry command added to one of these jobs -- or to a job of
        # the workflow it calls -- runs for an rc too.
        for (workflow, name), (holds, publishes_to, _) in PRERELEASE_CAPABLE.items():
            for label, job in declared_jobs(workflow, name):
                with self.subTest(workflow=workflow, job=label):
                    self.assertLessEqual(credentials(job), holds)
                    self.assertEqual([m for m in publish_markers(job) if not re.match(publishes_to, m)], [])

    def test_a_call_passes_no_secret(self) -> None:
        job = jobs_of(load("release.yml"))["publish-docker"]
        self.assertNotIn("secrets", job)
        self.assertGreaterEqual(len(declared_jobs("release.yml", "publish-docker")), 3)

    def test_the_registry_publishers_are_among_the_credential_holders(self) -> None:
        expected = {
            "release.yml": {"publish-crates", "publish-pypi-wheels", "publish-pypi-sdist", "publish-pypi-common",
                            "publish-pypi-pure", "publish-npm"},
            "release-memory.yml": {"publish-crate", "publish-npm", "publish-mcpb", "publish-daemon-archive",
                                   "publish-wizard"},
        }
        for workflow, names in expected.items():
            jobs = jobs_of(load(workflow))
            for name in names:
                with self.subTest(workflow=workflow, job=name):
                    self.assertTrue(credentials(jobs[name]))
                    self.assertNotIn((workflow, name), PRERELEASE_CAPABLE)

    def test_a_term_inside_an_or_is_no_term(self) -> None:
        self.assertNotIn(FINAL_ONLY, top_terms({"if": f"{FINAL_ONLY} || inputs.publish_npm"}))
        self.assertIn(FINAL_ONLY, top_terms({"if": f"{FINAL_ONLY.upper()} && inputs.publish_npm"}))
        self.assertEqual(top_terms({"if": "(a"}), [])

    def test_the_mcp_registry_refuses_a_pre_release_on_its_own_dispatch(self) -> None:
        ((_, step),) = check_steps("release-mcpb.yml")
        self.assertIn("--final", check_command(step["run"]))


class TheCheckIsTheLastWordOfItsJob(unittest.TestCase):
    """The check runs last, in a job nothing skips and nothing tolerates.

    Its outputs are the version every publisher reads, so REL-06 (CI passed on
    the commit) and the packaging dry-run must hold before it declares one; a
    job-level `if:` would skip it (a skipped need is no failure to an `if:`
    with a status function), a `continue-on-error` would turn a refusal green.
    """

    def test_the_check_step_is_last(self) -> None:
        for workflow, (check, step_id) in CHECK_JOBS.items():
            steps = load(workflow)["jobs"][check]["steps"]
            with self.subTest(workflow=workflow):
                self.assertEqual(steps[-1].get("id"), step_id)
                self.assertTrue(check_command(steps[-1]["run"]))

    def test_the_check_job_carries_no_skip_and_no_tolerance(self) -> None:
        for workflow, (check, _) in CHECK_JOBS.items():
            with self.subTest(workflow=workflow):
                self.assertEqual(tolerance(check, load(workflow)["jobs"][check]), [])

    def test_the_memory_check_follows_rel_06_and_the_packaging_dry_run(self) -> None:
        names = [step.get("name", "") for step in load("release-memory.yml")["jobs"]["validate"]["steps"]]
        last = len(names) - 1
        for before in ("Verify CI passed on tagged commit (REL-06)", "Validate packaging (dry-run)"):
            with self.subTest(step=before):
                self.assertLess(names.index(before), last)


def version_references(expression: str) -> "list[str]":
    """Each context reference in `expression` that names a version, a tag or a
    ref -- or that cannot say what it names: a whole context, a computed index."""
    found = []
    for match in CONTEXT.finditer(expression):
        members = re.sub(r"\s+", "", match.group("members"))
        computed = re.search(r"\[(?!'[^']*'\])", members) is not None
        if not members or computed or NAMES_A_VERSION.search(members):
            found.append(match.group(0).strip())
    return found


def checked_reference(reference: str, check: str, steps: "list[dict] | tuple" = (), seen: frozenset = frozenset()) -> bool:
    """`needs.<check>.outputs.<checked>`, or the output of a step of `steps`
    that only passes checked values on (`fed_by_the_check`)."""
    flat = re.sub(r"\s+", "", reference).lower()
    if re.fullmatch(rf"needs\.{re.escape(check)}\.outputs\.(?:{'|'.join(CHECKED)})", flat):
        return True
    output = re.fullmatch(r"steps\.([\w-]+)\.outputs\.[\w-]+", flat)
    if output is None or output.group(1) in seen:
        return False
    producer = [step for step in steps if str(step.get("id", "")).lower() == output.group(1)]
    return len(producer) == 1 and fed_by_the_check(producer[0], check, steps, seen | {output.group(1)})


def fed_by_the_check(step: dict, check: str, steps: "list[dict] | tuple", seen: frozenset) -> bool:
    """Whether a step's outputs are the check's: an action, not a script, whose
    version-bearing inputs are all checked, recursively -- and that has one
    (metadata-action given none reads the ref)."""
    if "run" in step or "uses" not in step:
        return False
    refs = [ref for text in expressions({"with": step.get("with"), "env": step.get("env")}) for ref in version_references(text)]
    return bool(refs) and all(checked_reference(ref, check, steps, seen) for ref in refs)


def version_variables(run: str) -> "set[str]":
    """The shell variables a `run:` reads whose name has a version word."""
    names = {m.group("name") for m in SHELL_READ.finditer(run)}
    return {name for name in names if VERSION_WORDS & set(name.lower().split("_"))}


def environment_of(job: dict, step: dict) -> dict:
    return {**(job.get("workflow-env") or {}), **(job.get("env") or {}), **(step.get("env") or {})}


def variable_problems(job: dict, check: str) -> "list[str]":
    """Each version variable a step reads that is not the check's output."""
    steps = job.get("steps") or ()
    return [
        f"{step.get('name') or step.get('uses')}: ${name}"
        for step in steps
        for name in sorted(version_variables(str(step.get("run", ""))))
        if not variable_checked(name, step, environment_of(job, step), check, steps)
    ]


def variable_checked(name: str, step: dict, env: dict, check: str, steps: "list[dict] | tuple") -> bool:
    """Set from the environment to a checked output, and never in the script."""
    if re.search(rf"(?<![\w$]){re.escape(name)}\+?=", str(step.get("run", ""))):
        return False
    body = EXPRESSION_BODY.fullmatch(str(env.get(name, "")).strip())
    return body is not None and checked_reference(body.group(1).strip(), check, steps)


def publisher_problems(workflow: str) -> "dict[str, list[str]]":
    check, _ = CHECK_JOBS[workflow]
    problems = {}
    for name, job in jobs_of(load(workflow)).items():
        if name == check or not publishes(job):
            continue
        problems[name] = job_problems(job, check)
    return problems


def job_problems(job: dict, check: str) -> "list[str]":
    """Each version, tag or ref the job names that is not the check's."""
    refs = [ref for text in expressions(job) for ref in version_references(text)]
    steps = job.get("steps") or ()
    return [r for r in refs if not checked_reference(r, check, steps)] + variable_problems(job, check)


class EveryVersionAPublisherNamesIsTheChecks(unittest.TestCase):
    """A positive rule, not a blacklist: an expression or a shell variable of a
    publisher that names a version, a tag or a ref is `needs.<check>.outputs.*`
    (or the output of an action fed only by those); `inputs`, `github.event.inputs`, `github.ref*`,
    `GITHUB_REF*`, `env`/`vars` indirection and a variable set in the script
    all fail, whatever their spelling."""

    def test_every_publisher_names_only_the_checked_version(self) -> None:
        for workflow in CHECK_JOBS:
            for name, problems in publisher_problems(workflow).items():
                with self.subTest(workflow=workflow, job=name):
                    self.assertEqual(problems, [])

    def test_the_reader_sees_each_spelling(self) -> None:
        for expression in (
            "inputs.version", "inputs['version']", "github.event.inputs.version", "github.ref_name",
            "GitHub.Ref", "env.VERSION", "vars.RELEASE_TAG", "toJSON(inputs)", "inputs[format('v{0}', 1)]",
            "needs.build.outputs.version", "github.sha", "format('v{0}', inputs.version)",
        ):
            with self.subTest(expression=expression):
                refs = version_references(expression)
                self.assertTrue(refs)
                self.assertFalse(all(checked_reference(ref, "validate") for ref in refs))
        for expression in ("needs.validate.outputs.version", "needs.validate.outputs.tag",
                           "inputs.publish_npm", "github.event_name"):
            with self.subTest(expression=expression):
                self.assertTrue(all(checked_reference(ref, "validate") for ref in version_references(expression)))

    def test_a_step_output_is_the_checks_only_through_its_own_inputs(self) -> None:
        # An action fed by checked outputs passes its outputs on; a script, or
        # an action fed by anything else (or by nothing: metadata-action then
        # reads the ref), makes its own version.
        meta = {"id": "meta", "uses": "docker/metadata-action@0", "with": {"tags": "type=semver,value=v${{ needs.validate.outputs.version }}"}}
        uses = {"env": {"TAGS": "${{ steps.meta.outputs.tags }}"}, "run": 'echo "$TAGS"'}
        self.assertEqual(job_problems({"steps": [meta, uses]}, "validate"), [])
        for producer in (
            {"id": "meta", "run": 'echo "version=$(node -p "require(\'./package.json\').version")" >> "$GITHUB_OUTPUT"'},
            {"id": "meta", "run": 'echo "tags=$(git describe --tags)" >> "$GITHUB_OUTPUT"'},
            {**meta, "with": {"tags": "type=ref,event=tag"}},
            {**meta, "with": {"tags": "type=semver,value=${{ github.ref_name }}"}},
            {"id": "meta", "uses": "x/y@0", "with": {"v": "${{ steps.meta.outputs.tags }}"}},
        ):
            with self.subTest(producer=producer):
                self.assertNotEqual(job_problems({"steps": [producer, uses]}, "validate"), [])
        self.assertNotEqual(job_problems({"steps": [uses]}, "validate"), [], "an output of no step")

    def test_a_variable_is_the_checks_only_through_the_step_environment(self) -> None:
        checked = {"env": {"VERSION": "${{ needs.validate.outputs.version }}"}}
        self.assertEqual(variable_problems({"steps": [{**checked, "run": 'echo "$VERSION"'}]}, "validate"), [])
        for step in (
            {**checked, "run": 'echo "${VERSION:-$GITHUB_REF_NAME}"'},
            {**checked, "run": 'VERSION=$(git describe)\necho "$VERSION"'},
            {"env": {"VERSION": "${{ inputs.version }}"}, "run": 'echo "$VERSION"'},
            {"env": {"TAG": "v${{ needs.validate.outputs.version }}"}, "run": 'echo "$TAG"'},
            {"run": 'PKG_VERSION=$(node -p 1)\nnpm view "x@$PKG_VERSION"'},
        ):
            with self.subTest(run=step["run"]):
                self.assertNotEqual(variable_problems({"steps": [step]}, "validate"), [])


class ASidePublisherDispatchedAloneFollowsItsTrain(unittest.TestCase):
    """docker-publish and release-mcpb ask their train's run on the commit (scripts/check-release-version.py)."""

    def test_each_side_publisher_check_reads_the_train_run(self) -> None:
        for workflow in ("docker-publish.yml", "release-mcpb.yml"):
            check, step_id = CHECK_JOBS[workflow]
            job = load(workflow)["jobs"][check]
            (step,) = [s for s in job["steps"] if s.get("id") == step_id]
            with self.subTest(workflow=workflow):
                self.assertIn("--train-run", check_command(step["run"]))
                self.assertEqual(step["env"].get("GH_TOKEN"), "${{ github.token }}")
                self.assertEqual(job["permissions"], {"contents": "read", "actions": "read"})

    def test_the_trains_do_not_ask_their_own_run(self) -> None:
        for workflow in ("release.yml", "release-memory.yml"):
            for _, step in check_steps(workflow):
                with self.subTest(workflow=workflow):
                    self.assertNotIn("--train-run", check_command(step["run"]))


class APreReleasePublishesWhatCratesDo(unittest.TestCase):
    """A memory pre-release is marked as one, and ships no daemon or wizard archives."""

    def test_the_memory_release_is_created_as_a_pre_release(self) -> None:
        steps = load("release-memory.yml")["jobs"]["publish-release-notes"]["steps"]
        (create,) = [s for s in steps if "gh release create" in str(s.get("run", ""))]
        (line,) = [line for line in create["run"].splitlines() if "gh release create" in line]
        self.assertIn('--prerelease="$IS_PRERELEASE"', line)
        self.assertEqual(create["env"]["IS_PRERELEASE"], "${{ needs.validate.outputs.is_prerelease }}")

    def test_the_archives_are_for_a_final_release_only(self) -> None:
        jobs = load("release-memory.yml")["jobs"]
        for name in ("build-daemon-archive", "publish-daemon-archive", "build-wizard", "build-wizard-source", "publish-wizard"):
            with self.subTest(job=name):
                self.assertIn("needs.validate.outputs.is_prerelease == 'false'", " ".join(str(jobs[name].get("if")).split()))


# npm publishes what package.json says: the step proves it is the checked version.
PACKAGE_PROOF = re.compile(
    r"""^if \[ "\$\(node -p "require\('\./package\.json'\)\.version"\)" != "\$VERSION" \]; then\n[^\n]*; exit 1\nfi$""", re.M
)


class TheNpmPackagesPublishTheCheckedVersion(unittest.TestCase):
    """The SDK and the Tauri plugin publish their own package.json, so each
    step proves, before `npm publish`, that it says the version the check
    wrote; REL-07 keeps them in sync, this proves it at the push."""

    def test_each_step_proves_package_json_before_publishing(self) -> None:
        steps = load("release.yml")["jobs"]["publish-npm"]["steps"]
        for name in ("Build & Publish TypeScript SDK", "Build & Publish Tauri Plugin"):
            (step,) = [s for s in steps if s.get("name") == name]
            with self.subTest(step=name):
                self.assertEqual(step["env"].get("VERSION"), "${{ needs.validate.outputs.version }}")
                self.assertEqual(proof_problem(step["run"]), None)

    def test_a_missing_late_or_lenient_proof_is_found(self) -> None:
        proof = 'if [ "$(node -p "require(\'./package.json\').version")" != "$VERSION" ]; then\n  echo x; exit 1\nfi\n'
        publish = "npm publish --access public\n"
        self.assertIsNone(proof_problem(proof + publish))
        for run in (publish, publish + proof, proof.replace("; exit 1", "") + publish, "# " + proof + publish):
            with self.subTest(run=run):
                self.assertIsNotNone(proof_problem(run))


def proof_problem(run: str) -> "str | None":
    """Why `run` may publish a package.json that does not say $VERSION."""
    code = "\n".join(line.strip() for line in run.splitlines() if not line.strip().startswith("#"))
    proofs = list(PACKAGE_PROOF.finditer(code))
    publish = re.search(r"\bnpm publish\b", code)
    if len(proofs) != 1 or publish is None or proofs[0].end() > publish.start():
        return "no single proof that stops the step before `npm publish`"
    return None


class DockerTagsComeFromTheTrainVersion(unittest.TestCase):
    """docker-publish tags the image with the version `validate` checked, as its
    own `check` job re-checked it and wrote it out.

    It read `github.ref`: inside the call that is the caller's tag, but a
    dispatch of the train from a branch published images tagged after the
    branch, or none at all.
    """

    @classmethod
    def setUpClass(cls) -> None:
        cls.document = load("docker-publish.yml")
        cls.code = "\n".join(
            line
            for line in (WORKFLOW_DIR / "docker-publish.yml").read_text(encoding="utf-8").splitlines()
            if not line.strip().startswith("#")
        )

    def metadata_steps(self) -> "list[dict]":
        return [
            step
            for job in self.document["jobs"].values()
            for step in job.get("steps") or []
            if str(step.get("uses", "")).startswith("docker/metadata-action@")
        ]

    def test_it_never_reads_the_ref(self) -> None:
        self.assertNotRegex(self.code, r"github\.ref|GITHUB_REF|ref_name")

    def test_the_version_is_a_required_input_of_both_triggers(self) -> None:
        on = triggers(self.document)
        for trigger in ("workflow_call", "workflow_dispatch"):
            with self.subTest(trigger=trigger):
                version = on[trigger]["inputs"]["version"]
                self.assertIs(version["required"], True)
                self.assertEqual(version["type"], "string")

    def test_every_tag_is_derived_from_the_checked_version(self) -> None:
        steps = self.metadata_steps()
        self.assertEqual(len(steps), 2)
        for step in steps:
            with self.subTest(step=step.get("name")):
                self.assertEqual(step["with"]["flavor"].strip(), "latest=false")
                for line in step["with"]["tags"].strip().splitlines():
                    if line.startswith("type=semver,"):
                        self.assertTrue(line.endswith(",value=v${{ needs.check.outputs.version }}"), line)
                    else:
                        self.assertEqual(
                            line, "type=raw,value=latest,enable=${{ needs.check.outputs.latest == 'true' }}"
                        )

    def test_the_manifest_is_inspected_under_the_checked_version(self) -> None:
        steps = self.document["jobs"]["merge-manifest"]["steps"]
        (inspect,) = [step for step in steps if "imagetools inspect" in str(step.get("run", ""))]
        self.assertEqual(inspect.get("env"), {"VERSION": "${{ needs.check.outputs.version }}"})
        self.assertIn(":${VERSION}", inspect["run"])

    def test_the_train_passes_the_validated_version(self) -> None:
        job = load("release.yml")["jobs"]["publish-docker"]
        self.assertEqual(job.get("with"), {"version": "${{ needs.validate.outputs.version }}"})


class CalledWorkflowsShareTheCallersRun(unittest.TestCase):
    """Inside a `workflow_call`, the run, its artifacts and its event are the caller's."""

    def called(self) -> "dict[str, dict]":
        documents = {path.name: load(path.name) for path in sorted(WORKFLOW_DIR.glob("*.yml"))}
        return {name: doc for name, doc in documents.items() if "workflow_call" in triggers(doc)}

    def test_the_called_workflows_are_found(self) -> None:
        self.assertLessEqual(
            {"release-mcpb.yml", "docker-publish.yml", "memory-upgrade-guard.yml"}, set(self.called())
        )

    def test_every_artifact_download_names_what_it_takes(self) -> None:
        # Without a name or pattern a download takes every artifact of the run:
        # release-mcpb's bundles directory received the caller's npm bindings,
        # daemon archives and wizard builds along with the .mcpb files.
        for name, document in self.called().items():
            for job_name, job in document["jobs"].items():
                for step in job.get("steps") or []:
                    if not str(step.get("uses", "")).startswith("actions/download-artifact@"):
                        continue
                    with self.subTest(workflow=name, job=job_name, step=step.get("name")):
                        given = step.get("with") or {}
                        self.assertTrue(given.get("name") or given.get("pattern"))

    def test_the_mcpb_release_takes_only_mcpb_bundles(self) -> None:
        steps = load("release-mcpb.yml")["jobs"]["release-and-publish"]["steps"]
        (download,) = [s for s in steps if str(s.get("uses", "")).startswith("actions/download-artifact@")]
        self.assertEqual(download["with"].get("pattern"), "mcpb-*")
        self.assertIs(download["with"].get("merge-multiple"), True)

    def test_no_workflow_tests_for_an_event_it_cannot_see(self) -> None:
        # `github.event_name` is never `workflow_call`: a called workflow sees
        # its caller's event, so a branch on that name is dead code.
        pattern = re.compile(r"event_name\s*[!=]=\s*'workflow_call'|'workflow_call'\s*[!=]=\s*github\.event_name")
        for path in sorted(WORKFLOW_DIR.glob("*.yml")):
            with self.subTest(workflow=path.name):
                self.assertNotRegex(path.read_text(encoding="utf-8"), pattern)


if __name__ == "__main__":
    unittest.main()
