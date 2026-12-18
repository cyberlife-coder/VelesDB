#!/usr/bin/env python3
"""Refuse a release version unless the checked-out commit is that version's tag.

Every publisher that takes a version runs this before it pushes anything:
release.yml and release-memory.yml in `validate`, docker-publish.yml in
`check` and release-mcpb.yml in `version`, which every pushing job needs to
have SUCCEEDED. A version passes only when all of these hold:

* it is SemVer 2.0 `X.Y.Z` or `X.Y.Z-<pre-release>`: no leading `v`, no build
  metadata, no leading zero in a number (pre-release numbers included);
* the train's manifest says that exact version or its `X.Y.Z` -- the
  workspace's `[workspace.package]` for `vX.Y.Z` tags, the
  `velesdb-memory` crate's `[package]` for `velesdb-memory-vX.Y.Z`; the
  manifest is read through `doc_sources.py`, as every version tool reads
  it, so one it cannot read (missing, a directory, not UTF-8, not TOML,
  without its section or version) is refused by its path;
* the version's tag exists in `--tags-file` (the output of `git ls-remote
  --tags`, peeled entries included) and names, peeled through an annotated
  tag, the checked-out commit (`--head`, by default `git rev-parse HEAD`).

The last rule is what ties a version to a commit: comparing strings alone
let any tree whose manifest says X -- `develop` right after the X release --
be published again as X. A missing, empty or unreadable tags file, or a
missing tag, refuses (fail closed). Both real paths satisfy it: a tag push
checks out the tag, and tag-release.yml dispatches with `--ref <tag>`.

With `--final` (release-mcpb.yml: the MCP registry takes final versions
only) a pre-release is refused. With `--train-run` (docker-publish.yml and
release-mcpb.yml, the side publishers) a run of the side publisher that its
train did not call -- a manual dispatch -- passes only when a run of the
train (release.yml, release-memory.yml) for this version's tag on the
checked-out commit concluded success, read with `gh api
.../actions/workflows/<train>/runs?head_sha=` (`path` the train's,
`head_branch` the tag); a missing, failed or unreadable answer refuses. The
remedy is the train: re-run its failed jobs while GitHub allows it (30 days),
otherwise dispatch it from the tag with only the missing `publish_*` inputs on. Called by its train, the run's
GITHUB_WORKFLOW_REF is the train's (a called workflow's `github` context is
its caller's) and the train's own gate holds.

Then it decides whether the version moves `latest`: only a final version at
least as high as every final tag of its train does; a backport or a
pre-release never does. Only when the version passed does it write, to
$GITHUB_OUTPUT when that variable is set, `version`, `tag`, `is_prerelease`
and `latest`: it is the one producer of the version every push consumes, so
a refusal swallowed by its caller leaves the publishers nothing to push.

Exit 0 when the version passes, 1 when it is refused.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import doc_sources  # noqa: E402  (a sibling module, not a package)

NUMBER = r"(?:0|[1-9][0-9]*)"
# A pre-release identifier: a number without a leading zero, or alphanumerics
# with at least one non-digit (SemVer 2.0 section 9).
IDENTIFIER = rf"(?:{NUMBER}|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)"
VERSION = re.compile(rf"(?P<core>{NUMBER}\.{NUMBER}\.{NUMBER})(?:-{IDENTIFIER}(?:\.{IDENTIFIER})*)?")
FINAL = re.compile(rf"(?P<major>{NUMBER})\.(?P<minor>{NUMBER})\.(?P<patch>{NUMBER})")
PEELED = "^{}"

# train -> (its manifest's key in doc_sources.MANIFESTS, the table holding its
# version, tag prefix, train workflow)
TRAINS = {
    "workspace": ("velesdb-core", ("workspace", "package"), "v", "release.yml"),
    "memory": ("velesdb-memory", ("package",), "velesdb-memory-v", "release-memory.yml"),
}
# owner/repo/.github/workflows/<file>@<ref>: the workflow the run belongs to.
CALLER = re.compile(r"/\.github/workflows/(?P<file>[^/@]+)@")


def version_problem(version: str, manifest: str) -> "str | None":
    """Why `version` is not a release of a tree whose manifest says `manifest`."""
    match = VERSION.fullmatch(version)
    if match is None:
        return f"{version!r} is not SemVer X.Y.Z or X.Y.Z-<pre-release> (no leading v, no build metadata)"
    if manifest not in (version, match.group("core")):
        return f"{version!r} is not this tree's version: the manifest says {manifest!r}"
    return None


def manifest_version(root: Path, train: str) -> str:
    """The version the train's manifest declares, read through `doc_sources`,
    the reader of every version tool: a manifest that is missing, a directory,
    not UTF-8, not TOML or without its version is refused by its path."""
    owner, table, _, _ = TRAINS[train]
    path = root / doc_sources.MANIFESTS[owner]
    try:
        data = tomllib.loads(doc_sources.read_page(path))
    except tomllib.TOMLDecodeError as error:
        raise doc_sources.UnreadableSource(path, f"is not TOML ({error})") from None
    for key in table:
        if not isinstance(data.get(key), dict):
            raise doc_sources.UnreadableSource(path, f"has no [{'.'.join(table)}] section")
        data = data[key]
    if not isinstance(data.get("version"), str):
        raise doc_sources.UnreadableSource(path, "declares no version")
    return data["version"]


def read_refs(text: str) -> "dict[str, str]":
    """`git ls-remote --tags` output as {ref name without refs/tags/: object}."""
    pairs = (line.split() for line in text.splitlines() if line.strip())
    return {ref.removeprefix("refs/tags/"): sha for sha, ref in (pair[:2] for pair in pairs if len(pair) >= 2)}


def tag_commit(refs: "dict[str, str]", tag: str) -> "str | None":
    """The commit `tag` names: its peeled entry when annotated, else its own object."""
    return refs.get(tag + PEELED) or refs.get(tag)


def tag_names(refs: "dict[str, str]") -> "list[str]":
    return sorted({name.removesuffix(PEELED) for name in refs})


def moves_latest(version: str, tags: "list[str]", prefix: str) -> bool:
    """Whether `version` is a final release at least as high as every final tag of its train."""
    final = FINAL.fullmatch(version)
    if final is None:
        return False
    released = (FINAL.fullmatch(tag[len(prefix):]) for tag in tags if tag.startswith(prefix))
    ours = tuple(map(int, final.groups()))
    return all(ours >= tuple(map(int, match.groups())) for match in released if match)


def commit_problem(refs: "dict[str, str]", tag: str, head: str) -> "str | None":
    """Why the checked-out commit `head` is not the commit `tag` names."""
    if not refs:
        return "the tag list is empty: the version cannot be tied to a commit"
    named = tag_commit(refs, tag)
    if named is None:
        return f"tag {tag} does not exist: tag the release commit first"
    if named != head:
        return f"tag {tag} names {named}, not the checked-out commit {head}: dispatch with --ref {tag}"
    return None


def train_run_problem(answer: object, workflow: str, sha: str, tag: str) -> "str | None":
    """Why a `.../workflows/<workflow>/runs?head_sha=<sha>` answer shows no successful run of `tag`.

    The run must be the train's (`path`), of this version (`head_branch` is the
    tag on a tag push and on a `--ref <tag>` dispatch), on this commit, and it
    must have concluded success: an rc's run on the same commit is not the
    final release's.
    """
    runs = answer.get("workflow_runs") if isinstance(answer, dict) else None
    if not isinstance(runs, list):
        return f"cannot read the {workflow} runs of {sha}"
    wanted = {"path": f".github/workflows/{workflow}", "head_branch": tag, "head_sha": sha, "conclusion": "success"}
    if any(isinstance(run, dict) and all(run.get(key) == value for key, value in wanted.items()) for run in runs):
        return None
    return (
        f"no {workflow} run of {tag} on {sha} concluded success. Publish through the train: re-run its "
        f"failed jobs while GitHub still allows it (30 days), otherwise dispatch {workflow} from {tag} "
        "with only the still-missing publish_* inputs on"
    )


def dispatch_problem(train: str, tag: str, head: str, environ: "dict[str, str]") -> "str | None":
    """Why this run of a side publisher, outside its train's own call, may not publish."""
    workflow = TRAINS[train][3]
    caller = CALLER.search(environ.get("GITHUB_WORKFLOW_REF", ""))
    if caller is None:
        return "GITHUB_WORKFLOW_REF names no workflow: a train's call cannot be told from a dispatch"
    if caller.group("file") == workflow:
        return None
    try:
        answer = _train_runs(environ["GITHUB_REPOSITORY"], workflow, head)
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        return f"cannot read the {workflow} runs of {head}: {error!r}"
    return train_run_problem(answer, workflow, head, tag)


