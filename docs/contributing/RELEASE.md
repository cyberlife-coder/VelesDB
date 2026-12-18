# VelesDB Release Process

Concise guide for publishing a new VelesDB version.

## Workflow Architecture

The release path runs on these GitHub Actions workflows:

| Workflow | Trigger | Function |
|----------|---------|----------|
| `ci.yml` | Push/PR to main | Tests, lint, security audit |
| `tag-release.yml` | Manual dispatch on develop/main | Guarded tag creation when direct git push is impossible |
| `release.yml` | Tag `v*` | Full publication |
| `docker-publish.yml` | Called by `release.yml` (after `validate-all`, with the validated version); manual dispatch re-pushes a version, from that version's tag only, once `release.yml`'s run for that tag has succeeded on that commit | Multi-arch image to GHCR |
| `release-memory.yml` | Tag `velesdb-memory-v*` | Independent `velesdb-memory` publication |
| `release-mcpb.yml` | Called by `release-memory.yml` (final version, after its upgrade guard); manual dispatch re-packages a final release, from that version's tag only, once `release-memory.yml`'s run for that tag has succeeded on that commit | MCPB bundles + publication to the MCP registry |
| `bench-regression.yml` | Pull request to `main` or `develop` | Regression benchmarks |

## Publishing a Release

### 1. Bump version (automated)

```bash
# Apply the bump to every policed manifest (X.Y.Z = target release version)
python3 scripts/bump_version.py X.Y.Z
# Regenerate the OpenAPI snapshots (derived from the crate version).
# UPDATE_OPENAPI_SNAPSHOT=1 is what makes the test WRITE: without it the same
# test only compares against the committed files and fails on the drift the
# bump just created, leaving docs/openapi.{json,yaml} at the old version.
UPDATE_OPENAPI_SNAPSHOT=1 cargo test -p velesdb-server --features openapi generate_openapi_spec_files -- --test-threads=1
cargo build  # refresh Cargo.lock
# Refresh the lockfiles of the standalone Rust projects that path-depend on the
# workspace crates (fuzz/, the examples, the Tauri demo): `--locked` jobs such
# as "Fuzz Targets Compile Check" fail on the release commit if one still pins
# the previous version.
for m in $(git ls-files '*Cargo.lock' | grep -v '^Cargo.lock$' | xargs -n1 dirname); do
  cargo update --workspace --manifest-path "$m/Cargo.toml"
done
python3 scripts/check-version-sync.py  # must report: All versions match
```

The `bump_version.py` script automatically updates:
- `Cargo.toml` (workspace)
- `sdks/typescript/package.json`
- `crates/velesdb-python/pyproject.toml`
- `crates/tauri-plugin-velesdb/guest-js/package.json`
- `integrations/common/pyproject.toml`
- `integrations/langchain/pyproject.toml`
- `integrations/llamaindex/pyproject.toml`
- `integrations/haystack/pyproject.toml`
- `integrations/langgraph/pyproject.toml`
- `demos/rag-pdf-demo/pyproject.toml`

### 2. Update CHANGELOG.md

Add a section for the new version with its changes.

### 3. Commit and push (WITHOUT tag)

```bash
git add -A
git commit -m "chore(release): bump version to X.Y.Z"
git push origin main
```

### 4. Wait for CI to pass on main

CI (`ci.yml`) validates the release commit: tests, lint, security, conformance,
perf smoke. **Do not create the tag until CI is green.**

```bash
# Watch CI
gh run watch $(gh run list --branch main --limit 1 --json databaseId --jq '.[0].databaseId')
```

If CI fails, fix and push again. No tag exists yet, so no version rollback is
needed.

### 5. Create and push the tag (after CI is green)

```bash
git tag -a vX.Y.Z -m "vX.Y.Z - Description"
git push origin vX.Y.Z
```

Direct git push remains the primary path: it automatically triggers
`release.yml` on the new tag.

#### Fallback from GitHub Actions

Some remote sessions can push a branch but not a tag ref. In that case, use
the permanent `tag-release.yml` workflow:

1. Open **Actions → Create Release Tag → Run workflow**.
2. Select `develop` or `main` as the workflow branch.
3. Enter the `vX.Y.Z` tag, the full SHA of the CI-green commit on `main`, and
   the annotated tag message. For the `velesdb-memory` train, see the next
   subsection: same workflow, different tag and branch.

The workflow refuses a SHA that is not in `main`'s history and a tag that
already exists. After pushing the tag it explicitly triggers `release.yml` on
it: a tag created with `GITHUB_TOKEN` does not by itself trigger a workflow
listening on `push.tags`.

If the tag was created but that second trigger fails, re-run **Release**
manually with the tag as ref and `X.Y.Z` as the version. Do not recreate or
move the tag.

#### The same fallback for the `velesdb-memory` train

`velesdb-memory` follows its own 0.x cadence and is tagged on `develop`, not
`main`. The same **Create Release Tag** workflow covers this train: enter
`velesdb-memory-vX.Y.Z` as the tag and the full SHA of the CI-green commit on
`develop`.

