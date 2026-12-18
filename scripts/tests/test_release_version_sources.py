"""The version references a publisher's YAML may hold: the check's output.

The companion of `test_release_versions`. A positive rule, not a blacklist:
an expression or a shell variable of a publisher that names a version, a tag
or a ref is `needs.<check>.outputs.*`; `inputs`, `github.event.inputs`,
`github.ref*`, `GITHUB_REF*`, `env`/`vars` indirection and a variable set in
the script fail. A shell variable is the check's only through the step's
`env:`. A `steps` or `needs` output reaches a publisher only from the check,
from an allowed producer whose own rule passes (`docker/metadata-action`,
every tag rule taking the checked version), or where it is declared with its
reason (the docker build's digest).

The limit: shell command substitution and `GITHUB_ENV`/`GITHUB_OUTPUT`
indirection inside a script are not statically closed. The authority is the
check binding HEAD to the tag commit; this rule keeps the publishers on what
it wrote.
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
# Outputs a publisher reads that are neither the check's nor an allowed
# producer's, each allowed only in the job named, and why.
DECLARED_OUTPUTS = {
    ("docker-publish.yml", "build-push", "steps.build.outputs.digest"): (
        "the content digest of the image just pushed, exported for merge-manifest; it names a blob, not a version"
    ),
}
# A metadata-action tag rule that takes the checked version as its value.
SEMVER_RULE = re.compile(r"type=semver,pattern=(?:\{\{(?:version|major|minor|patch)\}\}\.?)+,value=v?\$\{\{\s*(?P<ref>[^{}]+?)\s*\}\}")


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
    return producer_problem(step, check, steps, seen) is None


def producer_problem(step: dict, check: str, steps: "list[dict] | tuple" = (), seen: frozenset = frozenset()) -> "str | None":
    """Why the step's outputs are not the check's: it is no allowed producer,
    an input names an unchecked version, or the producer's own rule refuses.
    The one predicate for every producer, wherever it is used."""
    rule = producer_rule(str(step.get("uses", "")))
    if rule is None:
        return f"{step.get('uses') or 'a script'} is no allowed producer"
    if not all(checked_reference(ref, check, steps, seen) for ref in input_references(step)):
        return "an input names an unchecked version"
    return rule(step, check)


def producer_rule(uses: str):
    """The own rule of the allowed producer `uses` names, or None."""
    return next((rule for prefix, (rule, _) in PRODUCERS.items() if uses.startswith(prefix)), None)


def input_references(step: dict) -> "list[str]":
    """Each version reference in the step's `with:` and `env:`."""
    given = {"with": step.get("with"), "env": step.get("env")}
    return [ref for text in expressions(given) for ref in version_references(text)]


def metadata_problem(step: dict, check: str) -> "str | None":
    """metadata-action makes tags from its rules alone: each must take the
    checked version (`type=semver,...,value=<checked>`) or be the one `latest`
    line the check enables, with `latest=false` as the flavor. A rule with no
    expression (`type=ref`, `type=sha`, a value-less semver, `{{branch}}`)
    reads the ref."""
    given = step.get("with") or {}
    if str(given.get("flavor", "")).strip() != "latest=false":
        return "its flavor is not `latest=false`"
    rules = tag_rules(given)
    if not rules:
        return "no tag rule given"
    unchecked = [rule for rule in rules if not tag_rule_checked(rule, check)]
    return f"tag rules not from the check: {unchecked}" if unchecked else None


def tag_rules(given: dict) -> "list[str]":
    return [line.strip() for line in str(given.get("tags", "")).splitlines() if line.strip()]


def tag_rule_checked(rule: str, check: str) -> bool:
    semver = SEMVER_RULE.fullmatch(rule)
    if semver is not None:
        return re.sub(r"\s+", "", semver.group("ref")).lower() == f"needs.{check}.outputs.version"
    return rule == f"type=raw,value=latest,enable=${{{{ needs.{check}.outputs.latest == 'true' }}}}"