def main(argv: "list[str] | None" = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--train", choices=sorted(TRAINS), required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--tags-file", type=Path, required=True)
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument("--head", help="the checked-out commit, for tests only; `git rev-parse HEAD` by default")
    parser.add_argument("--final", action="store_true", help="refuse a pre-release")
    parser.add_argument("--train-run", action="store_true", help="outside its train's call, demand the train's success")
    args = parser.parse_args(argv)
    problem, refs = refusal(args)
    if problem:
        print(f"::error::{problem}")
        return 1
    prefix = TRAINS[args.train][2]
    print(f"{args.version} is the checked-out commit's {args.train} version, tagged {prefix}{args.version}.")
    latest = "true" if moves_latest(args.version, tag_names(refs), prefix) else "false"
    prerelease = "false" if FINAL.fullmatch(args.version) else "true"
    checked = f"version={args.version}\ntag={prefix}{args.version}\nis_prerelease={prerelease}\nlatest={latest}\n"
    print(checked, end="")
    _output(checked)
    return 0


def refusal(args: argparse.Namespace) -> "tuple[str | None, dict[str, str]]":
    """Why the version is refused (None when it passes), and the tags read."""
    problem = release_problem(args)
    if problem:
        return problem, {}
    try:
        refs = read_refs(args.tags_file.read_text(encoding="utf-8"))
        head = args.head or _head(args.root)
    except (OSError, subprocess.CalledProcessError) as error:
        return f"cannot read the tags or the checked-out commit: {error}", {}
    problem = commit_problem(refs, TRAINS[args.train][2] + args.version, head)
    if problem is None and args.train_run:
        problem = dispatch_problem(args.train, TRAINS[args.train][2] + args.version, head, dict(os.environ))
    return problem, refs


def release_problem(args: argparse.Namespace) -> "str | None":
    """Why the version itself is refused, before any tag is read."""
    try:
        manifest = manifest_version(args.root, args.train)
    except doc_sources.UnreadableSource as error:
        return f"cannot read {error}"
    problem = version_problem(args.version, manifest)
    if problem is None and args.final and not FINAL.fullmatch(args.version):
        problem = f"{args.version!r} is a pre-release: this publisher takes final versions only"
    return problem


def _head(root: Path) -> str:
    out = subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True, text=True, check=True)
    return out.stdout.strip()


def _train_runs(repository: str, workflow: str, sha: str) -> object:
    """The train's runs on `sha`, read-only, through the run's GITHUB_TOKEN (`gh api`)."""
    path = f"repos/{repository}/actions/workflows/{workflow}/runs?head_sha={sha}&per_page=100"
    out = subprocess.run(["gh", "api", path], capture_output=True, text=True, check=True)
    return json.loads(out.stdout)


def _output(line: str) -> None:
    target = os.environ.get("GITHUB_OUTPUT")
    if target:
        with open(target, "a", encoding="utf-8") as handle:
            handle.write(line)


if __name__ == "__main__":
    sys.exit(main())
