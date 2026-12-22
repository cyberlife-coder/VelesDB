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

The script writes three sets of locations and prints one line per file it
changes, `OK   <file>: N`, with the number of places it changed there; a file
it leaves as it is prints nothing. A place is a word the release changed,
counted once: a run of letters, digits and `_.+-` (a version, a date), as
`git diff --word-diff` reads one, and in each run of words replaced, the
larger of the two counts. The script writes:

- the root `Cargo.toml`: the `[workspace.package]` version and the version of
  the `velesdb-core` pin in `[workspace.dependencies]` (`velesdb-core = { path
  = "crates/velesdb-core", version = "X.Y.Z" }`), and no other dependency's;
- every entry of `TARGETS` in
  [`scripts/bump_version.py`](../../scripts/bump_version.py). An entry is a
  file and the form the version takes in it: a manifest, a lockfile, a
  Dockerfile label, a `__version__` string, the stamp of a page. That list is
  the owner, and the place to read the files: this page used to copy ten of its
  entries under a sentence that read as all of them;
- the version claims about the engine on every page of the registry
  (`stamp_pages`, see "Which pages carry stamps" below), the set the docs
  freshness guard
  ([`scripts/check-doc-freshness.py`](../../scripts/check-doc-freshness.py))
  sweeps, so the two cannot disagree on it. It asks the guard which claims are
  current, too: a version a sentence of prose frames as history (`since`,
  `fixed in`) or states as a minimum (`X or later`, `at least X`, `>= X`) is
  true at every later release, and the script leaves it as it is. A line in
  a stamp's shape is read otherwise: see "Stamp shapes" below. An install
  command in code is read as a command, token by token
  ([`scripts/doc_install_pins.py`](../../scripts/doc_install_pins.py)): every
  requirement it pins (`velesdb[all]==X`, a second package, `X.post1` and
  `X+local` in any case current only when whole, ordered on their release parts by the
  one comparison of `doc_version_claims.release_parts`), each `crate@X` of `cargo install`, `binstall`
  or `add` (`crate@=X` too, a pre-release `crate@X-rc.1` compared whole,
  `crate@X.Y` a release line, read as a prefix), the crate
  version `--version` (or `--version =X`) gives the crates of one train,
  each `@wiscale/<package>@X` of `npm install`, `pnpm add`, `yarn add` or
  `npx`, the tag of each declared image a container pull or run, or a
  compose file's `image:` key in code, names (`X.Y.Z`, or the `X.Y` release
  line read as a prefix and written at its precision; a `-suffix` is
  kept). A tag a digest follows (`:X.Y.Z@sha256:…`) is read and refused
  when stale or future, and written by no release: the digest of the image
  it would name is not known before that image is built, so a person moves
  both. An image named by its digest alone, a major alone (`:8`,
  `crate@8`) and a range are not pins.
  `check-version-sync.py` reads the `X.Y.Z` tags only. A command continues
  across a `\` before LF or CRLF, a fence may open in a blockquote or a
  list item, and the floor grammar of a stamp or a pin stops at the closing
  backtick of its code. A minimum or a history
  above the current version of its train names a release that has not run:
  the guard flags it as false. A page therefore cannot announce an upcoming
  minimum (`requires X.Y.Z or later`) or an upcoming feature (`introduced in
  X.Y.Z`) before that release: write it in the release's own change, once
  its manifest declares the version.

An existing file whose pattern matches nothing is printed as `MISS`, and the
script exits 1 having written nothing. A release reads its train's manifest and every file it
writes before its first write: a file it cannot read (a page that is not
UTF-8, a `server.json` that is not JSON or holds a list where an object
is expected, a root manifest without its `[workspace.package]` section,
a manifest that declares no version for its train, a memory manifest
whose version inherits the workspace's, a manifest whose version is no
version) is one refusal naming
the path (and the key, for a JSON document in another shape), `bump_version: cannot read …`,
exit 1, and nothing is written. A file it writes keeps its line ends (a
CRLF page stays CRLF) and is replaced at once, through a temporary file
beside it, so an interrupted write leaves it as it was (a run killed between
the sync and the rename may leave a `.<page>.*.tmp` beside the page, which is
intact, and one interrupted while it checks a page's owner may leave an empty
one: delete it, git ignores it). A page that is a symbolic link is written through it (a
page and a link to it are one file, written once and counted once). A page
the release may not replace is refused by name, `bump_version: cannot write
…`, before the release writes anything: a page whose mode grants no write
(even when the runner is root, who could write it), a page in a directory
the runner may not write and search (the replacement is a rename there), a
page with more than one hard link (the rename would leave the others on the
old text), a page on a read-only filesystem, root's included, and a page whose
owner and group the runner cannot give its replacement (another user's page,
one in a sticky directory included, or one of a group the runner is not in).
A page keeps its mode, its owner and its group. One case is not seen
beforehand: an append-only file (`chattr +a`) is refused by name, as it was,
only when its turn comes, after the files before it are written. The release as a
whole is not atomic: a run interrupted between two files leaves the first
written and the second not. Run the same command again: a rerun leaves a
written file as it is and completes the others. The count a run prints,
`Bumped N location(s)`, is the sum of its file lines, so the rerun of a
complete release prints no file line and `Bumped 0`. A release changes the versions it writes, the date
of a line a rule dates, only where its version moves (the rule for dates is
stated once, under "One rule for both trains" below: any
other `Last updated:` date is the content's review date, which a release
leaves as it is and a pull request moves forward) and, on a workspace release, the clause of the `ROADMAP.md`
header on the packages published before (below); every other byte of a file, its line ends included, stays
as it was. The stamp guard, the sync check, the
docs freshness guard and the release check (`scripts/check-release-version.py`,
for the train's manifest) refuse such a file the same way, through the one
reader `scripts/doc_sources.py`. A train's version is its manifest's table's
`version` key, read as TOML: `[workspace.package]` for the workspace,
`[package]` for `velesdb-memory` and its Node addon; a bumper writes that key
and no dependency's `version` line but one: in the root manifest, a workspace
release also moves the pin of the workspace's own path dependency
(`velesdb-core = { path = "crates/velesdb-core", version = "X.Y.Z" }`), read
as TOML too, which `check-version-sync.py` holds to the workspace
(`cargo_dep_pin`). A pin written another way (a literal string, a bare
`velesdb-core = "X.Y.Z"`, a requirement such as `=X.Y.Z` or `^X.Y`), or
none in `[workspace.dependencies]`, is refused by name, by the sync check, the docs freshness guard, the stamp guard (in both its
modes) and the script alike, before the script writes. The script does not write `docs/openapi.{json,yaml}`, which the next
command regenerates, nor the versions of `velesdb-memory` and of its Node
addon, which move on their own cadence: a memory release runs the same script
on that train,

```bash
python3 scripts/bump_version.py --memory X.Y.Z
python3 scripts/check-version-sync.py  # must report: All versions match
```

which writes `crates/velesdb-memory/Cargo.toml`, every line
`check-version-sync.py` holds to the memory crate (its `MEMORY_TARGETS`, each
read there and written here under the same format name: the Node addon's
manifest, lockfile and README footer, the memory crate's README, their entries
in `Cargo.lock`, `server.json`, the header of the parity matrix, the memory
line of `ROADMAP.md` and of `ARCHITECTURE.md`, the crates.io row of the
channel table below), and the memory claims the docs freshness guard reads as current, such
as the `Applies to: velesdb-memory X.Y.Z` footers of the guides. A version
prose names as history (the release a change came in, the version a
benchmark measured) or as a floor (`X or later`) is no target of either run.
`server.json` moves
its root `version` and each `packages[*].version`, the keys
`check-version-sync.py` reads, and no other.

A third thing it does not write is the supported-versions table of
[`SECURITY.md`](../../SECURITY.md): which rows follow the first one is a support
decision. At a minor or major release, edit the table by hand, new minor first.
`check-version-sync.py` refuses a tree whose first `X.Y.x` row is not the
workspace `major.minor`, so the step cannot be forgotten.

**A stamp moves with the version that owns it, and only with it.** The `lint`
job runs [`scripts/check-version-stamps.py`](../../scripts/check-version-stamps.py)
on every pull request into `main` or `develop`, a docs-only one included, and
on every push to either branch that starts CI. What it reads is one diff: the
whole pull request against its base, or the whole push against the commit the
branch was on, however many commits that is.

A stamp is an occurrence the bumpers' own locators find on a Markdown page:
a line a rule of the script above writes for the workspace train, or of the
same script with `--memory` for the memory train. The guard does not keep its
own description of one: it loads `bump_version.py`, takes each changed page's
rules (the page's targets, and the sweep's rules when the docs freshness
guard reads the page), and runs each rule alone, so a stamp is known by its
train and its rule. The train is the rule's, never a name read on the line:
a `velesdb-memory-vX.Y.Z` tag after a `velesdb-core` name is the memory
train's. A rule added to the script is a stamp the guard holds, with nothing
else to edit. The rules are read from the head, so an entry may leave a
`TARGETS` table (`MINOR_TARGETS` and `MEMORY_TARGETS` too) only with its
stamp or its page: a diff that drops an entry while its file still carries a
line that rule writes is refused by name, as dropping the cheat sheet's
entry and editing its label in the same diff would otherwise pass. Each
table is written as a literal list of (path, format) pairs; one built at run
time cannot be compared and is refused by name.

**Stamp shapes.** A version span of a page has one owner, which reads it
and writes it. One table, `STAMP_SHAPES` in
[`scripts/doc_version_claims.py`](../../scripts/doc_version_claims.py),
holds the shapes of every such span a release writes on a page a person
reads: the `Applies to: velesdb-core` and `Applies to: velesdb-memory`
footers, the `**VelesDB version:**` label, the `# Version:` header of a TOML
sample, the `*Version X.Y.Z` guide banner, the `# Title — vX.Y.Z` H1
(outside code: a `#` comment in a fence is no heading), the `**vX.Y.Z**`
banner of the TypeScript SDK README, the two halves of the Node addon's
README footer, the `"version": "X.Y.Z"` response bodies, the wasm CDN URL,
the `.deb` asset and its release URL, the `covers vX.Y.Z (current)` header
of `ROADMAP.md`, the memory train's cadence lines, the `Last updated:`
header of each train (right after its date: `(vX.Y.Z` or `VelesDB
vX.Y.Z` for the workspace, `velesdb-memory X.Y.Z` in that parenthesis for
the memory crate; a version later on the line is no header; the release
dates the line it moves), the `workspace X.Y.Z` stamp and the `applies to vN.x` major before
it (a major alone, read as a prefix; each in any case), and the
`velesdb-memory-vX.Y.Z` tag where a reader is told to fetch it, in code
only (a fenced block or an inline span): a `git` command that checks the
tag out, switches to it, clones, fetches it or adds a worktree on it
(options, `-C <dir>`, `tags/` and a `\` continuation between), `gh release
download`, `cargo install --git … --tag`, or a `/releases/tag/`,
`/releases/download/`, `/archive/refs/tags/` or `/tree/` URL. A crate README's
`` `<crate> vX.Y.Z` `` footer is one more on that README. An install command
in code (a fenced block or an inline span; a script throughout) has its own
reader, [`scripts/doc_install_pins.py`](../../scripts/doc_install_pins.py),
which reads each pin against the version of its package's train:
`cargo install velesdb-memory@X.Y.Z` and `npm install
@wiscale/velesdb-memory-node@X.Y.Z` against the memory crate, the workspace
packages and images against the workspace. A span a shape or a pin covers is
never prose: no prose claim reads it, whatever the sentence around it says,
and no other pattern writes it (the bumper keeps patterns of its own for
manifests only). Each shape names its version in a `version` group, and
each tool that reads a shape takes that span.

**Who reads which shape.** The table's entries are named as in
`STAMP_SHAPES`:

- `bump_version.py` writes every workspace shape on the pages of its
  targets and on every page of the registry a person reads (Markdown,
  html), and the swept ones on its scripts and manifests too, but on a
  Cargo manifest `scripts/doc_sources.py` reads as TOML (the `manifest`
  kind, below); `bump_version.py --memory` does the same for the memory
  shapes.
- `check-version-sync.py` reads, on the pages of its targets:
  `md_version_label`, `doc_toml_header`, `doc_guide_version_header`,
  `md_title_version`, `ts_sdk_banner`, `applies_to_core`, `wasm_cdn_url`,
  `doc_health_snippet`, `deb_download_tag`, `deb_asset`,
  `roadmap_current`, `node_readme_crate`, `node_readme_npm`,
  `memory_cadence`, `roadmap_memory_line`, `release_memory_cadence`,
  `last_updated_core`, `last_updated_memory`; and each crate README footer.
- The docs freshness guard reads, as claims on every page of the
  registry a person reads, every shape of the table and each crate README
  footer; on a script or a manifest, the swept shapes `applies_to_core`,
  `wasm_cdn_url`, `applies_to_memory`, `node_readme_crate`,
  `node_readme_npm`, `memory_git_tag`, `workspace_stamp`, `workspace_major`,
  `last_updated_core` and `last_updated_memory` (the others name a page's
  own structure, such as a JSON body, which in a manifest is another
  package's version); and the install pins of both trains on every page
  but such a Cargo manifest, on which it reads no claim.
- `check-version-stamps.py`, in its structural mode, and
  `check-version-sync.py` refuse what that one reader refuses on every page
  of the registry, stamps and pins only; the stamp guard reads every shape
  and pin for the marker and the floor above the current version too, runs
  the bumpers' rules for the manifests a release writes (the root one, its
  velesdb-core pin included) at the tree's versions in both its modes, and
  every rule of both bumpers in diff mode.

A line in one of these shapes is
current, whatever words surround it: a qualifier before it (`Since 8.0`,
`Before you start`) or a sentence beside it changes nothing. It is not
current in two cases only, and the release leaves it in both:

- a floor, known by the grammar right at its version: `X or later`,
  `X or newer`, `X+`, `>= X`, `at least X`;
- a line that carries `<!-- veles:history -->`, written by hand where a
  page names an older release on purpose: an install command of the last
  release before an API change, written in code on a line of prose that
  ends with the marker. The marker stands outside code: inside a code span
  or a fence it is text a reader copies and marks nothing.

**Which pages carry stamps.** One registry, `stamp_pages` in
[`scripts/bump_version.py`](../../scripts/bump_version.py), lists them:
every Markdown page git tracks, or would (untracked, not ignored), but a
CHANGELOG, and every page of a `*TARGETS` table, each with its kind
(`page_kind` in `scripts/doc_version_claims.py`: markdown, html or script,
and `manifest` for a manifest whose version, or the root one's core pin,
`scripts/doc_sources.py` reads and writes as TOML).
The docs freshness guard sweeps every page of it but a manifest, which no
version claim reads, and the bumpers write every page of it; the stamp guard and the sync check refuse what the sweep
refuses there. No file-name list exempts a page: a migration guide, an
archived page, a dated timing or benchmark report is read like any page,
and the line that names an older release carries the marker. Nothing above
the current version of its train is history, marked or not. The history marker and the floor are
Markdown only: on an html page (the wasm demo's CDN URLs) or a script (the
DX timing scripts' `cargo add`, a Dockerfile label) every stamp and pin is
current, and a marker there is refused by name. A stale CDN fallback or
`cargo add` in a script is a bug, never history.

On a Markdown page the marker is the author's word, so the stamp guard
prints each marked line (`path:line`), and refuses a marker on a line whose
stamp is at the current version of its train (under a `.postN` or `+local`
label too; a pre-release of it, `X.Y.Z-rc.1`, `X.Y.ZrcN` or `X.Y.Z.devN`,
sorts below it and is history), on a line that holds no shape
of the table, pin or version claim, and a marker inside code on a line that
holds a stamp. A marked line of prose, a sentence that names an older
release, is history to every reader, a dependency pin's line too. It
refuses a floor or a marked line above the current version of its train
too, on every shape and pin of a Markdown page: it names a release that has
not run. A
`velesdb-memory-vX.Y.Z` tag outside code (`the velesdb-memory-v0.14.0 tag
introduced the facet split`, a bare URL) names a release: it is prose, no
target, and needs no marker.

**One rule for both trains: a version named in prose is prose.** Only a
stamp's shape is owned: a footer, a label, a header, a pin, an install
command, a named memory stamp such as the roadmap's cadence line. A version a
sentence names is not a stamp on either train, whether the sweep keeps it
current (`The velesdb-wasm X.Y.Z package`, `velesdb-memory X.Y.Z ships it`)
or the page names it as history (`since velesdb-memory X.Y.Z`, the
`velesdb-memory-vX.Y.Z` tag a fix shipped in, a migration note, an ADR) or
as a floor (`Requires velesdb-memory X.Y.Z or later`). So an older version
in a migration note is accepted, bullets that name history may be
reordered, and a sentence naming the current version may be deleted, as a
whole page may. A stale current claim in prose is still refused wherever it
stands: the docs freshness guard reads it, and the bumpers' idempotence run
below rewrites it. The versions of a `Last updated` footer are stamps, and
only the bumpers write them; its date, when no rule dates the line, is the
one part of a stamp line a docs pull request moves by hand, forward only
(below). Every other line is prose, and the guard does not read it: a sentence written next to a
stamp, or a paragraph moved past one, is no stamp edit.

The head page holds the stamps of the page the bumpers write from the base,
in the same order (a release may drop one: the workspace release drops the
roadmap header's clause on the packages published before, and the memory
version it names): a stamp removed (an edit that rewords a stamp until no
rule matches it is one), or moved past another stamp, is refused. A stamp
the head adds (a second copy of a footer, a new sample pinning
`velesdb-core = "X.Y.Z"`, a new page that carries one) is accepted when it
is exactly what the bumpers write at the head's versions: a line both
bumpers leave as it is, and a date not after the UTC day the guard runs. Any
other added stamp is refused: a stale or foreign value, a day not yet come. The rule that a stamp is never
set by hand exists to stop wrong values; a current stamp is the bumpers' own
output, and refusing it would block every new page with an `Applies to:`
footer. Where the head holds more stamps of a rule than the bumpers write
from the base, the added ones are those on lines the diff inserts, then the
last ones.
Each other stamp of the head is the line the bumpers write from the same stamp
of the base, for the version each owner declares at the head: the workspace
version of the root `Cargo.toml`, and the version
`crates/velesdb-memory/Cargo.toml` declares for the memory train. On a line
both trains write (the Node addon's README footer names both), the two runs
are composed. A line a rule dates takes the day the bumper runs, and only
where its version moves. Two rules date a line, one per train, each reading
what comes right after `Last updated: <date>`. The workspace's: a parenthesis
that opens with `vX.Y.Z` or holds `VelesDB vX.Y.Z`, or a dash followed at
once by `vX.Y.Z` or `VelesDB vX.Y.Z`. The memory train's: a parenthesis that
holds `velesdb-memory X.Y.Z`. A line with another word between the date and
the version (the `— covers vX.Y.Z (current)` header of `ROADMAP.md`, an
`Applies to:` footer) is in neither form. Every such other `Last updated:`
date is the date the content was last reviewed: no release moves it, and a
pull request may, on its own or beside a release. The stamp guard accepts the
edit when the date is all that differs from the line the bumpers write, and
the new date exists, is not earlier than the one the page had and is not after
the UTC day the guard runs. The docs freshness guard checks that the pages at
the root of `docs/` carry such a date (`--guard stamp`). One clock dates and
checks: the bumpers write the UTC day, and the day is accepted if it exists,
is not before the day the page had and not after the UTC day the guard runs (a
commit's date is no bound: a pull request is checked on GitHub's merge commit,
and a release can be bumped and checked before it is committed). On a line the
rule writes no date on, such as a guide's `*Version X.Y.Z -- Last updated: …*`
header, and on a dated line whose version does not move, the bumpers keep the
date the page had. A release of either train is therefore accepted, since it
is what the script writes.

So is a stale stamp brought up to date by running the bumper at the current
version: a line a release missed is fixed by the tool that owns it, never by
hand. The memory line of `ROADMAP.md` was one: the memory release to 0.18.0,
done by hand before the memory train had a bumper, left it naming 0.17.1.
Either bumper run at the current version writes the stale lines and nothing
else: a line already current is left as it is, its date and the rest of its
sentence included, and a dated line takes the day of the run only where its
version moves, whichever train runs. A stale stamp of a changed page is
refused until that run writes it. Any other edit of a stamp line is refused,
on `main` and on `develop` alike: a stamp set by hand to any value but the
one its bumper writes, half of a line brought up, a date changed on a
line a rule dates, a review date set back or to a day not yet come,
a word added on a stamped line, a stamp set to the other train's version, a
line that names a memory version as history, an owner going back, a stamp
added, removed or moved past another. So the manifest and the stamps go in
the same pull request or push.

A stamp the bump leaves on the previous version sits on a line the diff does
not touch, so it is caught where it stands, by the guards that read the whole
tree on that same pull request:
[`check-doc-freshness.py --guard versions`](../../scripts/check-doc-freshness.py)
for every current-version claim of the pages it sweeps (a footer, `workspace
X.Y.Z`, a package name beside its version in a sentence or a table),
`check-version-sync.py` for the `covers vX.Y.Z` of `ROADMAP.md`, the
manifests it lists and the memory train's lines it holds (`MEMORY_TARGETS`),
and the stamp guard's own pass over the tree for an `Applies to: velesdb-core
X.Y.Z` footer. On a pull request or a push the stamp guard also runs both
bumpers at the head's own versions over every page of the registry of
pages that carry stamps (below), in memory, and refuses each line they would
rewrite (`<page>:<line>: version stamp '…' differs from the tree's version`,
whether the stamp is below or above it): a
stale stamp is refused wherever it stands, on a page the diff does not touch
too. A stamp found stale that way is fixed by running its bumper at the
current version, which the refusal names (`python3 scripts/bump_version.py
X.Y.Z`, or `--memory X.Y.Z` for the memory train); history is left as it is.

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
| **crates.io (independent `velesdb-memory-v*` tag)** | velesdb-memory (0.18.0 cadence, via `release-memory.yml`) |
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
