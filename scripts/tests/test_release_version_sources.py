"""The version references a publisher's YAML may hold: the check's output.

The companion of `test_release_versions`. Positive rules, not a blacklist:
every reference a publisher makes is a literal dotted path its context allows
-- a job's `result` or a step's `outcome`/`conclusion`, a named output, a
declared boolean input, a variable or matrix key the YAML defines (its value
read by the same rule), a `runner`/`strategy` scalar, and of `github` only
the scalars that name no commit, ref or version: `event_name`, `actor`,
`token`, `repository`, `repository_owner`, `run_id`, `run_attempt`,
`server_url`, `workspace`, `job`, `action`. A whole context, an object handed
to a function, a `*` filter, an index or `vars` is opaque, and refused. Every
other job of a release workflow reads `github`, `inputs` and `vars` by the
same rule. `secrets.*` is judged by the credential rule
(test_release_publish_gates), not by this one. An output reaches a publisher
only from the check, from an allowed producer whose own rule passes
(`docker/metadata-action`, every tag rule taking the checked version), or
where it is declared with the action producing it and its reason (the docker
build's digest). A shell variable naming a version is the check's only
through the step's `env:`. Any X.Y.Z written in a publisher's YAML text is
refused, outside `uses:` -- tool pins, shell comments and heredoc bodies
included: a tool is pinned by `uses:` SHA or installed in a build job. A call
that reaches a publisher reaches a workflow judged against its own check.

The limit: the rules read the YAML text. A version written contiguously is
read; one assembled by an expression (`${{ 9 }}`, `format()`) or by shell
expansion (command substitution, parameter and arithmetic expansion,
quoting), or passed through `GITHUB_ENV`/`GITHUB_OUTPUT`, is not. The
authority is the check binding HEAD to the tag commit; these rules keep the
publishers on what it wrote.
"""

from __future__ import annotations

import re
import unittest
from unittest import mock

from scripts.tests import test_release_publish_gates as gates
from scripts.tests.test_release_publish_gates import LOCAL_CALL, expressions, jobs_of, load, publishes, triggers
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
# producer's, each allowed only in the job named, from the one step of that id
# running the action named (`uses:`, pinned), and why.
DECLARED_OUTPUTS = {
    ("docker-publish.yml", "build-push", "steps.build.outputs.digest"): (
        "docker/build-push-action@c3c9e263c25d99ce0380d002d59b67737d91b0dc",
        "the content digest of the image just pushed, exported for merge-manifest; it names a blob, not a version",
    ),
}
# What a release job may read, per context, as a literal dotted path. Any
# other reference -- a whole context, an object handed to a function, a `*`
# filter, an index, a member read after a call -- is opaque, and refused.
# `github`: scalars that name no commit, ref or version.
GITHUB_READABLE = frozenset({
    "event_name", "actor", "token", "repository", "repository_owner", "run_id", "run_attempt",
    "server_url", "workspace", "job", "action",
})
RUNNER_READABLE = frozenset({"os", "arch", "temp", "tool_cache", "name", "debug", "environment"})
STRATEGY_READABLE = frozenset({"job-index", "job-total", "fail-fast", "max-parallel"})
# `needs.<job>.<status>` / `steps.<id>.<status>`, or `<...>.outputs.<name>`,
# which `output_problems` then judges.
STATUS = {"needs": ("result",), "steps": ("outcome", "conclusion")}
# Where a version can enter a workflow other than through the check.
ENTRY_CONTEXTS = ("github", "inputs", "vars")
# A version written out: `1.2.3`, `v9.9.9`, `2.0.0-rc.1`.
SEMVER_LITERAL = re.compile(r"(?<![\w.])v?\d+\.\d+\.\d+(?:-[\w.]+)?")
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
    """Each reference the job makes that its context does not allow, each
    output it reads that is neither the check's, an allowed producer's, nor
    declared, each version variable not set from the check, and each version
    written out."""
    return (
        unreadable(job, where[0]) + output_problems(job, check, where)
        + variable_problems(job, check) + literal_problems(job)
    )


