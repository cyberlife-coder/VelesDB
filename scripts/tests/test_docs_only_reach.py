"""A pull request that changes only pages still reaches the guards that judge pages.

`ci.yml`'s `code-changed` job classes a diff as docs-only when it touches
nothing but root `*.md`/`*.txt`, an `AGENTS.md`, or `docs/**` outside
`docs/reference/` and the pages it names. The heavy jobs and-combine its output into each of their
steps, and on such a diff those steps do not run.

Three guards of the `lint` job judge exactly those files:

  * `check-version-stamps.py`: a stamp line of a page moves with the version
    that owns it. The `--base` call runs both of its passes: the diff against
    the pull request's base, and the structural one over the whole tree;
  * `check-version-sync.py`: the first row of `SECURITY.md`'s supported
    versions, the `covers vX.Y.Z` of `ROADMAP.md`;
  * `check-changelog-zones.py`: the released sections of `CHANGELOG.md`.

Each carried the docs-only condition, so each ran on every pull request but
the ones that edit only what it reads: a hand-edited stamp in `README.md` or
in a guide went through, and failed later on an unrelated pull request.

What is held here: no `if:` stands between a pull request and those guards.
Not on the step that runs one, not on a checkout of its job (a guard with
no tree to read crashes, `test_ci_gate_reachability` holds that side), and
the job's own `if:` does not read the filter.

The Rust tests run in the heavy jobs, and some hold a page to the code: the
edit that breaks such a page must not be docs-only, or it is the one edit that
skips its test. `pages_read` lists the files of `docs/` the sources of
`crates/` name, and the filter, run as bash runs it, must answer `true` to
each. It reads the two ways the sources name one: a string literal that is
the whole path, and `docs_dir.join("<file>")`. A file renamed away is one the
diff must still name: `git diff` prints a rename as its new name alone unless
told not to, and every step of `ci.yml` that decides from the paths of a diff
whether a job runs is told. Not held here:
`velesql_doc_samples.rs` walks all of `docs/` for its `sql` fences, and a
filter that answered for every page would no longer be one.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts.tests import test_ci_gate_reachability as gates

REGISTRY = gates.REPO_ROOT / "scripts" / "guards.json"

#: The guards that read files a docs-only diff changes.
JUDGE_PAGES = (
    "scripts/check-version-stamps.py",
    "scripts/check-version-sync.py",
    "scripts/check-changelog-zones.py",
)
FILTER_JOB = "code-changed"
JOB_IF_RE = re.compile(r"^ {4}if:\s*(.+)$", re.MULTILINE)

#: How a Rust source names a file of `docs/` it reads. A message that quotes a path holds more than the path.
WHOLE_PATH_RE = re.compile(r'"/?(?:\.\./)*(docs/[\w./-]+\.\w+)"')
DOCS_DIR_RE = re.compile(r'\bdocs_dir\.join\("([\w./-]+)"\)')

#: A step that decides from the paths of a diff. One that lists the files to check (`--diff-filter=d`) wants the new names.
PATHS_OF_A_DIFF_RE = re.compile(r'git diff (?!.*--diff-filter=d)[^"\n]*--name-only[^"\n]*"\$BASE_SHA" "\$\{\{ github\.sha \}\}"')


def pages_read(source: str) -> "set[str]":
    """The files of `docs/` a Rust source names, relative to the repository."""
    return set(WHOLE_PATH_RE.findall(source)) | {f"docs/{name}" for name in DOCS_DIR_RE.findall(source)}


def pages_the_crates_read(root: Path) -> "dict[str, str]":
    """Each file of `docs/` a source of `crates/` names, with the last source that does."""
    sources = [path for path in sorted((root / "crates").rglob("*.rs")) if "target" not in path.parts]
    return {page: str(path.relative_to(root)) for path in sources for page in pages_read(path.read_text(encoding="utf-8"))}


def filter_answer(workflow_text: str, changed: str) -> str:
    """What the filter's own `case` makes of ``changed``: `true` when it starts the heavy jobs."""
    arms = workflow_text.split('case "$f" in', 1)[1].split("esac", 1)[0]
    script = f'f="$1"; relevant=false\ncase "$f" in{arms}esac\necho "$relevant"\n'
    done = subprocess.run(["bash", "-c", script, "filter", changed], capture_output=True, text=True, check=True)
    return done.stdout.strip()


