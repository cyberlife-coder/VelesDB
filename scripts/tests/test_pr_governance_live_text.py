"""The attribution guard reads the pull request as it is now, not as it was.

An event payload is frozen when the event happens, and a re-run replays it:
a guard that read the title and body there could never pass again once it had
refused them, however the author fixed them, and a whole CI run was lost.
`pr-governance.yml` reads both from the API instead.

The workflow's own scripts run here, as Actions runs them, with a `gh` on
PATH that answers for the API; the `env` of each step is filled from what a
run knows, and nothing else is.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

REPO = Path(__file__).resolve().parents[2]
WORKFLOWS = REPO / ".github" / "workflows"
GOVERNANCE = WORKFLOWS / "pr-governance.yml"
CLEAN = {"title": "fix: a real change", "body": "What it does.\n"}
#: Spelled in pieces: this file defines no rule, so it may not hold one.
FOOTER = "\n---\n_Generated " + "by [Claude Code](https://claude" + ".ai/code)_\n"
DIRTY_TITLE = "Generated " + "with Claude Code"
#: What a run knows; the payload's own title and body are the stale ones.
CONTEXT = {
    "github.token": "a-token",
    "github.event.pull_request.number": "7",
    "github.event.pull_request.title": DIRTY_TITLE,
    "github.event.pull_request.body": CLEAN["body"] + FOOTER,
}
GH = """#!/bin/sh
[ "$*" = "api repos/owner/name/pulls/7" ] && [ "$GH_TOKEN" = a-token ] || { echo "not that call: $*" >&2; exit 64; }
cat "$ANSWER"
exit "$STATUS"
"""


def _workflow(path: Path) -> dict:
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def _steps() -> "list[dict]":
    """The steps that read the title and body, then judge them."""
    steps = _workflow(GOVERNANCE)["jobs"]["governance"]["steps"]
    return [step for step in steps if "pull request title" in step["name"].lower()]


def _filled(environment: "dict[str, str]") -> "dict[str, str]":
    return {name: re.sub(r"\$\{\{\s*(.*?)\s*\}\}", lambda found: CONTEXT[found.group(1)], value)
            for name, value in environment.items()}


class TheLiveTitleAndBodyAreJudged(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        gh = self.scratch / "gh"
        gh.write_text(GH, encoding="utf-8")
        gh.chmod(0o755)

    def judged(self, answer: object, status: int = 0) -> "tuple[int, str]":
        """The first failing step's exit code (0 when none fails) and output,
        with ANSWER and STATUS what `gh` prints and exits with."""
        (self.scratch / "answer.json").write_text(json.dumps(answer), encoding="utf-8")
        environment = {
            "PATH": f"{self.scratch}{os.pathsep}{os.environ['PATH']}", "HOME": str(self.scratch),
            "RUNNER_TEMP": str(self.scratch), "GITHUB_REPOSITORY": "owner/name",
            "ANSWER": str(self.scratch / "answer.json"), "STATUS": str(status),
        }
        output = ""
        for step in _steps():
            run = subprocess.run(["bash", "-e", "-c", step["run"]], cwd=REPO, capture_output=True, text=True,
                                 env={**environment, **_filled(step.get("env", {}))})
            output += run.stdout + run.stderr
            if run.returncode:
                return run.returncode, output
        return 0, output

    def test_a_text_fixed_since_the_event_passes(self) -> None:
        code, output = self.judged(CLEAN)
        self.assertEqual(code, 0, output)

    def test_a_pull_request_with_no_body_passes(self) -> None:
        self.assertEqual(self.judged({**CLEAN, "body": None})[0], 0)

    def test_an_attribution_there_now_is_refused(self) -> None:
        for surface, live in (("title", {**CLEAN, "title": DIRTY_TITLE}),
                              ("body", {**CLEAN, "body": CLEAN["body"] + FOOTER})):
            with self.subTest(surface=surface):
                code, output = self.judged(live)
                self.assertEqual(code, 1, output)
                self.assertIn(f"Edit the pull request {surface}", output)

    def test_what_cannot_be_read_is_refused(self) -> None:
        for answer, status in ((CLEAN, 1), ({"message": "Not Found"}, 1), ({"message": "Not Found"}, 0),
                               ({"title": CLEAN["title"]}, 0), ({"body": CLEAN["body"]}, 0), ([], 0)):
            with self.subTest(answer=answer, status=status):
                code, output = self.judged(answer, status)
                self.assertNotEqual(code, 0, output)

    def test_a_text_is_never_run(self) -> None:
        ran = self.scratch / "ran"
        text = f"$(touch {ran}) `touch {ran}` \"; touch {ran}; '"
        self.assertEqual(self.judged({"title": text, "body": text})[0], 0)
        self.assertFalse(ran.exists())


class TheReadIsWiredSafely(unittest.TestCase):
    def test_no_step_interpolates_or_carries_the_payload_s_text(self) -> None:
        self.assertNotRegex(GOVERNANCE.read_text(encoding="utf-8"), r"\$\{\{[^}]*pull_request\.(title|body)")
        for step in _steps():
            self.assertNotIn("${{", step["run"])

    def test_the_token_is_not_given_to_the_code_of_the_branch(self) -> None:
        holders = [step for step in _steps() if "GH_TOKEN" in step.get("env", {})]
        self.assertEqual(len(holders), 1)
        self.assertNotIn("scripts/", holders[0]["run"])

    def test_every_caller_grants_the_read(self) -> None:
        self.assertEqual(_workflow(GOVERNANCE)["permissions"]["pull-requests"], "read")
        callers = [job for path in WORKFLOWS.glob("*.yml") for job in _workflow(path).get("jobs", {}).values()
                   if job.get("uses", "").endswith("/pr-governance.yml")]
        self.assertGreater(len(callers), 0)
        for job in callers:
            self.assertEqual(job["permissions"], {"contents": "read", "pull-requests": "read"})


if __name__ == "__main__":
    unittest.main()
