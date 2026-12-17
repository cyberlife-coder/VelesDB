#!/usr/bin/env python3
"""Skip a scheduled run that would re-test a commit its workflow already passed.

A scheduled workflow whose verdict is a function of the code learns nothing by
running again on a commit it already passed: `perf-gate-e2e.yml` and
`tsan-concurrency.yml` ran night after night on an unchanged `develop`, green
every time. This script is the one owner of the rule that stops
that; `.github/workflows/schedule-gate.yml` runs it as the first job of every
scheduled workflow, and every other job of the workflow obeys its `skip`
output.

The rule, for a `schedule` event only: skip when the commit under test is the
head commit of this workflow's most recent completed scheduled run on the same
branch, and that run succeeded. So:

* a failed, cancelled or timed-out last run never causes a skip: a red is
  re-tested every night until a green replaces it;
* a re-run (`GITHUB_RUN_ATTEMPT` > 1) always runs: it keeps the `schedule`
  event, and skipping it would turn a red run green without testing anything;
* every other event (`workflow_dispatch`, `push`, `pull_request`) always
  runs;
* anything the script cannot read (API error, malformed answer, missing
  variable) runs: it fails open toward running, never toward hiding.

Inside a called workflow the event is the caller's (GitHub: "the github
context is always associated with the caller workflow"), so a gate placed in
a reusable workflow would decide on its caller's run. The gate belongs in the
top-level scheduled workflow only, as its first job.

A skipped run concludes `success`, so the next night finds it as the last
successful run on the same commit and skips again; its summary links the run
it skipped after, so the chain leads back to the run that tested the commit.

It decides whether to run and refuses nothing: it always exits 0
(`not_a_gate` in scripts/guards.json). Standard library only.
"""

from __future__ import annotations

import http.client
import json
import os
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Any, Callable, Mapping, Optional

API_VERSION = "2022-11-28"
TIMEOUT_SECONDS = 20
# More than one: the run deciding is excluded below, whatever the API lists.
PAGE_SIZE = 5
# Every way reading the previous run can fail, each of which means "run":
# OSError (unreachable, timeout, HTTP error status), http.client.HTTPException
# (IncompleteRead, BadStatusLine), ValueError (not JSON), and KeyError /
# TypeError (an answer of the wrong shape, or a missing variable). Explicit,
# not `Exception`: a bug in the decision itself must not pass for "run".
UNREADABLE = (OSError, http.client.HTTPException, ValueError, KeyError, TypeError)

GetJson = Callable[[str], Any]


@dataclass(frozen=True)
class Decision:
    skip: bool
    reason: str


@dataclass(frozen=True)
class PreviousRun:
    head_sha: str
    conclusion: Optional[str]
    url: str


def decide(env: Mapping[str, str], get_json: GetJson) -> Decision:
    """Whether this run re-tests a commit its last scheduled run passed."""
    event = env.get("GITHUB_EVENT_NAME", "")
    if event != "schedule":
        return Decision(False, f"`{event or 'unknown'}` event: only a scheduled run is ever skipped.")
    attempt = env.get("GITHUB_RUN_ATTEMPT", "1")
    if attempt != "1":
        return Decision(False, f"re-run (attempt {attempt}): a re-run is always asked for, so it runs.")
    try:
        sha, branch = env["GITHUB_SHA"], env["GITHUB_REF_NAME"]
        previous = read_previous_run(env, get_json)
    except UNREADABLE as error:
        return Decision(
            False,
            f"could not read this workflow's previous runs ({type(error).__name__}: {error}); "
            "running rather than risking a skipped red.",
        )
    return _judge(previous, sha, branch)


def read_previous_run(env: Mapping[str, str], get_json: GetJson) -> Optional[PreviousRun]:
    """The one API read: this workflow's newest other completed scheduled run.

    Everything that can fail while reading — the variables, both GETs, the
    shape of both answers — fails inside `decide`'s one catch boundary.
    """
    repo, run_id = env["GITHUB_REPOSITORY"], env["GITHUB_RUN_ID"]
    workflow_id = get_json(f"/repos/{repo}/actions/runs/{run_id}")["workflow_id"]
    query = urllib.parse.urlencode(
        {"event": "schedule", "status": "completed", "branch": env["GITHUB_REF_NAME"], "per_page": PAGE_SIZE}
    )
    listing = get_json(f"/repos/{repo}/actions/workflows/{workflow_id}/runs?{query}")
    run = _latest_other_run(listing["workflow_runs"], run_id)
    if run is None:
        return None
    return PreviousRun(str(run["head_sha"]), run["conclusion"], str(run["html_url"]))


def _judge(previous: Optional[PreviousRun], sha: str, branch: str) -> Decision:
    if previous is None:
        return Decision(False, f"no completed scheduled run of this workflow on `{branch}` yet.")
    url = previous.url
    if previous.conclusion != "success":
        return Decision(False, f"the last scheduled run concluded `{previous.conclusion}` ({url}): a red is re-tested.")
    if previous.head_sha != sha:
        return Decision(False, f"`{branch}` moved since the last successful scheduled run ({url}).")
    return Decision(True, f"commit `{sha}` already passed in this workflow's last scheduled run on `{branch}`: {url}")


def _latest_other_run(runs: "list[dict[str, Any]]", run_id: str) -> Optional["dict[str, Any]"]:
    """The newest listed run that is not the one deciding (the API lists newest first)."""
    return next((run for run in runs if str(run["id"]) != run_id), None)


def github_get_json(env: Mapping[str, str]) -> GetJson:
    """A GET against the GitHub REST API, authenticated when a token is set."""
    base = env.get("GITHUB_API_URL", "https://api.github.com")
    headers = {"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": API_VERSION}
    token = env.get("GITHUB_TOKEN", "")
    if token:
        headers["Authorization"] = f"Bearer {token}"

    def get_json(path: str) -> Any:
        request = urllib.request.Request(base + path, headers=headers)
        with urllib.request.urlopen(request, timeout=TIMEOUT_SECONDS) as response:
            return json.load(response)

    return get_json


def render_summary(decision: Decision) -> str:
    if not decision.skip:
        return f"### Schedule gate: running\n\n{decision.reason}\n"
    return (
        "### Schedule gate: every job of this run is skipped\n\n"
        f"{decision.reason}\n\n"
        "The commit has not changed since that run passed. To test it anyway, "
        "trigger the workflow with `workflow_dispatch` or re-run this run.\n"
    )


def _append(path: Optional[str], text: str) -> None:
    if path:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write(text)


def main() -> int:
    env = os.environ
    decision = decide(env, github_get_json(env))
    _append(env.get("GITHUB_OUTPUT"), f"skip={'true' if decision.skip else 'false'}\n")
    _append(env.get("GITHUB_STEP_SUMMARY"), render_summary(decision))
    print(("skip: " if decision.skip else "run: ") + decision.reason)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