def paths_of_a_rename(command: str) -> "set[str]":
    """What ``command``, a `git diff` of a workflow, prints for a commit that only renames `docs/OLD.md` to `docs/NEW.md`."""
    with tempfile.TemporaryDirectory() as tmp:
        def git(*argv: str) -> str:
            identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]
            return subprocess.run(["git", *identity, *argv], cwd=tmp, capture_output=True, text=True, check=True).stdout

        git("init", "-q")
        old = Path(tmp, "docs", "OLD.md")
        old.parent.mkdir()
        old.write_text("a page\n" * 20, encoding="utf-8")
        git("add", ".")
        git("commit", "-qm", "base")
        base = git("rev-parse", "HEAD").strip()
        git("mv", "docs/OLD.md", "docs/NEW.md")
        git("commit", "-qm", "rename")
        script = command.replace("${{ github.sha }}", "HEAD")
        done = subprocess.run(["bash", "-c", script], cwd=tmp, env={**os.environ, "BASE_SHA": base},
                              capture_output=True, text=True, check=True)
        return set(done.stdout.split())


def on_the_way(steps: "list[str]", script: str) -> "list[str]":
    """The steps a run must go through to judge with ``script``: its checkouts, and the steps that run it."""
    return [step for step in steps if script in step or gates.CHECKOUT_STEP_RE.search(step)]


def conditions_before(workflow_text: str, job: str, script: str) -> "list[str]":
    """Every `if:` a run of ``job`` must satisfy to reach ``script``.

    The conditions of the steps that run it and of the job's checkouts, and
    the job's own when it reads the docs-only filter. Raises when no step of
    the job runs the script: nothing reaches a guard that is not there.
    """
    block = gates.strip_comments(gates.job_block(workflow_text, job))
    steps = gates.step_blocks(block)
    if script not in "".join(steps):
        raise AssertionError(f"no step of `{job}` runs {script}")
    found = [condition for condition in JOB_IF_RE.findall(block) if FILTER_JOB in condition]
    found += map(gates.step_condition, on_the_way(steps, script))
    return list(filter(None, found))


def workflow(job_if: str = "", checkout_if: str = "", step_if: str = "") -> str:
    """A workflow of one job: a checkout, a guard step, and a step beside it."""
    lines = ["jobs:", "  lint:", "    runs-on: ubuntu-latest"]
    lines += [f"    if: {job_if}"] if job_if else []
    lines += ["    steps:", "      - uses: actions/checkout@0000000000000000000000000000000000000000 # v0"]
    lines += [f"        if: {checkout_if}"] if checkout_if else []
    lines += ["      - name: Guard"]
    lines += [f"        if: {step_if}"] if step_if else []
    lines += ["        run: python3 scripts/check-version-stamps.py --base \"$BASE_SHA\""]
    lines += ["      - name: Heavy", "        if: needs.code-changed.outputs.relevant == 'true'", "        run: cargo clippy"]
    return "\n".join(lines) + "\n"


class ConditionTests(unittest.TestCase):
    SCRIPT = "scripts/check-version-stamps.py"
    FILTER = "needs.code-changed.outputs.relevant == 'true'"

    def test_a_job_with_no_condition_on_the_way_is_reached(self) -> None:
        self.assertEqual(conditions_before(workflow(), "lint", self.SCRIPT), [])

    def test_the_condition_of_a_step_beside_it_is_not_on_the_way(self) -> None:
        self.assertNotIn(self.FILTER, conditions_before(workflow(), "lint", self.SCRIPT))

    def test_a_condition_on_the_guard_step_is_reported(self) -> None:
        self.assertEqual(conditions_before(workflow(step_if=self.FILTER), "lint", self.SCRIPT), [self.FILTER])

    def test_a_condition_on_the_checkout_is_reported(self) -> None:
        self.assertEqual(conditions_before(workflow(checkout_if=self.FILTER), "lint", self.SCRIPT), [self.FILTER])

    def test_a_job_condition_that_reads_the_filter_is_reported(self) -> None:
        self.assertEqual(conditions_before(workflow(job_if=self.FILTER), "lint", self.SCRIPT), [self.FILTER])

    def test_a_job_condition_that_does_not_read_the_filter_is_left(self) -> None:
        retarget = "github.event.action != 'edited' || github.event.changes.base != null"
        self.assertEqual(conditions_before(workflow(job_if=retarget), "lint", self.SCRIPT), [])

    def test_a_job_that_does_not_run_the_guard_is_refused(self) -> None:
        with self.assertRaises(AssertionError):
            conditions_before(workflow(), "lint", "scripts/check-version-sync.py")


