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
* the check's command line is read as the shell reads it, so a flag in a
  comment is no flag (`test_release_version_sources` pins that a publisher's
  YAML names no version but the check's);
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
    REPO_WRITERS,
    WORKFLOW_DIR,
    ancestors,
    credentials,
    expressions,
    jobs_of,
    load,
    publish_markers,
    publishes,
    tolerance,
    triggers,
    walk,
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
        # BuildKit's provenance and SBOM attestations travel in the image index
        # pushed to GHCR: `packages: write` is all they need. `id-token` and
        # `attestations` serve OIDC signing and GitHub artifact attestations,
        # which docker-publish.yml does not do.
        frozenset({"packages: write"}),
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
    """The declared job and every job it calls, at any depth."""
    return declared_jobs_of(name, jobs_of(load(workflow))[name])


def declared_jobs_of(name: str, job: dict) -> "list[tuple[str, dict]]":
    return list(walk(name, job))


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
    wrote.

    A shape pin, behind REL-07: it pins that the proof is there, once, stops
    the step, and comes before the publish -- not what the shell makes of it.
    A proof inside a function never called, under `if false`, a version
    rewritten between the proof and the publish, or a publish of another
    directory keep its shape. What holds the version is REL-07
    (`scripts/check-version-sync.py`), which `validate` runs before the check
    declares one: every policed package.json says the workspace version."""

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
    own `check` job re-checked it and wrote it out. Its tag rules are judged by
    the one producer predicate (test_release_version_sources).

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

    def test_it_never_reads_the_ref(self) -> None:
        self.assertNotRegex(self.code, r"github\.ref|GITHUB_REF|ref_name")

    def test_the_version_is_a_required_input_of_both_triggers(self) -> None:
        on = triggers(self.document)
        for trigger in ("workflow_call", "workflow_dispatch"):
            with self.subTest(trigger=trigger):
                version = on[trigger]["inputs"]["version"]
                self.assertIs(version["required"], True)
                self.assertEqual(version["type"], "string")

    def test_the_manifest_is_inspected_under_the_checked_version(self) -> None:
        steps = self.document["jobs"]["merge-manifest"]["steps"]
        (inspect,) = [step for step in steps if "imagetools inspect" in str(step.get("run", ""))]
        self.assertEqual(inspect.get("env"), {"VERSION": "${{ needs.check.outputs.version }}"})
        self.assertIn(":${VERSION}", inspect["run"])

    def test_the_train_passes_the_validated_version(self) -> None:
        job = load("release.yml")["jobs"]["publish-docker"]
        self.assertEqual(job.get("with"), {"version": "${{ needs.validate.outputs.version }}"})


# The inputs a download in a called workflow may set (case-folded, as the
# runner reads them); any other -- `run-id`, `github-token`, `repository`,
# `artifact-ids` -- can take an artifact this run did not make.
DOWNLOAD_INPUTS = frozenset({"name", "pattern", "path", "merge-multiple"})
# The artifact family each called workflow may download by pattern, and why.
DECLARED_DOWNLOAD_PREFIXES = {
    ("release-mcpb.yml", "mcpb-"): "its per-platform .mcpb bundles, uploaded by its own build job",
    ("docker-publish.yml", "digests-"): "its per-platform image digests, uploaded by its own build-push job",
}


def download_problem(step: dict, workflow: str) -> "str | None":
    """Why a download inside a called workflow may take an artifact it did
    not make: an input beyond DOWNLOAD_INPUTS, or the caller's, for want of
    one literal `name` or of the prefix declared for this workflow. A
    catch-all pattern (`*`, `**`, empty) is no name."""
    given = {str(key).lower(): value for key, value in (step.get("with") or {}).items()}
    if given.keys() - DOWNLOAD_INPUTS:
        return f"{sorted(given.keys() - DOWNLOAD_INPUTS)} may read another run's or repository's artifacts"
    name, pattern = given.get("name"), given.get("pattern")
    if pattern is None and name is not None:
        return name_problem(str(name))
    if name is None and pattern in declared_patterns(workflow):
        return None
    return f"neither one name nor its declared prefix: name={name!r}, pattern={pattern!r}"


def name_problem(name: str) -> "str | None":
    return None if name.strip() and "${{" not in name else f"{name!r} is not one literal name"


def declared_patterns(workflow: str) -> "set[str]":
    return {f"{prefix}*" for owner, prefix in DECLARED_DOWNLOAD_PREFIXES if owner == workflow}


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
        patterns = set()
        for name, document in self.called().items():
            for job_name, job in document["jobs"].items():
                for step in job.get("steps") or []:
                    if not str(step.get("uses", "")).startswith("actions/download-artifact@"):
                        continue
                    patterns.add((name, (step.get("with") or {}).get("pattern")))
                    with self.subTest(workflow=name, job=job_name, step=step.get("name")):
                        self.assertIsNone(download_problem(step, name))
        declared = {(owner, f"{prefix}*") for owner, prefix in DECLARED_DOWNLOAD_PREFIXES}
        self.assertLessEqual(declared, patterns, "a stale declaration")

    def test_a_catch_all_pattern_names_nothing(self) -> None:
        for given in ({"pattern": "*"}, {"pattern": "**"}, {"pattern": ""}, {"name": ""}, {},
                      {"pattern": "m*"}, {"pattern": "bindings-*"}, {"pattern": "mcpb-*", "name": "x"},
                      {"pattern": "digests-*"}, {"name": "${{ inputs.a }}"}, {"name": "${{ '' }}"},
                      {"name": "lcov-report", "run-id": "1"}, {"pattern": "mcpb-*", "github-token": "t"},
                      {"pattern": "mcpb-*", "artifact-ids": "123"}, {"name": "x", "Run-Id": "1", "GitHub-Token": "t"},
                      {"name": "x", "repository": "o/r"}):
            with self.subTest(given=given):
                self.assertIsNotNone(download_problem({"with": given}, "release-mcpb.yml"))
        for given in ({"name": "lcov-report"}, {"pattern": "mcpb-*"}, {"pattern": "mcpb-*", "path": "b", "merge-multiple": True}):
            with self.subTest(given=given):
                self.assertIsNone(download_problem({"with": given}, "release-mcpb.yml"))
        self.assertIsNone(download_problem({"with": {"pattern": "digests-*"}}, "docker-publish.yml"))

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