def entry_problems(job: dict, workflow: str) -> "list[str]":
    """What any job of a release workflow reads where a version can enter
    other than through the check: `github`, `inputs` and `vars`."""
    return unreadable(job, workflow, ENTRY_CONTEXTS)


def unreadable(job: dict, workflow: str, contexts: "tuple[str, ...] | None" = None) -> "list[str]":
    scope = scope_of(job, workflow)
    return [
        m.group(0).strip()
        for text in expressions(job) for m in CONTEXT.finditer(text)
        if (contexts is None or m.group("context").lower() in contexts)
        and not readable(m.group("context").lower(), literal_path(m), scope)
    ]


def literal_path(match: re.Match) -> "list[str] | None":
    """The members of a reference, or None when one is computed (`[...]`)."""
    members = re.sub(r"\s+", "", match.group("members")).lower()
    return members.split(".")[1:] if re.fullmatch(r"(?:\.[\w-]+)*", members) else None


def readable(context: str, path: "list[str] | None", scope: dict) -> bool:
    if path is None:
        return False
    if context in STATUS:
        return len(path) == 3 and path[1] == "outputs" or len(path) == 2 and path[1] in STATUS[context]
    return len(path) == 1 and path[0] in scope.get(context, ())


def scope_of(job: dict, workflow: str) -> dict:
    """The one-member reads each context allows in this job: a declared
    boolean input, a variable or a matrix key the YAML defines (its value is
    read by the same rule)."""
    steps_env = [step.get("env") or {} for step in job.get("steps") or ()]
    env = [job.get("workflow-env") or {}, job.get("env") or {}, *steps_env]
    return {
        "github": GITHUB_READABLE, "runner": RUNNER_READABLE, "strategy": STRATEGY_READABLE,
        "inputs": boolean_inputs(workflow),
        "env": {str(name).lower() for names in env for name in names},
        "matrix": matrix_keys(job),
    }


def boolean_inputs(workflow: str) -> "set[str]":
    on = triggers(load(workflow)) if workflow else {}
    declared = [input_specs(trigger) for trigger in on.values()]
    return {name.lower() for specs in declared for name, spec in specs.items() if spec.get("type") == "boolean"}


def input_specs(trigger: object) -> "dict[str, dict]":
    inputs = trigger.get("inputs") if isinstance(trigger, dict) else None
    return {name: spec or {} for name, spec in (inputs or {}).items()}


def matrix_keys(job: dict) -> "set[str]":
    matrix = (job.get("strategy") or {}).get("matrix")
    if not isinstance(matrix, dict):
        return set()
    included = [key for entry in matrix.get("include") or () for key in entry]
    return {str(key).lower() for key in [*matrix, *included] if key not in ("include", "exclude")}


def output_problems(job: dict, check: str, where: "tuple[str, str]") -> "list[str]":
    """Each `steps`/`needs` output the job reads -- by its shape, not its
    name -- that is not the check's, an allowed producer's, or declared for
    this job."""
    steps = job.get("steps") or ()
    return [
        ref for ref in output_references(job)
        if not checked_reference(ref, check, steps) and not declared_output(ref, steps, where)
    ]


def output_references(job: dict) -> "list[str]":
    """Each `needs.<job>.outputs.<name>` and `steps.<id>.outputs.<name>`."""
    return [
        m.group(0).strip()
        for text in expressions(job) for m in CONTEXT.finditer(text)
        if m.group("context").lower() in STATUS and (literal_path(m) or [])[1:2] == ["outputs"]
    ]


def declared_output(ref: str, steps: "list[dict] | tuple", where: "tuple[str, str]") -> bool:
    """Declared for this job, and produced by its one step of that id running
    the declared action."""
    flat = re.sub(r"\s+", "", ref).lower()
    declared = DECLARED_OUTPUTS.get((*where, flat))
    producers = [step for step in steps if str(step.get("id", "")).lower() == flat.split(".")[1]]
    return declared is not None and len(producers) == 1 and producers[0].get("uses") == declared[0]