class PagesReadTests(unittest.TestCase):
    def test_each_way_a_source_names_a_page_is_read(self) -> None:
        for source, page in (
            ('include_str!("../../../docs/STORAGE_FORMAT.md")', "docs/STORAGE_FORMAT.md"),
            ('root().join("../../docs/guides/A.md")', "docs/guides/A.md"),
            ('repo_file("docs/guides/A.md")', "docs/guides/A.md"),
            ('concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/reference/a.json")', "docs/reference/a.json"),
            ('docs_dir.join("openapi.yaml")', "docs/openapi.yaml"),
        ):
            with self.subTest(source=source):
                self.assertEqual(pages_read(source), {page})

    def test_a_message_a_comment_and_a_collection_name_no_page(self) -> None:
        for source in ('"docs/A.md is stale"', "//! see `docs/A.md`", 'dir.path().join("docs")', 'join("README.md")'):
            with self.subTest(source=source):
                self.assertEqual(pages_read(source), set())

    def test_the_answer_is_the_first_arm_that_matches(self) -> None:
        text = 'case "$f" in\n docs/A.md) relevant=true ;;\n docs/*) ;;\n *) relevant=true ;;\nesac\n'
        for changed, answer in (("docs/A.md", "true"), ("docs/B.md", "false"), ("src/lib.rs", "true")):
            with self.subTest(changed=changed):
                self.assertEqual(filter_answer(text, changed), answer)


class DocsOnlyReachTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        registry = json.loads(REGISTRY.read_text(encoding="utf-8"))
        cls.entries = {entry["script"]: entry for entry in registry["guards"]}

    def test_a_docs_only_pull_request_reaches_the_guards_that_judge_pages(self) -> None:
        for script in JUDGE_PAGES:
            entry = self.entries[script]
            text = (gates.REPO_ROOT / entry["workflow"]).read_text(encoding="utf-8")
            with self.subTest(script=script):
                self.assertEqual(
                    conditions_before(text, entry["job"], script),
                    [],
                    f"{script} judges pages, and a condition keeps it from a pull request that changes only pages",
                )

    def test_a_page_a_test_reads_starts_the_heavy_jobs(self) -> None:
        text = gates.CI_WORKFLOW.read_text(encoding="utf-8")
        self.assertEqual(filter_answer(text, "docs/README.md"), "false", "the filter still knows a docs-only page")
        pages = pages_the_crates_read(gates.REPO_ROOT)
        # The page of each way of naming one: an empty or halved list would hold nothing.
        for known in ("docs/STORAGE_FORMAT.md", "docs/guides/MIGRATE_SOURCES.md", "docs/openapi.json"):
            self.assertIn(known, pages)
        for page, source in sorted(pages.items()):
            with self.subTest(page=page):
                self.assertTrue((gates.REPO_ROOT / page).is_file(), f"{source} names a page that is not there")
                self.assertEqual(filter_answer(text, page), "true", f"docs-only to ci.yml, and {source} reads it")

    def test_a_file_renamed_away_is_among_the_paths_every_filter_reads(self) -> None:
        commands = PATHS_OF_A_DIFF_RE.findall(gates.CI_WORKFLOW.read_text(encoding="utf-8"))
        self.assertEqual(len(commands), 3, "the docs-only, node and perf filters")
        for command in commands:
            with self.subTest(command=command):
                self.assertEqual(paths_of_a_rename(command), {"docs/OLD.md", "docs/NEW.md"})

    def test_the_stamp_guard_is_given_the_base_of_the_diff(self) -> None:
        # One call, both passes: without `--base` only the structural one runs.
        entry = self.entries["scripts/check-version-stamps.py"]
        text = gates.strip_comments((gates.REPO_ROOT / entry["workflow"]).read_text(encoding="utf-8"))
        calls = [line for line in gates.job_block(text, entry["job"]).splitlines() if "check-version-stamps.py" in line]
        self.assertEqual(len(calls), 1, calls)
        self.assertIn('--base "$BASE_SHA"', calls[0])


if __name__ == "__main__":
    unittest.main()