The train is inferred from the tag, not from an extra field: a `vX.Y.Z` tag is
checked against `origin/main`, a `velesdb-memory-vX.Y.Z` tag against
`origin/develop` — an inconsistent tag/branch pair is impossible to enter.
After the tag push, the workflow triggers `release-memory.yml` on it.
`release-memory.yml` calls `release-mcpb.yml` itself, for a final version
only, once its upgrade guard has passed: every publishing job of the train
waits for that guard, so a red guard holds the crate, npm, the MCP registry
and the GitHub Release assets alike.

### 6. The `release.yml` workflow publishes automatically

`validate-all` is the train's one pre-publish gate: every job that publishes
needs it, directly or through a job that does, and `github-release`, which
runs past a skipped build, demands its success by name. A failed gate holds
crates.io, PyPI, npm, GHCR and the GitHub Release alike
(`scripts/tests/test_release_publish_gates.py` pins it).

Every workflow that publishes a given version -- `release.yml` and
`release-memory.yml` in `validate`, `docker-publish.yml` and
`release-mcpb.yml` in their first job -- runs
`scripts/check-release-version.py` before anything is pushed, and every push
needs that check to have succeeded. The check ties the version to a commit,
not to a string: the checked-out commit must be the commit the version's own
tag names (`vX.Y.Z` for the workspace, `velesdb-memory-vX.Y.Z` for the memory
crate; an annotated tag is followed to its commit, read with
`git ls-remote --tags`). It refuses when that tag is absent, when the tag list
is empty or unreadable, or when the tag names another commit -- so `develop`
right after a release, whose manifest says the same version, cannot be
published as it. It also refuses a version that is not strict SemVer
(`X.Y.Z` or `X.Y.Z-<pre-release>`, no leading zeros), or whose `X.Y.Z` is not
the checked-out tree's. The tag push and the `tag-release.yml` dispatch
(`--ref <tag>`) both check out the tagged commit. The `version` input of a
manual dispatch is given without a leading `v` (`8.2.0`, not `v8.2.0`); the
tag names keep theirs. Publishers queue behind one another; none is
cancelled halfway through a push.

The check is also the one producer of the version every push consumes: it
writes `version`, `tag`, `is_prerelease` and `latest` to its job's outputs on
a pass only, those outputs are all the job exports, no other job reads the
unchecked `version` input, and every push runs only on a checked output (a
`needs.<check>.outputs.version != ''` or `is_prerelease == 'false'` term). A
refusal that were swallowed would leave the publishers nothing to push. Every
version, tag or ref a publisher names -- in an expression or as a shell
variable -- is the check's output, read from the step's `env:`; `inputs`,
`github.ref_name`, `GITHUB_REF_NAME` and a variable set in the script are
refused, so the published version cannot differ from the checked one. The
check runs as the last step of its job (after REL-06 and, for the memory
crate, the packaging dry-run), and nothing skips or tolerates that job.

A pre-release publishes nothing outside GitHub: every job of a train that
holds a credential runs only when `is_prerelease` is `false`, unless it is
declared able to serve a pre-release -- the GHCR image (its own tag only),
the GitHub Release (marked as a pre-release) and its notes, and the
back-merge pull request. A new publisher is therefore final-only until
declared, and a declared job holds only the credentials and carries only the
publish commands declared for it -- the jobs of a workflow it calls
included, and a call passes no secret. `release-mcpb.yml` refuses a
pre-release on its own dispatch too (`--final`).

A side publisher dispatched alone publishes only what its train published:
`docker-publish.yml` and `release-mcpb.yml` pass `--train-run`, which -- when
the run is not the train's own call (a called workflow's `github` context is
its caller's) -- reads the train's runs on the checked-out commit, read-only
(`gh api .../actions/workflows/<train>/runs?head_sha=`), and refuses unless
a run of that train file, for that version's own tag, concluded success; a
missing, failed or unreadable answer refuses, and so does a success of
another version on the same commit (an rc and its final tagged on one
commit). To publish again after a failed train run, go through the train:
re-run its failed jobs while GitHub still allows it (30 days after the run),
otherwise dispatch the train from the tag (`--ref <tag>`) with only the
still-missing `publish_*` inputs on. That run is the one whose gate the
publish must pass. A manual `docker-publish.yml` dispatch waits for the
train's call for the same version to finish (one `docker-publish-<version>`
concurrency group): a pending run in the group is replaced, never a running one.

The rule governs the tags whose tree holds these workflows: those cut after
it was merged. A dispatch runs the workflow file of the ref it is given, so
an older tag runs the older workflows of its own tree, which do not ask. For
example, `v8.2.0` never had a successful `release.yml` run, and its tree
predates the rule: a side publisher dispatched from `v8.2.0` is not covered
by it, and its versions are published through its train as above.

`scripts/tests/test_release_publish_gates.py` decides what a publisher is by
what a job can do, not by how it is written: a job holding a publish
credential -- a write permission on `contents`, `packages`, `id-token`,
`attestations`, `pages`, `deployments` or `actions` (which starts any
workflow), any reference to a secret other than `GITHUB_TOKEN` (in a step,
the job, or the workflow-level `env`, a whole `toJSON(secrets)` or a computed
`secrets[...]` name included), or an `environment:` -- is a publisher, and
every workflow must declare its `permissions:`. Recognised publish commands
are a second signal only; a step that publishes with a credential obtained
at run time from outside GitHub is seen only by them. A job holding a
credential starts no workflow but a train, named by its file (`gh workflow
run release.yml`), in any spelling; a called workflow asks no permission its
caller does not grant.

