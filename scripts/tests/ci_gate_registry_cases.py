"""The guard registry (`scripts/guards.json`) against the workflows: its
shape, each guard wired into a required job, and no guard disarmed.

Collected by `test_ci_gate_reachability.py`, which imports the classes:
the file name keeps discovery from running them twice.
"""

from __future__ import annotations

import re
import unittest

from scripts.tests.ci_gate_workflow import CHAIN_EXEMPT, CI_WORKFLOW, DISARM_TOKENS, GUARD_SCRIPT_RE, REPO_ROOT, called_workflow, discovered_guard_scripts, inline_step_blocks, invocations_piped_away, job_block, load_guard_registry, required_ci_jobs, script_mentions_in_job, scripts_invoked_by_workflows, step_attributes, steps_running_scripts_without_checkout, trigger_block


class GuardRegistryShapeTests(unittest.TestCase):
    """``scripts/guards.json`` is well-formed and exhaustive.

    Everything below this class checks that each declared guard is wired. This
    class checks the prior question the repository had no answer to: *which
    guards are we even claiming to have?* The set used to live only in the YAML
    text and in GitHub's branch-protection settings, so removing an invocation
    was invisible (#1702) and a guard nobody required was decorative (#1698).
    """

    def setUp(self) -> None:
        self.registry = load_guard_registry()
        self.guards = self.registry["guards"]
        self.unwired = self.registry["unwired"]

    def test_every_guard_declares_the_fields_the_wiring_tests_read(self) -> None:
        required_fields = ("script", "purpose", "workflow", "job", "required", "mode")
        for entry in self.guards:
            with self.subTest(script=entry.get("script")):
                for field in required_fields:
                    self.assertIn(field, entry, f"missing `{field}`")
                self.assertIn(entry["mode"], ("strict", "warn"))
                self.assertIsInstance(entry["required"], bool)

    def test_a_warn_guard_states_what_would_make_it_strict(self) -> None:
        # A `warn` without a way out is not a guard, it is a log. This is the
        # rule check-doc-contract.sh needed and did not have: its own header
        # prescribed the flip to strict, and nothing carried the obligation.
        for entry in self.guards:
            if entry["mode"] != "warn":
                continue
            with self.subTest(script=entry["script"]):
                self.assertTrue(
                    (entry.get("exit_condition") or "").strip(),
                    "a `warn` guard must declare its exit_condition",
                )

    def test_an_inline_guard_names_the_steps_that_are_the_guard(self) -> None:
        # `inline_steps: []` would satisfy the wiring test vacuously — an entry
        # claiming a guard while pointing at nothing.
        for entry in self.guards:
            if "inline_steps" not in entry:
                continue
            with self.subTest(script=entry["script"]):
                self.assertIsInstance(entry["inline_steps"], list)
                self.assertTrue(
                    entry["inline_steps"],
                    "an inline guard must name at least one step, else it "
                    "declares a guard the wiring test cannot read",
                )

    def test_a_strict_required_guard_has_been_seen_refusing_or_says_why_not(self) -> None:
        # The question under this whole registry. `guards.json` answered
        # "which guards exist" (#1702), and the fold of #1698 made them block a
        # merge; neither answers "can this one refuse at all?".
        # `check-perf-claims.py` satisfies both today and is structurally
        # unable to reach its own `exit 1` (#1701). So a strict, required guard
        # either carries executable vectors — run by
        # scripts/tests/test_guard_refusal_vectors.py — or states in writing
        # why it has none yet, naming the issue that will give it one.
        for entry in self.guards:
            if entry["mode"] != "strict" or not entry["required"]:
                continue
            with self.subTest(script=entry["script"]):
                if entry.get("must_refuse"):
                    continue
                reason = (entry.get("refusal_untested") or "").strip()
                self.assertTrue(
                    reason,
                    "declares no `must_refuse` vector and no `refusal_untested` "
                    "reason: nothing has ever seen this guard refuse, and nothing "
                    "says why not",
                )
                self.assertRegex(
                    reason,
                    r"#\d+",
                    "an untested refusal must name the issue that will close it, "
                    "else the gap has no owner",
                )

    def test_every_script_a_workflow_runs_is_accounted_for(self) -> None:
        # The sweep in the other direction, and the one that closes the class.
        # `test_every_guard_shaped_script_on_disk_is_accounted_for` asks the
        # filesystem which files LOOK like guards, through a name pattern —
        # forever guessable. This one starts from what CI actually RUNS, which
        # cannot be guessed wrong.
        #
        # It found `scripts/compare_perf.py`: exits 1 on a performance
        # regression, runs in the required `perf-smoke` job, matched no
        # pattern, and was therefore a required guard the registry did not
        # know existed.
        declared = {entry["script"] for entry in self.guards}
        declared |= {entry["script"] for entry in self.unwired}
        declared |= {entry["script"] for entry in self.registry.get("not_a_gate", [])}
        invoked = scripts_invoked_by_workflows()
        unaccounted = sorted(set(invoked) - declared)
        self.assertEqual(
            unaccounted,
            [],
            "script(s) a workflow runs and the registry never mentions: "
            + ", ".join(f"{name} ({', '.join(invoked[name][:2])})" for name in unaccounted)
            + ". Add each under `guards`, `unwired` or `not_a_gate`.",
        )

    def test_a_not_a_gate_entry_says_why_it_cannot_refuse(self) -> None:
        # The escape hatch has to cost something, or every awkward script ends
        # up in it. A script declared here must have no failure path at all —
        # the claim is checkable, so it is checked.
        for entry in self.registry.get("not_a_gate", []):
            with self.subTest(script=entry["script"]):
                self.assertTrue(
                    (entry.get("reason") or "").strip(),
                    "a `not_a_gate` entry must say why it cannot refuse",
                )
                source = (REPO_ROOT / entry["script"]).read_text(
                    encoding="utf-8", errors="replace"
                )
                self.assertNotRegex(
                    source,
                    r"sys\.exit\(\s*[1-9]|raise SystemExit\(\s*[1-9]|^\s*exit 1\b",
                    f"{entry['script']} is declared as unable to refuse, but it "
                    "carries a non-zero exit path — it is a guard, and it belongs "
                    "under `guards`.",
                )

    def test_no_guard_is_declared_twice(self) -> None:
        # For a script guard the path IS the identity. An inline guard's
        # `script` is its workflow file, which every inline guard of that
        # workflow shares (ci.yml carries three), so its identity is
        # (workflow, job). Script paths keep the stricter rule: one entry
        # per script, whatever the job.
        keys = [
            (entry["script"], entry["job"])
            if "inline_steps" in entry
            else entry["script"]
            for entry in self.guards
        ]
        duplicates = sorted({str(key) for key in keys if keys.count(key) > 1})
        self.assertEqual(duplicates, [], f"duplicate registry entries: {duplicates}")

    def test_every_declared_script_exists_on_disk(self) -> None:
        for entry in self.guards + self.unwired:
            with self.subTest(script=entry["script"]):
                self.assertTrue(
                    (REPO_ROOT / entry["script"]).is_file(),
                    "registry names a script that is not there",
                )

    def test_every_guard_shaped_script_on_disk_is_accounted_for(self) -> None:
        # The anti-shrink half. A registry that only had to agree with itself
        # could be emptied one entry at a time; this makes the filesystem the
        # source of truth for the SET, and the registry answerable to it.
        declared = {entry["script"] for entry in self.guards}
        declared |= {entry["script"] for entry in self.unwired}
        unaccounted = sorted(discovered_guard_scripts() - declared)
        self.assertEqual(
            unaccounted,
            [],
            f"guard-shaped script(s) missing from scripts/guards.json: {unaccounted}. "
            "Add each one under `guards` with its workflow and job, or under "
            "`unwired` with a written reason.",
        )

    def test_an_unwired_guard_states_why(self) -> None:
        for entry in self.unwired:
            with self.subTest(script=entry["script"]):
                self.assertTrue(
                    (entry.get("reason") or "").strip(),
                    "an unwired guard must say why it is not wired",
                )

    def test_at_least_one_guard_is_required(self) -> None:
        self.assertTrue(
            [entry for entry in self.guards if entry["required"]],
            "no guard in the registry is required at merge — the registry gates nothing",
        )


