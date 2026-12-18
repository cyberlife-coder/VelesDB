"""Where every version a publisher names comes from: the check, and nothing else.

The companion of `test_release_versions`. A positive rule, not a blacklist:
an expression or a shell variable of a publisher that names a version, a tag
or a ref is `needs.<check>.outputs.*`; `inputs`, `github.event.inputs`,
`github.ref*`, `GITHUB_REF*`, `env`/`vars` indirection and a variable set in
the script all fail, whatever their spelling. A shell variable is the
check's only through the step's `env:`. A step output reaches a publisher
only from an allowed producer fed nothing but checked outputs
(`docker/metadata-action`), or where it is declared with its reason (the
docker build's digest); any other, whatever its name, is refused.
"""

from __future__ import annotations

import re
import unittest

from scripts.tests.test_release_publish_gates import expressions, jobs_of, load, publishes
from scripts.tests.test_release_versions import CHECK_JOBS, CHECKED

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
# The only actions whose outputs may reach a publisher (an exact `uses:`
# prefix), and why. Fed nothing but checked outputs, they pass those on; any
# other step output a publisher reads -- a script's, github-script's, a local
# composite action's -- is refused, whatever its name: `result` names no
# version and can carry one.
PRODUCERS = {
    "docker/metadata-action@": "builds the image tags from the `value=` it is given, which is the checked version",
}
# Step outputs that carry no version, each allowed only in the job named, and why.
DECLARED_STEP_OUTPUTS = {
    ("docker-publish.yml", "build-push", "build", "digest"): (
        "the content digest of the image just pushed, exported for merge-manifest; it names a blob, not a version"
    ),
}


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
    """Whether a step's outputs are the check's: an allowed producer whose
    version-bearing inputs are all checked, recursively -- and that has one
    (metadata-action given none reads the ref)."""
    if not str(step.get("uses", "")).startswith(tuple(PRODUCERS)):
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
        problems[name] = job_problems(job, check, (workflow, name))
    return problems


def job_problems(job: dict, check: str, where: "tuple[str, str]" = ("", "")) -> "list[str]":
    """Each version, tag or ref the job names that is not the check's, and
    each step output it reads that no allowed producer or declaration covers."""
    refs = [ref for text in expressions(job) for ref in version_references(text) if not ref.lower().startswith("steps")]
    steps = job.get("steps") or ()
    unchecked = [r for r in refs if not checked_reference(r, check, steps)]
    return unchecked + step_output_problems(job, check, where) + variable_problems(job, check)


def step_output_problems(job: dict, check: str, where: "tuple[str, str]") -> "list[str]":
    steps = job.get("steps") or ()
    found = []
    for ref in step_references(job):
        output = re.fullmatch(r"steps\.([\w-]+)\.outputs\.([\w-]+)", re.sub(r"\s+", "", ref).lower())
        if output is not None and (*where, *output.groups()) in DECLARED_STEP_OUTPUTS:
            continue
        if not checked_reference(ref, check, steps):
            found.append(ref)
    return found


def step_references(job: dict) -> "list[str]":
    """Each `steps` reference that reads an output, or whose member is computed."""
    matches = [m for text in expressions(job) for m in CONTEXT.finditer(text) if m.group("context").lower() == "steps"]
    return [
        m.group(0).strip() for m in matches
        if re.search(r"\.outputs(?:\.|\[|$)|\[", re.sub(r"\s+", "", m.group("members")).lower())
    ]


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

    def test_only_an_allowed_producer_passes_a_step_output_on(self) -> None:
        # Whatever the output is called: `result`, `out`, `value` name no
        # version, yet carry one. A script, github-script or a local
        # composite action fed by the checked version can still return the ref.
        fed = {"env": {"CHECKED": "${{ needs.validate.outputs.version }}"}, "with": {"v": "${{ needs.validate.outputs.version }}"}}
        consumer = {"uses": "softprops/action-gh-release@0", "with": {"tag_name": "${{ steps.pick.outputs.result }}"}}
        for producer in (
            {"id": "pick", "uses": "actions/github-script@0", **fed},
            {"id": "pick", "uses": "./.github/actions/ver", **fed},
            {"id": "pick", "run": 'echo "result=$(git describe --tags)" >> "$GITHUB_OUTPUT"'},
            {"id": "pick", "uses": "docker/metadata-action-fork@0", **fed},
        ):
            with self.subTest(producer=producer):
                self.assertNotEqual(job_problems({"steps": [producer, consumer]}, "validate"), [])
        allowed = {"id": "pick", "uses": "docker/metadata-action@0", "with": {"tags": "value=v${{ needs.validate.outputs.version }}"}}
        self.assertEqual(job_problems({"steps": [allowed, consumer]}, "validate"), [])

    def test_a_declared_step_output_passes_only_where_declared(self) -> None:
        build = {"id": "build", "uses": "docker/build-push-action@0"}
        export = {"run": 'digest="${{ steps.build.outputs.digest }}"'}
        job = {"steps": [build, export]}
        self.assertEqual(job_problems(job, "check", ("docker-publish.yml", "build-push")), [])
        self.assertNotEqual(job_problems(job, "check", ("docker-publish.yml", "merge-manifest")), [])
        self.assertNotEqual(job_problems(job, "validate", ("release.yml", "github-release")), [])
        self.assertNotEqual(job_problems({"steps": [{"run": "${{ steps['build'].outputs.digest }}"}]}, "check"), [])

    def test_every_declared_step_output_is_used(self) -> None:
        for (workflow, job, step_id, output), reason in DECLARED_STEP_OUTPUTS.items():
            with self.subTest(workflow=workflow, job=job):
                text = str(load(workflow)["jobs"][job])
                self.assertIn(f"steps.{step_id}.outputs.{output}", text)
                self.assertGreater(len(reason.split()), 5)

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


if __name__ == "__main__":
    unittest.main()