`release.yml` calls `docker-publish.yml` itself (`publish-docker`), passing
the version `validate` checked: every image tag comes from that version,
never from the ref. A final version is tagged `X.Y.Z` and `X.Y`; a
pre-release gets only its own pre-release tag (`X.Y.Z-beta.1`), never `X.Y`.
`latest` -- the GHCR tag and the GitHub Release alike -- moves only forward:
it is set only when the version is the highest final `v*` tag, so a backport
release never takes it. On a manual dispatch
of `release.yml`, the `publish_docker` input chooses whether the image is
pushed, as `publish_crates`, `publish_pypi`, `publish_npm` and
`publish_github` do for theirs; on `release-memory.yml`, `publish_mcpb` does
the same for the MCP registry.

| Destination | Package |
|-------------|---------|
| **GitHub Release** | Binaries Linux/Windows/macOS + .deb |
| **GHCR** | `ghcr.io/cyberlife-coder/velesdb` multi-arch image (`publish-docker`, also for a pre-release) |
| **crates.io** | velesdb-core, velesdb-cli, velesdb-server, velesdb-migrate, velesdb-mobile, tauri-plugin-velesdb |
| **crates.io (independent `velesdb-memory-v*` tag)** | velesdb-memory (0.1.0 cadence, via `release-memory.yml`) |
| **PyPI** | velesdb |
| **npm** | @wiscale/velesdb-wasm, @wiscale/velesdb-sdk, @wiscale/velesdb-memory-node (napi prebuilds; `publish-npm` job in `release-memory.yml`) |

### 7. Verify the deployment

- GitHub Actions: https://github.com/cyberlife-coder/VelesDB/actions
- GitHub Releases: https://github.com/cyberlife-coder/VelesDB/releases
- crates.io: https://crates.io/crates/velesdb-core
- PyPI: https://pypi.org/project/velesdb/
- npm: https://www.npmjs.com/package/@wiscale/velesdb-wasm

### 8. Merge `main` back into `develop`

The release pull request is squashed, so `main` holds the release as one commit
whose history is not `develop`'s even though the content is. Until `main` is an
ancestor of `develop`, the next release repeats the same large conflict (38
files for 7.0.0). Open a `chore/` pull request into `develop` and merge it with
a **merge commit**, never a squash: a squash reproduces the tree but leaves
`main` outside `develop`'s ancestry.

When `develop` gained nothing that the release branch did not already contain
(the release branch was last synced from it), the merge takes `main`'s tree
wholesale:

```bash
git switch -c chore/merge-main-into-develop-X.Y.Z origin/develop
git merge -s ours --no-commit origin/main
git read-tree -u --reset origin/main
git commit -m "chore: merge main into develop after the X.Y.Z release"
test "$(git rev-parse HEAD^{tree})" = "$(git rev-parse origin/main^{tree})"
```

If `develop` did move after the last sync, merge `main` normally and resolve
the conflicts instead: taking `main`'s tree would drop those commits.

## Pre-releases

For a pre-release (beta, rc):

```bash
git tag vX.Y.Z-beta.1
git push origin vX.Y.Z-beta.1
```

The workflow automatically detects pre-releases and:
- Creates a GitHub Release marked "Pre-release"
- Does **NOT** publish to crates.io/PyPI/npm
- Pushes the GHCR image under its own pre-release tag (`X.Y.Z-beta.1`) only, never `X.Y` or `latest`

A `velesdb-memory-vX.Y.Z-rc.1` pre-release is cut from a tree whose crate is
`X.Y.Z` (or that exact pre-release); its GitHub Release is marked
"Pre-release", and like the crate and the npm package, the daemon and wizard
archives and the MCP registry are not published for it.

## Required Secrets

| Secret | Usage |
|--------|-------|
| `CARGO_REGISTRY_TOKEN` | crates.io publication |
| `NPM_TOKEN` | npm publication |
| `PYPI_API_TOKEN` | PyPI publication (or trusted publishing) |

## Troubleshooting

### The workflow does not trigger

Check that the tag follows the `v[0-9]+.[0-9]+.[0-9]+` format:
- ✅ `vX.Y.Z`
- ✅ `vX.Y.Z-beta.1`
- ❌ `X.Y.Z` (no "v")
- ❌ `vX.Y` (incomplete version)

### Version already published

If a version already exists on crates.io/PyPI/npm, the workflow skips that step
with a `⏭️ already published` message.

### Force-update a tag

```bash
git tag -d vX.Y.Z
git tag vX.Y.Z
git push origin vX.Y.Z --force
```

## Manual Workflow

To trigger a release manually without a tag:

1. Go to GitHub Actions
2. Select "Release"
3. Click "Run workflow"
4. Enter the version (e.g. `0.8.6`)