class GuardWiringTests(unittest.TestCase):
    """Each declared guard is invoked where the registry says it is."""

    def setUp(self) -> None:
        self.guards = load_guard_registry()["guards"]
        self.required_jobs = required_ci_jobs()

    def _workflow_text(self, entry: dict) -> str:
        path = REPO_ROOT / entry["workflow"]
        self.assertTrue(path.is_file(), f"no such workflow: {entry['workflow']}")
        return path.read_text(encoding="utf-8")

    def test_every_guard_is_invoked_in_the_job_the_registry_names(self) -> None:
        for entry in self.guards:
            with self.subTest(script=entry["script"]):
                steps = entry.get("inline_steps")
                if steps:
                    present = inline_step_blocks(
                        self._workflow_text(entry), entry["job"], steps
                    )
                    self.assertEqual(
                        sorted(present),
                        sorted(steps),
                        f"{entry['workflow']} job `{entry['job']}` no longer has "
                        f"step(s) {sorted(set(steps) - set(present))} — the check "
                        "was removed or renamed, or the registry entry is stale.",
                    )
                    continue
                mentions = script_mentions_in_job(
                    self._workflow_text(entry), entry["job"], entry["script"]
                )
                self.assertTrue(
                    mentions,
                    f"{entry['workflow']} job `{entry['job']}` never runs "
                    f"{entry['script']} — the invocation was removed, or the "
                    "registry entry is stale.",
                )

    def test_a_required_guard_lives_in_a_job_that_blocks_the_merge(self) -> None:
        ci_text = CI_WORKFLOW.read_text(encoding="utf-8")
        for entry in self.guards:
            if not entry["required"]:
                continue
            caller = entry.get("required_via")
            with self.subTest(script=entry["script"]):
                if caller is None:
                    # Invoked directly by a ci.yml job.
                    self.assertEqual(
                        entry["workflow"],
                        ".github/workflows/ci.yml",
                        "a guard required without `required_via` must live in ci.yml",
                    )
                    self.assertIn(
                        entry["job"],
                        self.required_jobs,
                        f"`{entry['job']}` is not both in CI Success's needs and "
                        "read by its chain, so this guard cannot block a merge",
                    )
                    continue
                # Invoked in its own workflow, made required by a caller job.
                # Both links are checked: pointing `required_via` at some
                # unrelated required job would otherwise pass.
                self.assertIn(
                    caller,
                    self.required_jobs,
                    f"caller job `{caller}` is not required by CI Success",
                )
                self.assertEqual(
                    called_workflow(ci_text, caller),
                    entry["workflow"],
                    f"ci.yml job `{caller}` does not call {entry['workflow']}",
                )

    def test_every_declared_subguard_is_actually_selected(self) -> None:
        # One level below the invocation. `check-doc-freshness.py` is named
        # four times in its job, once per `--guard <name>`; the wiring test
        # above only asks whether the SCRIPT is mentioned, so deleting the
        # `--guard tracked` line left it mentioned three times and green.
        # A sub-guard that can vanish while the registry announces it is the
        # registry lying about its own coverage, one level down.
        for entry in self.guards:
            selectors = entry.get("subguards")
            if not selectors:
                continue
            lines = script_mentions_in_job(
                self._workflow_text(entry), entry["job"], entry["script"]
            )
            joined = "\n".join(lines)
            # An invocation carrying no `--guard` at all runs every sub-guard
            # (both scripts default to `all`), so it satisfies each selector.
            # Only a job that names selectors explicitly can silently lose one.
            runs_all = any("--guard" not in line for line in lines)
            for selector in selectors:
                with self.subTest(script=entry["script"], subguard=selector):
                    if runs_all:
                        continue
                    self.assertRegex(
                        joined,
                        rf"--guard\s+{re.escape(selector)}\b",
                        f"`--guard {selector}` is declared in the registry but "
                        f"never selected in {entry['workflow']} job "
                        f"`{entry['job']}` — the sub-guard does not run.",
                    )

    def test_a_strict_guard_is_not_disarmed_at_its_invocation(self) -> None:
        for entry in self.guards:
            if entry["mode"] != "strict":
                continue
            text = self._workflow_text(entry)
            steps = entry.get("inline_steps")
            invocations = (
                [
                    step_attributes(block)
                    for block in inline_step_blocks(text, entry["job"], steps).values()
                ]
                if steps
                else script_mentions_in_job(text, entry["job"], entry["script"])
            )
            for line in invocations:
                for token in DISARM_TOKENS:
                    with self.subTest(script=entry["script"], token=token):
                        self.assertNotIn(
                            token,
                            line,
                            f"strict guard disarmed at its invocation: {line!r}",
                        )

    def test_a_strict_guard_is_not_disarmed_by_a_pipe(self) -> None:
        # The disarm shape DISARM_TOKENS cannot see. `check_binary_size.py`
        # ran as `python … | tee binary-size-report.txt` under GitHub's default
        # `bash -e {0}`, so the step took tee's exit status and the Binary Size
        # Gate — required through `CI Success` — reported success while the
        # script printed `Binary size gate FAILED` (#2193, two binaries over
        # their ceilings). Every other disarm test above passed the whole time.
        for entry in self.guards:
            if entry["mode"] != "strict":
                continue
            piped = invocations_piped_away(
                self._workflow_text(entry), entry["job"], entry["script"]
            )
            with self.subTest(script=entry["script"]):
                self.assertEqual(
                    piped,
                    [],
                    f"strict guard piped into another command without "
                    f"`set -o pipefail`, so its exit status is discarded: "
                    f"{piped!r}",
                )

    def test_a_guard_step_cannot_run_without_its_checkout(self) -> None:
        # The other way to disarm a guard without touching its invocation:
        # let it run on an event where nothing checked the repository out.
        # pr-governance.yml did exactly that -- an unconditional
        # tracked-content scan next to a `pull_request`-only checkout -- and
        # every push run of ci.yml on main and develop was red for it, with
        # python exiting 2 on "can't open file" rather than refusing anything.
        for entry in self.guards:
            if entry.get("inline_steps"):
                continue
            offenders = steps_running_scripts_without_checkout(
                self._workflow_text(entry), entry["job"]
            )
            with self.subTest(script=entry["script"]):
                self.assertEqual(
                    offenders,
                    [],
                    "step runs a scripts/ path on events its checkout skips, so "
                    f"the file is absent and the guard crashes: {offenders!r}",
                )

    def _required_test_surface(self) -> str:
        """Everything a required job can run, including through a called workflow.

        A caller job's own block is three lines of `uses:`; the suites it runs
        live in the callee. Reading only ci.yml would report every folded gate's
        self-test as unreached.
        """
        ci_text = CI_WORKFLOW.read_text(encoding="utf-8")
        parts = []
        for job in sorted(self.required_jobs):
            parts.append(job_block(ci_text, job))
            callee = called_workflow(ci_text, job)
            if callee:
                parts.append((REPO_ROOT / callee).read_text(encoding="utf-8"))
        return "\n".join(parts)

    def test_the_self_test_declaration_is_true(self) -> None:
        # Both directions: a `true` that is not backed by a required job
        # overstates coverage, and a `false` that IS backed understates it and
        # goes stale the day the wiring improves.
        surface = self._required_test_surface()
        # `unittest discover -s scripts/tests` runs every module under that
        # directory, so it covers each one by name without naming any.
        discovers_all = bool(
            re.search(r"unittest\s+discover\s+-s\s+scripts/tests", surface)
        )
        for entry in self.guards:
            module = entry.get("self_test")
            if not module:
                continue
            actually_required = discovers_all or module in surface
            with self.subTest(script=entry["script"], module=module):
                self.assertEqual(
                    entry.get("self_test_required"),
                    actually_required,
                    f"`self_test_required` for {module} says "
                    f"{entry.get('self_test_required')}, the workflow says "
                    f"{actually_required}",
                )