def literal_problems(job: dict) -> "list[str]":
    """Each version written out in the job's YAML text, outside `uses:` (an
    action's own version), shell comments and heredoc bodies included."""
    return [f"{key}: {m.group(0)}" for key, text in job_texts(job) for m in SEMVER_LITERAL.finditer(text)]


def job_texts(node: object, key: str = "") -> "list[tuple[str, str]]":
    if not isinstance(node, (dict, list)):
        return [(key, str(node))]
    return [found for name, value in children(node, key) for found in job_texts(value, name)]


def children(node: "dict | list", key: str) -> "list[tuple[str, object]]":
    """A mapping's entries but `uses:` (an action's own version), or a list's
    items under the list's key."""
    if isinstance(node, list):
        return [(key, value) for value in node]
    return [(str(name), value) for name, value in node.items() if name != "uses"]


def call_problems(document: dict) -> "list[str]":
    """Each local call of the workflow that reaches a publishing job in a
    workflow with no check of its own: the version rule reads a workflow
    against its own check, so a publisher there is read by none."""
    found = []
    for name, job in jobs_of(document).items():
        called = LOCAL_CALL.match(str(job.get("uses", "")))
        if called is None or called.group("name") in CHECK_JOBS:
            continue
        if any(publishes(inner) for _, inner in list(gates.walk(name, job))[1:]):
            found.append(f"{name} -> {called.group('name')}")
    return found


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

    def test_a_reference_reads_only_a_literal_path_of_its_context(self) -> None:
        # Positive: a status or a named output, a declared flag, a defined
        # variable. An object handed to a function, a `*` filter or a member
        # read after a call is opaque, like a whole context.
        where = ("release.yml", "github-release")
        for expression in (
            "fromJSON(toJSON(needs.package-skills)).outputs.name", "join(needs.package-skills.*.name, '')",
            "fromJSON(toJSON(steps.pick)).outputs.name", "fromJSON(toJSON(github.event.inputs)).version",
            "github.event.release.name", "github", "vars.NEXT", "inputs.version", "env.UNSET",
            "needs.validate.outputs", "needs.validate.outputs.version[0]", "runner.anything", "jobs.x.result",
        ):
            job = {"steps": [{"run": "true", "with": {"x": f"${{{{ {expression} }}}}"}}]}
            with self.subTest(expression=expression):
                self.assertNotEqual(job_problems(job, "validate", where), [])
        fine = {
            "if": "needs.build.result == 'success' && github.event_name == 'push' || inputs.publish_npm",
            "env": {"IMAGE": "x"},
            "strategy": {"matrix": {"os": ["a"], "include": [{"target": "t"}]}},
            "steps": [{"id": "s", "run": "true"}, {"if": "steps.s.outcome == 'success'", "run": "true", "with": {
                "a": "${{ env.IMAGE }} ${{ matrix.os }} ${{ matrix.target }} ${{ runner.os }} ${{ github.token }}",
                "b": "${{ strategy.job-index }} ${{ needs.validate.outputs.version }}",
                "c": "${{ github.repository }} ${{ github.repository_owner }} ${{ github.run_id }}"
                     " ${{ github.run_attempt }} ${{ github.server_url }} ${{ github.workspace }}"
                     " ${{ github.job }} ${{ github.action }}"}}],
        }
        self.assertEqual(job_problems(fine, "validate", where), [])

    def test_the_docs_list_the_readable_github_scalars(self) -> None:
        for name in GITHUB_READABLE:
            with self.subTest(name=name):
                self.assertIn(f"`{name}`", __doc__)

    def test_no_job_reads_an_entry_point_but_a_flag(self) -> None:
        # Every job of a release workflow, publisher or not: the version comes
        # in through the check alone.
        for workflow, (check, _) in CHECK_JOBS.items():
            for name, job in jobs_of(load(workflow)).items():
                if name != check:
                    with self.subTest(workflow=workflow, job=name):
                        self.assertEqual(entry_problems(job, workflow), [])
        build = {"env": {"V": "${{ github.ref_name }}"}, "steps": [{"run": "make"}]}
        self.assertNotEqual(entry_problems(build, "release.yml"), [])
        self.assertNotEqual(entry_problems({"if": "inputs.version != ''"}, "release.yml"), [])

    def test_a_publisher_names_no_literal_version(self) -> None:
        where = ("release.yml", "github-release")
        for job in (
            {"steps": [{"uses": "softprops/action-gh-release@0", "with": {"tag_name": "v9.9.9"}}]},
            {"env": {"VERSION": "1.2.3"}, "steps": [{"run": "true"}]},
            {"steps": [{"run": 'gh release upload v1.2.3-rc.1 "$F"'}]},
            {"uses": "./.github/workflows/x.yml", "with": {"version": "2.0.0"}},
            # A heredoc body is data, whatever its first character.
            {"steps": [{"run": "cat <<EOF > t\n#9.9.9\nEOF\nnpm dist-tag add \"p@$(cat t)\" latest"}]},
            {"steps": [{"run": "# v1.16.0 failed once\ntrue"}]},
            {"steps": [{"run": "pip install maturin==1.7.4"}]},
        ):
            with self.subTest(job=job):
                self.assertNotEqual(job_problems(job, "validate", where), [])
        pinned = {"steps": [{"uses": "x/y@v1.2.3", "run": "true"}]}
        self.assertEqual(job_problems(pinned, "validate", where), [])

    def test_a_call_reaching_a_publisher_is_a_checked_workflow(self) -> None:
        documents = {
            "zz-pub.yml": {"jobs": {"pub": {"permissions": {"contents": "write"}, "steps": [{"run": "gh release upload x"}]}}},
            "quiet.yml": {"jobs": {"q": {"permissions": {"contents": "read"}, "steps": [{"run": "true"}]}}},
        }
        train = {"jobs": {
            "extra": {"uses": "./.github/workflows/zz-pub.yml"},
            "guard": {"uses": "./.github/workflows/quiet.yml"},
        }}
        with mock.patch.object(gates, "load", side_effect=lambda name: documents[name]):
            self.assertEqual(call_problems(train), ["extra -> zz-pub.yml"])
        for workflow in CHECK_JOBS:
            with self.subTest(workflow=workflow):
                self.assertEqual(call_problems(load(workflow)), [])

    def test_a_declared_output_comes_from_its_declared_action(self) -> None:
        (declared,) = DECLARED_OUTPUTS.values()
        export = {"run": 'digest="${{ steps.build.outputs.digest }}"'}
        where = ("docker-publish.yml", "build-push")
        real = {"id": "build", "uses": declared[0]}
        self.assertEqual(job_problems({"steps": [real, export]}, "check", where), [])
        for step in ({"id": "build", "run": 'echo "digest=$(git describe)" >> "$GITHUB_OUTPUT"'},
                     {"id": "build", "uses": "docker/build-push-action@0"}):
            with self.subTest(step=step):
                self.assertNotEqual(job_problems({"steps": [step, export]}, "check", where), [])
        self.assertNotEqual(job_problems({"steps": [real, dict(real), export]}, "check", where), [])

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
        (declared,) = DECLARED_OUTPUTS.values()
        build = {"id": "build", "uses": declared[0]}
        export = {"run": 'digest="${{ steps.build.outputs.digest }}"'}
        job = {"steps": [build, export]}
        self.assertEqual(job_problems(job, "check", ("docker-publish.yml", "build-push")), [])
        self.assertNotEqual(job_problems(job, "check", ("docker-publish.yml", "merge-manifest")), [])
        self.assertNotEqual(job_problems(job, "validate", ("release.yml", "github-release")), [])
        self.assertNotEqual(job_problems({"steps": [{"run": "${{ steps['build'].outputs.digest }}"}]}, "check"), [])

    def test_every_declared_step_output_is_used(self) -> None:
        for (workflow, job, reference), (_, reason) in DECLARED_OUTPUTS.items():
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