# The only actions whose outputs may reach a publisher (an exact `uses:`
# prefix), each with its own rule and why. Any other step output a publisher
# reads -- a script's, github-script's, a local composite action's -- is
# refused: `result` names no version and can carry one.
PRODUCERS = {
    "docker/metadata-action@": (
        metadata_problem, "builds the image tags from its rules, each taking the checked version",
    ),
}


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
    each output it reads that is neither the check's, an allowed producer's,
    nor declared."""
    refs = [
        ref for text in expressions(job) for ref in version_references(text)
        if not ref.lower().startswith(OUTPUT_CONTEXTS)
    ]
    steps = job.get("steps") or ()
    unchecked = [r for r in refs if not checked_reference(r, check, steps)]
    return unchecked + output_problems(job, check, where) + variable_problems(job, check)


OUTPUT_CONTEXTS = ("steps", "needs")


def output_problems(job: dict, check: str, where: "tuple[str, str]") -> "list[str]":
    """Each `steps`/`needs` output the job reads -- by its shape, not its
    name -- that is not the check's, an allowed producer's, or
    declared for this job."""
    steps = job.get("steps") or ()
    return [
        ref for ref in output_references(job)
        if (*where, re.sub(r"\s+", "", ref).lower()) not in DECLARED_OUTPUTS and not checked_reference(ref, check, steps)
    ]


def output_references(job: dict) -> "list[str]":
    """Each `steps`/`needs` reference that reads an output, or that cannot say
    what it reads: a whole context, a computed member."""
    matches = [
        m for text in expressions(job) for m in CONTEXT.finditer(text)
        if m.group("context").lower() in OUTPUT_CONTEXTS
    ]
    return [
        m.group(0).strip() for m in matches
        if not m.group("members").strip() or re.search(r"\.outputs(?:\.|\[|$)|\[", re.sub(r"\s+", "", m.group("members")).lower())
    ]


# A metadata-action input that makes every tag from the checked version.
CHECKED_TAGS = {
    "flavor": "latest=false\n",
    "tags": "type=semver,pattern={{version}},value=v${{ needs.validate.outputs.version }}\n",
}


class APublisherReadsTheChecksVersion(unittest.TestCase):
    """The rule of the module docstring, on fixtures and on every live
    publisher; it reads the YAML, not what a script computes."""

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
        meta = {"id": "meta", "uses": "docker/metadata-action@0", "with": CHECKED_TAGS}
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
        allowed = {"id": "pick", "uses": "docker/metadata-action@0", "with": CHECKED_TAGS}
        self.assertEqual(job_problems({"steps": [allowed, consumer]}, "validate"), [])

    def test_a_publisher_reads_no_output_of_another_job(self) -> None:
        # Structural, not by name: `name` names no version and can carry one.
        for ref in ("needs.package-skills.outputs.name", "needs.build.outputs.x", "toJSON(needs)",
                    "needs['validate'].outputs.version", "needs.validate.outputs.other"):
            job = {"steps": [{"uses": "softprops/action-gh-release@0", "with": {"tag_name": f"${{{{ {ref} }}}}"}}]}
            with self.subTest(ref=ref):
                self.assertNotEqual(job_problems(job, "validate", ("release.yml", "github-release")), [])
        fine = {"if": "needs.build.result == 'success'", "with": {"tag_name": "v${{ needs.validate.outputs.version }}"}}
        self.assertEqual(job_problems(fine, "validate", ("release.yml", "github-release")), [])

    def test_metadata_action_is_a_producer_only_with_checked_tag_rules(self) -> None:
        semver = "type=semver,pattern={{version}},value=v${{ needs.validate.outputs.version }}"
        latest = "type=raw,value=latest,enable=${{ needs.validate.outputs.latest == 'true' }}"
        ok = {"uses": "docker/metadata-action@0", "with": {"flavor": "latest=false\n", "tags": f"{semver}\n{latest}\n"}}
        self.assertIsNone(producer_problem(ok, "validate"))
        for tags, flavor in (
            (f"{semver}\ntype=ref,event=tag,priority=1000", "latest=false"),
            ("type=sha", "latest=false"),
            ("type=semver,pattern={{version}}", "latest=false"),
            ("type=raw,value={{branch}}", "latest=false"),
            ("type=semver,pattern={{branch}},value=v${{ needs.validate.outputs.version }}", "latest=false"),
            ("type=semver,pattern={{version}},value=v${{ github.ref_name }}", "latest=false"),
            ("type=raw,value=latest,enable=true", "latest=false"),
            ("", "latest=false"),
            (semver, ""),
            (semver, "latest=auto"),
        ):
            with self.subTest(tags=tags, flavor=flavor):
                self.assertIsNotNone(producer_problem({**ok, "with": {"flavor": flavor, "tags": tags}}, "validate"))
        self.assertIsNotNone(producer_problem({"uses": "actions/github-script@0"}, "validate"))

    def test_every_live_producer_passes_the_one_predicate(self) -> None:
        # docker-publish tags the image from the version its check wrote;
        # `latest` follows the check's decision (test_release_versions pins
        # the consumers).
        found = 0
        for workflow, (check, _) in CHECK_JOBS.items():
            for name, job in load(workflow)["jobs"].items():
                for step in job.get("steps") or []:
                    if str(step.get("uses", "")).startswith(tuple(PRODUCERS)):
                        found += 1
                        with self.subTest(workflow=workflow, job=name):
                            self.assertIsNone(producer_problem(step, check))
        self.assertEqual(found, 2)

    def test_a_declared_step_output_passes_only_where_declared(self) -> None:
        build = {"id": "build", "uses": "docker/build-push-action@0"}
        export = {"run": 'digest="${{ steps.build.outputs.digest }}"'}
        job = {"steps": [build, export]}
        self.assertEqual(job_problems(job, "check", ("docker-publish.yml", "build-push")), [])
        self.assertNotEqual(job_problems(job, "check", ("docker-publish.yml", "merge-manifest")), [])
        self.assertNotEqual(job_problems(job, "validate", ("release.yml", "github-release")), [])
        self.assertNotEqual(job_problems({"steps": [{"run": "${{ steps['build'].outputs.digest }}"}]}, "check"), [])

    def test_every_declared_step_output_is_used(self) -> None:
        for (workflow, job, reference), reason in DECLARED_OUTPUTS.items():
            with self.subTest(workflow=workflow, job=job):
                text = str(load(workflow)["jobs"][job])
                self.assertIn(reference, text)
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