class GuardRegistryDisarmTests(unittest.TestCase):
    """Every way to quietly widen the hole, replayed — each must be RED.

    Same discipline as DisarmTests above: the registry is worth exactly what it
    refuses. These mutate in-memory copies, so nothing on disk changes.
    """

    def setUp(self) -> None:
        self.registry = load_guard_registry()
        self.ci_text = CI_WORKFLOW.read_text(encoding="utf-8")

    def _required_entry(self) -> dict:
        for entry in self.registry["guards"]:
            if entry["required"] and entry["workflow"] == ".github/workflows/ci.yml":
                return entry
        raise AssertionError("no required ci.yml guard to mutate")

    def test_removing_an_invocation_from_ci_yml_is_detected(self) -> None:
        entry = self._required_entry()
        before = script_mentions_in_job(self.ci_text, entry["job"], entry["script"])
        self.assertTrue(before, "fixture precondition: the guard is invoked today")
        broken = self.ci_text.replace(entry["script"], "scripts/removed-guard.py")
        self.assertEqual(
            script_mentions_in_job(broken, entry["job"], entry["script"]),
            [],
            "dropping the invocation must leave nothing for the wiring test to find",
        )

    def test_deleting_a_registry_entry_is_detected_by_the_disk_sweep(self) -> None:
        entry = self._required_entry()
        declared = {
            e["script"] for e in self.registry["guards"] if e["script"] != entry["script"]
        }
        declared |= {e["script"] for e in self.registry["unwired"]}
        self.assertIn(
            entry["script"],
            discovered_guard_scripts() - declared,
            "a deleted entry must resurface as an unaccounted script on disk",
        )

    def test_an_unregistered_new_guard_script_is_detected(self) -> None:
        declared = {e["script"] for e in self.registry["guards"]}
        declared |= {e["script"] for e in self.registry["unwired"]}
        self.assertNotIn("scripts/check-newcomer.py", declared)
        self.assertRegex(
            "scripts/check-newcomer.py",
            GUARD_SCRIPT_RE,
            "a check-*.py file must be seen as guard-shaped, else the sweep is blind",
        )

    def test_warn_mode_on_a_strict_guard_is_detected(self) -> None:
        entry = self._required_entry()
        line = script_mentions_in_job(self.ci_text, entry["job"], entry["script"])[0]
        broken = self.ci_text.replace(line, line + " --mode warn")
        disarmed = [
            candidate
            for candidate in script_mentions_in_job(broken, entry["job"], entry["script"])
            if "--mode warn" in candidate
        ]
        self.assertTrue(disarmed, "the disarm must be visible on the invocation line")

    def _inline_entry(self) -> dict:
        for entry in self.registry["guards"]:
            if entry.get("inline_steps"):
                return entry
        # #1715 extracted the final inline guards into executable scripts. Keep
        # the parser/disarm contract alive against a real remaining workflow
        # step so reintroducing an inline entry cannot make this capability
        # silently rot merely because the registry currently needs none.
        return {
            "script": ".github/workflows/ci.yml",
            "workflow": ".github/workflows/ci.yml",
            "job": "wasm-check",
            "inline_steps": ["Run wasm-bindgen tests (Node)"],
        }

    def test_deleting_an_inline_step_from_its_workflow_is_detected(self) -> None:
        entry = self._inline_entry()
        text = (REPO_ROOT / entry["workflow"]).read_text(encoding="utf-8")
        steps = entry["inline_steps"]
        self.assertEqual(
            sorted(inline_step_blocks(text, entry["job"], steps)),
            sorted(steps),
            "fixture precondition: every declared step is there today",
        )
        victim = steps[-1]
        broken = text.replace(f"- name: {victim}\n", "- name: Something else\n")
        self.assertNotIn(
            victim,
            inline_step_blocks(broken, entry["job"], steps),
            "renaming a declared step away must leave the wiring test nothing to find",
        )

    def test_continue_on_error_on_an_inline_step_is_detected(self) -> None:
        # The inline equivalent of `--mode warn`: the step still runs, still
        # exits 1, and the job stays green.
        entry = self._inline_entry()
        text = (REPO_ROOT / entry["workflow"]).read_text(encoding="utf-8")
        victim = entry["inline_steps"][-1]
        today = [
            step_attributes(block)
            for block in inline_step_blocks(
                text, entry["job"], entry["inline_steps"]
            ).values()
        ]
        self.assertEqual(
            [token for attrs in today for token in DISARM_TOKENS if token in attrs],
            [],
            "fixture precondition: no declared step is disarmed today",
        )
        broken = text.replace(
            f"- name: {victim}\n", f"- name: {victim}\n        continue-on-error: true\n"
        )
        attributes = step_attributes(
            inline_step_blocks(broken, entry["job"], [victim])[victim]
        )
        self.assertTrue(
            any(token in attributes for token in DISARM_TOKENS),
            "a disarmed inline step must be visible among the step's own YAML keys",
        )

    def test_dropping_ready_for_review_from_ci_is_detected(self) -> None:
        text = CI_WORKFLOW.read_text(encoding="utf-8")
        broken = text.replace(
            "    types: [opened, synchronize, reopened, ready_for_review, edited]\n", "", 1
        )
        self.assertIn("ready_for_review", trigger_block(text, "pull_request"))
        self.assertNotIn("ready_for_review", trigger_block(broken, "pull_request"))

    def test_moving_a_required_guard_to_an_unrequired_job_is_detected(self) -> None:
        # The subtler disarm: the guard still runs, still strict, still in
        # ci.yml — just in a job whose result the chain does not read.
        exempt = sorted(CHAIN_EXEMPT)[0]
        self.assertNotIn(
            exempt,
            required_ci_jobs(),
            f"`{exempt}` is chain-exempt, so a guard parked there blocks nothing",
        )
